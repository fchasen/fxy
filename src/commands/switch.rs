use anyhow::Result;

use crate::commands::resolve::resolve_worktree_target;
use crate::ui;
use worktree::selection::{RealSelectionProvider, SelectionProvider};

/// Resolve a worktree target and emit `cd <path>` so the shell wrapper can
/// `eval` it. Supports moztree's monogram shortcuts (e.g. `12345` → `bug-12345`).
///
/// # Errors
/// Returns an error if worktree resolution or storage access fails.
pub fn switch_worktree(
    target: Option<&str>,
    interactive: bool,
    list_completions: bool,
) -> Result<()> {
    switch_worktree_with_provider(target, interactive, list_completions, &RealSelectionProvider)
}

/// Same as [`switch_worktree`] with a custom selection provider (for testing).
///
/// # Errors
/// Returns an error if worktree resolution or storage access fails.
pub fn switch_worktree_with_provider(
    target: Option<&str>,
    interactive: bool,
    list_completions: bool,
    provider: &dyn SelectionProvider,
) -> Result<()> {
    let Some(worktree_path) = resolve_worktree_target(target, interactive, list_completions, provider)?
    else {
        return Ok(());
    };
    println!("cd {}", ui::shell_quote(&worktree_path.display().to_string()));
    Ok(())
}
