//! Firefox-specific helpers used by the `patch` subcommand: per-worktree
//! branding and `moz-phab` lookup.
//!
//! For general worktree workflows, copying `mozconfig` into worktrees is
//! `.worktree-config.toml`'s job (via `[copy-patterns]`). `prepare_branding`
//! falls back to copying directly from the origin repo so `patch` works on a
//! fresh Firefox checkout without forcing users to write `.worktree-config.toml`
//! first. The fallback is a plain `std::fs::copy`; if the source is missing or
//! unreadable we warn and create an empty mozconfig so the rest of branding
//! setup can still proceed.
//!
//! Steps:
//! 1. Ensure `<worktree>/mozconfig` exists. If missing, copy `<origin>/mozconfig`
//!    directly. If origin lacks one too, create an empty file.
//! 2. Ensure `<worktree>/browser/branding/local/` exists (seed from
//!    `browser/branding/unofficial/` if missing). On unix the seed is mostly
//!    symlinks back to `unofficial/`; only `configure.sh` is a real per-worktree
//!    file so it can carry the display-name override without modifying the
//!    shared branding.
//! 3. Set `MOZ_APP_DISPLAYNAME="Firefox <suffix>"` in that branding's
//!    `configure.sh`.
//! 4. Append `ac_add_options --with-branding=browser/branding/local` to the
//!    worktree's `mozconfig`.
//! 5. Add `browser/branding/local/` to the repo's `info/exclude` so the seeded
//!    directory doesn't pollute `git status`.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Inputs for `prepare_branding`.
pub struct BrandingPrep<'a> {
    /// The origin repo (where `mozconfig` may live untracked; used as a
    /// fallback source when `.worktree-config.toml` didn't copy it).
    pub origin_repo: &'a Path,
    /// The freshly-created worktree we're branding.
    pub worktree: &'a Path,
    /// Suffix appended to `Firefox` in `MOZ_APP_DISPLAYNAME` — typically the
    /// Phabricator monogram (`D123456`) or the worktree feature name.
    pub display_suffix: &'a str,
}

const BRANDING_OPTION: &str = "ac_add_options --with-branding=browser/branding/local";

/// Configure per-worktree branding so this worktree's build produces a
/// distinctly-named binary (e.g., "Firefox D123") that doesn't clobber other
/// worktrees' builds.
///
/// # Errors
/// Returns an error on any IO failure or if the worktree is not a Firefox
/// checkout (no `browser/branding/unofficial/` template).
pub fn prepare_branding(prep: &BrandingPrep) -> Result<()> {
    ensure_mozconfig(prep.origin_repo, prep.worktree)?;
    ensure_local_branding(prep.worktree)?;
    set_app_display_name(prep.worktree, prep.display_suffix)?;
    add_branding_to_mozconfig(prep.worktree)?;
    ignore_local_branding_in_worktree(prep.worktree);
    Ok(())
}

/// Copy `<origin>/mozconfig` into `<worktree>/mozconfig` if the worktree
/// doesn't already have one and the origin does. No-op otherwise — this is
/// the "best-effort" entry point used by worktree creators that don't run the
/// full branding flow. Copy failures are logged and swallowed; nothing else
/// in worktree setup should be blocked by a missing mozconfig.
pub fn copy_mozconfig_from_origin(origin: &Path, worktree: &Path) {
    let target = worktree.join("mozconfig");
    if target.exists() {
        return;
    }
    let source = origin.join("mozconfig");
    if !source.is_file() {
        return;
    }
    if let Err(e) = std::fs::copy(&source, &target) {
        eprintln!(
            "⚠ Failed to copy {} → {} ({}).",
            source.display(),
            target.display(),
            e
        );
    }
}

/// Ensure the worktree has a `mozconfig`.
///
/// Order of preference:
/// 1. Already present in the worktree (e.g. copied by `.worktree-config.toml`'s
///    `[copy-patterns]`) — no-op.
/// 2. Plain file at `<origin>/mozconfig` — copy directly.
/// 3. Neither — write an empty file so the branding option can still be
///    appended.
///
/// Copy failures are downgraded to a warning + empty fallback. A failing
/// `mozconfig` sync should not abort branding setup.
fn ensure_mozconfig(origin: &Path, worktree: &Path) -> Result<()> {
    copy_mozconfig_from_origin(origin, worktree);
    let target = worktree.join("mozconfig");
    if target.exists() {
        return Ok(());
    }

    std::fs::write(&target, "")
        .with_context(|| format!("Failed to create {}", target.display()))?;
    Ok(())
}

fn ensure_local_branding(worktree: &Path) -> Result<()> {
    let local = worktree.join("browser").join("branding").join("local");
    if local.exists() {
        return Ok(());
    }
    let template = worktree
        .join("browser")
        .join("branding")
        .join("unofficial");
    if !template.exists() {
        anyhow::bail!(
            "Neither {} nor {} exists — is {} a Firefox checkout?",
            local.display(),
            template.display(),
            worktree.display()
        );
    }
    seed_local_branding(&template, &local).with_context(|| {
        format!(
            "Failed to seed {} from {}",
            local.display(),
            template.display()
        )
    })?;
    Ok(())
}

// On unix, seed `local/` from `unofficial/` with relative symlinks for
// everything except `configure.sh`, which is copied as a real file so
// `set_app_display_name` can edit it without modifying the shared branding.
#[cfg(unix)]
fn seed_local_branding(source: &Path, target: &Path) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let target_path = target.join(&file_name);
        if file_name == "configure.sh" {
            std::fs::copy(entry.path(), &target_path)?;
        } else {
            let rel = PathBuf::from("..").join("unofficial").join(&file_name);
            std::os::unix::fs::symlink(&rel, &target_path)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn seed_local_branding(source: &Path, target: &Path) -> Result<()> {
    copy_dir_recursive(source, target)
}

fn set_app_display_name(worktree: &Path, suffix: &str) -> Result<()> {
    let configure_sh = worktree
        .join("browser")
        .join("branding")
        .join("local")
        .join("configure.sh");
    let display_name = format!("Firefox {}", suffix);

    let existing = std::fs::read_to_string(&configure_sh).unwrap_or_default();
    let mut found = false;
    let mut new_lines: Vec<String> = Vec::with_capacity(existing.lines().count() + 1);
    for line in existing.lines() {
        if line.trim_start().starts_with("MOZ_APP_DISPLAYNAME=") {
            new_lines.push(format!("MOZ_APP_DISPLAYNAME=\"{}\"", display_name));
            found = true;
        } else {
            new_lines.push(line.to_string());
        }
    }
    if !found {
        new_lines.push(format!("MOZ_APP_DISPLAYNAME=\"{}\"", display_name));
    }
    let mut out = new_lines.join("\n");
    out.push('\n');

    if let Some(parent) = configure_sh.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&configure_sh, out)
        .with_context(|| format!("Failed to write {}", configure_sh.display()))?;
    Ok(())
}

fn add_branding_to_mozconfig(worktree: &Path) -> Result<()> {
    let mozconfig = worktree.join("mozconfig");
    let existing = std::fs::read_to_string(&mozconfig)
        .with_context(|| format!("Failed to read {}", mozconfig.display()))?;
    if existing.lines().any(|l| l.trim() == BRANDING_OPTION) {
        return Ok(());
    }
    if mozconfig
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        anyhow::bail!(
            "{} is a symlink — per-worktree branding requires a per-worktree \
             mozconfig. Move it to `copy-patterns` (not `symlink-patterns`) in \
             your `.worktree-config.toml`.",
            mozconfig.display()
        );
    }
    let mut out = existing;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(BRANDING_OPTION);
    out.push('\n');
    std::fs::write(&mozconfig, out)
        .with_context(|| format!("Failed to write {}", mozconfig.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn copy_dir_recursive(source: &Path, target: &Path) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        if source_path.is_dir() {
            copy_dir_recursive(&source_path, &target_path)?;
        } else {
            std::fs::copy(&source_path, &target_path)?;
        }
    }
    Ok(())
}

/// Best-effort: add `browser/branding/local/` to the repo's `info/exclude`
/// (resolved via `git rev-parse --git-path` so we hit the right file in a
/// linked worktree). This lives in the common git dir so it ignores the
/// seeded branding across all worktrees of the repo — which is what we
/// want, since Foxy creates it in every worktree it sets up.
///
/// Failures here are non-fatal: branding setup has already succeeded and the
/// only cost is a noisier `git status`. We emit a warning and continue.
fn ignore_local_branding_in_worktree(worktree: &Path) {
    const ENTRY: &str = "browser/branding/local/";
    let exclude_path = match resolve_info_exclude(worktree) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "⚠ Could not locate info/exclude for {} ({}). \
                 `browser/branding/local/` will show up in `git status`.",
                worktree.display(),
                e
            );
            return;
        }
    };
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == ENTRY) {
        return;
    }
    if let Some(parent) = exclude_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!(
                "⚠ Failed to create {} ({}). `browser/branding/local/` will \
                 show up in `git status`.",
                parent.display(),
                e
            );
            return;
        }
    }
    let mut out = existing;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(ENTRY);
    out.push('\n');
    if let Err(e) = std::fs::write(&exclude_path, out) {
        eprintln!(
            "⚠ Failed to write {} ({}). `browser/branding/local/` will show \
             up in `git status`.",
            exclude_path.display(),
            e
        );
    }
}

fn resolve_info_exclude(worktree: &Path) -> Result<PathBuf> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .arg("rev-parse")
        .arg("--git-path")
        .arg("info/exclude")
        .output()
        .context("failed to spawn git")?;
    if !output.status.success() {
        anyhow::bail!(
            "git rev-parse --git-path info/exclude failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let raw = String::from_utf8(output.stdout).context("non-utf8 git output")?;
    let raw = raw.trim();
    if raw.is_empty() {
        anyhow::bail!("git returned an empty path for info/exclude");
    }
    let path = PathBuf::from(raw);
    Ok(if path.is_absolute() {
        path
    } else {
        worktree.join(path)
    })
}

/// Resolve the `moz-phab` executable.
///
/// Search order:
/// 1. `override_path` (typically the `--moz-phab` CLI flag)
/// 2. `$MOZ_PHAB` environment variable
/// 3. `$PATH` lookup for `moz-phab`
/// 4. macOS Python user-base fallbacks (`~/Library/Python/{3.13,3.12,3.11,3.10}/bin/moz-phab`)
///
/// # Errors
/// Returns an error if no `moz-phab` can be located.
pub fn resolve_moz_phab(override_path: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        anyhow::bail!("--moz-phab path does not exist: {}", p.display());
    }

    if let Ok(value) = std::env::var("MOZ_PHAB") {
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if path.exists() {
                return Ok(path);
            }
        }
    }

    if let Some(path) = which_in_path("moz-phab") {
        return Ok(path);
    }

    if let Some(home) = dirs::home_dir() {
        for ver in ["3.13", "3.12", "3.11", "3.10"] {
            let candidate = home
                .join("Library")
                .join("Python")
                .join(ver)
                .join("bin")
                .join("moz-phab");
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }

    anyhow::bail!(
        "Could not locate `moz-phab`. Install it (https://moz-conduit.readthedocs.io/) \
         or pass --moz-phab <path>."
    )
}

fn which_in_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(binary);
        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_firefox_skeleton(tmp: &TempDir) -> (PathBuf, PathBuf) {
        let origin = tmp.path().join("mozilla-central");
        let worktree = origin.join(".worktrees").join("D123");
        let unofficial = worktree.join("browser").join("branding").join("unofficial");
        std::fs::create_dir_all(&unofficial).unwrap();
        std::fs::write(
            unofficial.join("configure.sh"),
            "MOZ_APP_DISPLAYNAME=\"Nightly\"\n",
        )
        .unwrap();
        // A representative regular file and a subdirectory, so seeding tests
        // can verify both file and directory symlinks.
        std::fs::write(unofficial.join("default128.png"), b"png-bytes").unwrap();
        std::fs::create_dir_all(unofficial.join("content")).unwrap();
        std::fs::write(unofficial.join("content").join("about.png"), b"about").unwrap();
        (origin, worktree)
    }

    #[test]
    fn test_prepare_branding_seeds_local_and_sets_displayname() {
        let tmp = TempDir::new().unwrap();
        let (_, worktree) = make_firefox_skeleton(&tmp);
        // sync-config / copy-patterns is responsible for putting mozconfig in
        // the worktree before prepare_branding runs.
        std::fs::write(worktree.join("mozconfig"), "ac_add_options --enable-debug\n").unwrap();

        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "D123",
        })
        .unwrap();

        let mozconfig = std::fs::read_to_string(worktree.join("mozconfig")).unwrap();
        assert!(mozconfig.contains("--enable-debug"));
        assert!(mozconfig.contains(BRANDING_OPTION));

        let configure_sh = worktree
            .join("browser")
            .join("branding")
            .join("local")
            .join("configure.sh");
        let content = std::fs::read_to_string(&configure_sh).unwrap();
        assert!(content.contains("MOZ_APP_DISPLAYNAME=\"Firefox D123\""));
    }

    #[test]
    fn test_prepare_branding_idempotent_branding_option() {
        let tmp = TempDir::new().unwrap();
        let (_, worktree) = make_firefox_skeleton(&tmp);
        std::fs::write(worktree.join("mozconfig"), "").unwrap();

        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();
        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();

        let mozconfig = std::fs::read_to_string(worktree.join("mozconfig")).unwrap();
        let count = mozconfig.lines().filter(|l| *l == BRANDING_OPTION).count();
        assert_eq!(count, 1);
    }

    #[test]
    fn test_prepare_branding_copies_mozconfig_from_origin_if_missing() {
        let tmp = TempDir::new().unwrap();
        let (origin, worktree) = make_firefox_skeleton(&tmp);
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::write(origin.join("mozconfig"), "ac_add_options --enable-debug\n").unwrap();

        prepare_branding(&BrandingPrep {
            origin_repo: &origin,
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();

        let mozconfig = std::fs::read_to_string(worktree.join("mozconfig")).unwrap();
        assert!(mozconfig.contains("--enable-debug"));
        assert!(mozconfig.contains(BRANDING_OPTION));
    }

    #[test]
    fn test_prepare_branding_creates_empty_mozconfig_when_origin_lacks_one() {
        let tmp = TempDir::new().unwrap();
        let (origin, worktree) = make_firefox_skeleton(&tmp);
        std::fs::create_dir_all(&origin).unwrap();

        prepare_branding(&BrandingPrep {
            origin_repo: &origin,
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();

        let mozconfig = std::fs::read_to_string(worktree.join("mozconfig")).unwrap();
        assert!(mozconfig.contains(BRANDING_OPTION));
    }

    #[cfg(unix)]
    #[test]
    fn test_seed_local_branding_symlinks_non_configure_files() {
        let tmp = TempDir::new().unwrap();
        let (_, worktree) = make_firefox_skeleton(&tmp);
        std::fs::write(worktree.join("mozconfig"), "").unwrap();

        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();

        let local = worktree.join("browser").join("branding").join("local");

        // configure.sh is a real file — set_app_display_name edits it.
        let configure_sh = local.join("configure.sh");
        assert!(
            !configure_sh.symlink_metadata().unwrap().file_type().is_symlink(),
            "configure.sh must be a real file so edits don't leak into unofficial/"
        );

        // Everything else is a relative symlink back to ../unofficial/<name>.
        let icon = local.join("default128.png");
        let icon_meta = icon.symlink_metadata().unwrap();
        assert!(icon_meta.file_type().is_symlink(), "icon should be a symlink");
        assert_eq!(
            std::fs::read_link(&icon).unwrap(),
            PathBuf::from("..").join("unofficial").join("default128.png")
        );

        let content_dir = local.join("content");
        assert!(
            content_dir.symlink_metadata().unwrap().file_type().is_symlink(),
            "content/ should be a directory symlink"
        );
        // Reading through the symlink resolves to the unofficial copy.
        let about = std::fs::read(content_dir.join("about.png")).unwrap();
        assert_eq!(about, b"about");

        // And the symlinked configure.sh was NOT replaced — the upstream
        // unofficial branding still has its original content.
        let unofficial_configure = worktree
            .join("browser")
            .join("branding")
            .join("unofficial")
            .join("configure.sh");
        let unofficial_content = std::fs::read_to_string(&unofficial_configure).unwrap();
        assert!(unofficial_content.contains("\"Nightly\""));
        assert!(!unofficial_content.contains("Firefox X"));
    }

    #[test]
    fn test_prepare_branding_writes_git_info_exclude() {
        let tmp = TempDir::new().unwrap();
        let (_, worktree) = make_firefox_skeleton(&tmp);
        std::fs::write(worktree.join("mozconfig"), "").unwrap();

        // Init a plain git repo so `git rev-parse --git-path info/exclude`
        // resolves; we don't need an actual linked worktree to exercise the
        // exclude-write logic.
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&worktree)
            .arg("init")
            .arg("-q")
            .status()
            .unwrap();
        assert!(status.success(), "git init failed in test setup");

        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();

        let exclude = worktree.join(".git").join("info").join("exclude");
        let content = std::fs::read_to_string(&exclude).unwrap();
        assert!(
            content.lines().any(|l| l.trim() == "browser/branding/local/"),
            "info/exclude should list browser/branding/local/, got:\n{}",
            content
        );

        // Idempotent — a second call must not duplicate the entry.
        prepare_branding(&BrandingPrep {
            origin_repo: tmp.path(),
            worktree: &worktree,
            display_suffix: "X",
        })
        .unwrap();
        let content2 = std::fs::read_to_string(&exclude).unwrap();
        let count = content2
            .lines()
            .filter(|l| l.trim() == "browser/branding/local/")
            .count();
        assert_eq!(count, 1, "exclude entry must be written at most once");
    }
}
