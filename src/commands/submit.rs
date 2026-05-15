use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::mozilla::resolve_moz_phab;

/// Run `moz-phab submit <args...>` inside `worktree` (or the cwd-enclosing
/// worktree when `worktree` is `None`) with stdio inherited.
///
/// # Errors
/// Returns an error if no worktree can be resolved, `moz-phab` can't be
/// located, or the child can't be spawned.
pub fn run_submit(worktree: Option<&Path>, args: &[String]) -> Result<i32> {
    let worktree_path = match worktree {
        Some(p) => p.to_path_buf(),
        None => {
            let cwd =
                std::env::current_dir().context("Failed to get current working directory")?;
            current_worktree_root(&cwd).ok_or_else(|| {
                anyhow::anyhow!(
                    "Could not resolve a worktree from {}. Run from inside a git worktree.",
                    cwd.display()
                )
            })?
        }
    };

    let moz_phab = resolve_moz_phab(None)?;

    let status = Command::new(&moz_phab)
        .arg("submit")
        .args(args)
        .current_dir(&worktree_path)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to spawn {}", moz_phab.display()))?;

    Ok(status.code().unwrap_or(1))
}

fn current_worktree_root(start: &Path) -> Option<PathBuf> {
    let repo = git2::Repository::discover(start).ok()?;
    repo.workdir().map(Path::to_path_buf)
}
