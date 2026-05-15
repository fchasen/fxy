use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_EDITOR: &str = "code";

/// Open `worktree` (or the cwd-enclosing worktree when `worktree` is `None`)
/// in an editor CLI. The editor binary is `editor` when provided, else
/// `$MOZTREE_EDITOR`, else `code`. Extra `args` are forwarded before the
/// worktree path so `--new-window` and friends work.
///
/// # Errors
/// Returns an error if no worktree can be resolved or the editor can't be
/// spawned.
pub fn open_in_editor(
    worktree: Option<&Path>,
    editor: Option<&str>,
    args: &[String],
) -> Result<i32> {
    let worktree_path = resolve_worktree_root(worktree)?;
    let editor_cmd = resolve_editor(editor);

    let status = Command::new(&editor_cmd)
        .args(args)
        .arg(&worktree_path)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to spawn editor '{editor_cmd}'"))?;

    Ok(status.code().unwrap_or(1))
}

fn resolve_editor(explicit: Option<&str>) -> String {
    if let Some(e) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return e.to_string();
    }
    if let Ok(e) = std::env::var("MOZTREE_EDITOR") {
        let trimmed = e.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_EDITOR.to_string()
}

fn resolve_worktree_root(worktree: Option<&Path>) -> Result<PathBuf> {
    match worktree {
        Some(p) => Ok(p.to_path_buf()),
        None => {
            let cwd =
                std::env::current_dir().context("Failed to get current working directory")?;
            let repo = git2::Repository::discover(&cwd).ok();
            repo.and_then(|r| r.workdir().map(Path::to_path_buf))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Could not resolve a worktree from {}. Run from inside a git worktree.",
                        cwd.display()
                    )
                })
        }
    }
}
