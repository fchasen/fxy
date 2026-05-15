use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Run `<worktree>/mach <args...>` with stdio inherited.
///
/// When `worktree` is `None`, the worktree enclosing the current working
/// directory is used (resolved via `git2::Repository::discover`).
///
/// # Errors
/// Returns an error if no worktree can be resolved, if there's no executable
/// `mach` at the worktree root, or if the child can't be spawned.
pub fn run_mach(worktree: Option<&Path>, args: &[String]) -> Result<i32> {
    let worktree_path = resolve_worktree_root(worktree)?;

    let mach_path = worktree_path.join("mach");
    validate_mach_executable(&mach_path, &worktree_path)?;

    let status = Command::new(&mach_path)
        .args(args)
        .current_dir(&worktree_path)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to spawn {}", mach_path.display()))?;

    Ok(status.code().unwrap_or(1))
}

fn current_worktree_root(start: &Path) -> Option<PathBuf> {
    let repo = git2::Repository::discover(start).ok()?;
    repo.workdir().map(Path::to_path_buf)
}

/// Resolve a worktree root: pass-through when `Some`, else discover from cwd.
///
/// # Errors
/// Returns an error when no worktree can be resolved from the current
/// directory.
pub fn resolve_worktree_root(worktree: Option<&Path>) -> Result<PathBuf> {
    match worktree {
        Some(p) => Ok(p.to_path_buf()),
        None => {
            let cwd =
                std::env::current_dir().context("Failed to get current working directory")?;
            current_worktree_root(&cwd).ok_or_else(|| {
                anyhow::anyhow!(
                    "Could not resolve a worktree from {}. Run from inside a git worktree.",
                    cwd.display()
                )
            })
        }
    }
}

/// Paths changed by `HEAD` relative to its first parent. For a root commit,
/// returns every path in `HEAD`'s tree.
///
/// # Errors
/// Returns an error if the repo at `worktree` can't be opened or if walking
/// `HEAD`'s diff fails.
pub fn changed_paths_in_head(worktree: &Path) -> Result<Vec<String>> {
    let repo = git2::Repository::open(worktree)
        .with_context(|| format!("Failed to open repo at {}", worktree.display()))?;
    let head_commit = repo.head()?.peel_to_commit()?;
    let head_tree = head_commit.tree()?;
    let parent_tree = head_commit.parent(0).ok().and_then(|c| c.tree().ok());

    let diff = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&head_tree), None)?;

    let mut paths = Vec::new();
    diff.foreach(
        &mut |delta, _| {
            if let Some(p) = delta.new_file().path().or_else(|| delta.old_file().path()) {
                paths.push(p.to_string_lossy().into_owned());
            }
            true
        },
        None,
        None,
        None,
    )?;
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// True when any `obj-*/dist/bin/firefox` exists under `worktree` — the
/// canonical signal that a full `mach build` has completed and so
/// `mach build faster` will have rules to drive.
#[must_use]
pub fn has_completed_build(worktree: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(worktree) else {
        return false;
    };
    entries.flatten().any(|e| {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            return false;
        }
        let name = e.file_name();
        let Some(name_str) = name.to_str() else {
            return false;
        };
        if !name_str.starts_with("obj-") {
            return false;
        }
        e.path().join("dist/bin/firefox").exists()
    })
}

fn validate_mach_executable(mach_path: &Path, worktree: &Path) -> Result<()> {
    if !mach_path.exists() {
        anyhow::bail!(
            "No `mach` script at {} — is {} a Firefox checkout?",
            mach_path.display(),
            worktree.display()
        );
    }
    if !mach_path.is_file() {
        anyhow::bail!("Expected a file at {}", mach_path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(mach_path)?.permissions().mode();
        if mode & 0o111 == 0 {
            anyhow::bail!("{} is not executable", mach_path.display());
        }
    }
    Ok(())
}
