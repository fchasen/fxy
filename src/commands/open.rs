use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

use crate::commands::mach::resolve_worktree_root;

const DEFAULT_EDITOR: &str = "code";

/// Open `worktree` (or the resolved worktree when `worktree` is `None` —
/// see [`resolve_worktree_root`]) in an editor CLI. The editor binary is
/// `editor` when provided, else `$FOXY_EDITOR`, else `code`. Extra `args`
/// are forwarded before the worktree path so `--new-window` and friends
/// work.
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
    if let Ok(e) = std::env::var("FOXY_EDITOR") {
        let trimmed = e.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_EDITOR.to_string()
}

