use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use worktree::storage::WorktreeStorage;

pub struct StorageCtx {
    pub storage: WorktreeStorage,
    pub repo_name: String,
    pub repo_path: PathBuf,
}

impl StorageCtx {
    /// Build a [`StorageCtx`] for the repository enclosing the current working directory.
    ///
    /// # Errors
    /// Returns an error if no enclosing git repository can be found or the
    /// storage directory cannot be created.
    pub fn from_cwd() -> Result<Self> {
        let cwd = std::env::current_dir().context("Failed to get current working directory")?;
        Self::from_path(&cwd)
    }

    /// Build a [`StorageCtx`] for the repository enclosing `start`.
    ///
    /// When `start` is inside a managed worktree the result resolves to the
    /// main checkout via `commondir().parent()`, matching the legacy
    /// per-repo behaviour.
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
