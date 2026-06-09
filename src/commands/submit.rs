use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

use crate::commands::mach::resolve_worktree_root;
use crate::mozilla::resolve_moz_phab;

/// Run `moz-phab submit <args...>` inside `worktree` (or the resolved
/// worktree when `worktree` is `None` — see [`resolve_worktree_root`]) with
/// stdio inherited.
///
/// # Errors
/// Returns an error if no worktree can be resolved, `moz-phab` can't be
/// located, or the child can't be spawned.
pub fn run_submit(worktree: Option<&Path>, args: &[String]) -> Result<i32> {
    let worktree_path = resolve_worktree_root(worktree)?;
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
