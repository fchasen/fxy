use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use worktree::storage::WorktreeStorage;

static ORIGINAL_CWD: OnceLock<PathBuf> = OnceLock::new();

/// Capture the user's shell cwd before fxy `cd`s into the Firefox source
/// root. Idempotent: subsequent calls are ignored. Call once from `main`.
pub fn capture_original_cwd() {
    if let Ok(cwd) = std::env::current_dir() {
        let _ = ORIGINAL_CWD.set(cwd);
    }
}

/// The cwd at process start, before any internal `set_current_dir`.
#[must_use]
pub fn original_cwd() -> Option<PathBuf> {
    ORIGINAL_CWD.get().cloned()
}

pub struct StorageCtx {
    pub storage: WorktreeStorage,
    pub repo_name: String,
    pub repo_path: PathBuf,
}

impl StorageCtx {
    /// Build a [`StorageCtx`] for the configured Firefox source checkout.
    ///
    /// Resolution order:
    /// 1. `$FIREFOX_SOURCE` if set and non-empty
    /// 2. Platform default — `~/firefox` on macOS, `/firefox` on Linux,
    ///    `C:\mozilla-source` on Windows
    ///
    /// # Errors
    /// Returns an error if no Firefox checkout can be located at the
    /// resolved path or if the storage directory cannot be created.
    pub fn discover() -> Result<Self> {
        let path = firefox_source()?;
        Self::from_path(&path)
    }

    /// Build a [`StorageCtx`] for the repository enclosing `start`.
    ///
    /// When `start` is inside a managed worktree the result resolves to the
    /// main checkout via `commondir().parent()`.
    ///
    /// # Errors
    /// Returns an error if no enclosing git repository can be found.
    pub fn from_path(start: &Path) -> Result<Self> {
        let repo = git2::Repository::discover(start).with_context(|| {
            format!(
                "Could not locate a git repository at or above {}",
                start.display()
            )
        })?;
        let common_dir = repo.commondir();
        let repo_path = common_dir
            .parent()
            .map(Path::to_path_buf)
            .with_context(|| format!("Git commondir has no parent: {}", common_dir.display()))?;
        let repo_name = WorktreeStorage::get_repo_name(&repo_path)?;
        let storage = WorktreeStorage::new()?;
        Ok(Self {
            storage,
            repo_name,
            repo_path,
        })
    }

    #[must_use]
    pub fn get_worktree_path(&self, feature_name: &str) -> PathBuf {
        self.storage.get_worktree_path(&self.repo_name, feature_name)
    }

    /// List feature names that have a directory under the centralized
    /// storage root for this repo.
    ///
    /// # Errors
    /// Returns an error if the storage directory cannot be read.
    pub fn list_worktrees(&self) -> Result<Vec<String>> {
        self.storage.list_repo_worktrees(&self.repo_name)
    }
}

/// Resolve the configured Firefox source checkout path.
///
/// `$FIREFOX_SOURCE` wins when set; otherwise falls back to a platform
/// default. The returned path is verified to exist and be a directory.
///
/// # Errors
/// Returns an error if the resolved path does not exist or is not a
/// directory, with guidance to set `$FIREFOX_SOURCE`.
pub fn firefox_source() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var("FIREFOX_SOURCE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return validate_repo_path(&PathBuf::from(trimmed), "$FIREFOX_SOURCE");
        }
    }
    let default = platform_default_repo_path();
    validate_repo_path(&default, "platform default")
}

fn platform_default_repo_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        home.join("firefox")
    }
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/firefox")
    }
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\mozilla-source")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        PathBuf::new()
    }
}

fn validate_repo_path(path: &Path, source: &str) -> Result<PathBuf> {
    if !path.exists() {
        anyhow::bail!(
            "Firefox source not found at {} (from {}). Set $FIREFOX_SOURCE to your Firefox checkout.",
            path.display(),
            source,
        );
    }
    if !path.is_dir() {
        anyhow::bail!(
            "Firefox source path is not a directory: {} (from {}). Set $FIREFOX_SOURCE to your Firefox checkout.",
            path.display(),
            source,
        );
    }
    Ok(path.to_path_buf())
}
