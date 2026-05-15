use anyhow::Result;
use std::path::PathBuf;

use crate::storage_ctx::StorageCtx;
use worktree::selection::SelectionProvider;
use worktree::storage::read_worktree_head_branch;

/// Resolve a target worktree path: explicit feature name, interactive selection, or completion listing.
///
/// Used by `switch` (and previously `jump`, which now delegates to upstream).
/// Returns `None` when only completions were emitted and the caller should
/// not produce further output.
///
/// # Errors
/// Returns an error if storage access fails, the named target is missing
/// or ambiguous, or interactive selection fails.
pub fn resolve_worktree_target(
    target: Option<&str>,
    interactive: bool,
    list_completions: bool,
    provider: &dyn SelectionProvider,
) -> Result<Option<PathBuf>> {
    let ctx = StorageCtx::from_cwd()?;

    if list_completions {
        for feature_name in available_worktrees(&ctx)? {
            println!("{}", feature_name);
        }
        return Ok(None);
    }

    if interactive || target.is_none() {
        Ok(Some(select_worktree_interactive(&ctx, provider)?))
    } else if let Some(name) = target {
        Ok(Some(find_worktree_by_name(&ctx, name)?))
    } else {
        anyhow::bail!("No target specified for worktree jump");
    }
}

/// Try to resolve `target` to a worktree path in the current repo.
///
/// Returns `Ok(None)` if nothing matches by exact name or monogram shortcut.
/// Unlike [`resolve_worktree_target`], this never prompts and never fuzzy-
/// matches by substring — callers (e.g. `build`/`test`/`run`) use this to peek
/// at an optional id without consuming an unrelated arg.
///
/// # Errors
/// Returns an error if storage access fails.
pub fn try_resolve_worktree(target: &str) -> Result<Option<PathBuf>> {
    let ctx = StorageCtx::from_cwd()?;
    let feature_names = available_worktrees(&ctx)?;

    if feature_names.iter().any(|n| n == target) {
        return Ok(Some(ctx.get_worktree_path(target)));
    }

    for candidate in monogram_shortcut_candidates(target) {
        if feature_names.iter().any(|n| n == &candidate) {
            return Ok(Some(ctx.get_worktree_path(&candidate)));
        }
    }

    Ok(None)
}

fn available_worktrees(ctx: &StorageCtx) -> Result<Vec<String>> {
    let names = ctx.list_worktrees()?;
    Ok(names
        .into_iter()
        .filter(|name| ctx.get_worktree_path(name).exists())
        .collect())
}

fn select_worktree_interactive(
    ctx: &StorageCtx,
    provider: &dyn SelectionProvider,
) -> Result<PathBuf> {
    let feature_names = available_worktrees(ctx)?;

    if feature_names.is_empty() {
        anyhow::bail!("No worktrees found");
    }

    let options: Vec<String> = feature_names
        .iter()
        .map(|feature_name| {
            let path = ctx.get_worktree_path(feature_name);
            let branch_info = read_worktree_head_branch(&path)
                .map(|b| format!(" ({})", b))
                .unwrap_or_default();
            format!(
                "{}/{}{} ({})",
                ctx.repo_name,
                feature_name,
                branch_info,
                path.display()
            )
        })
        .collect();

    let selection = provider.select("Jump to worktree:", options.clone())?;

    let index = options
        .iter()
        .position(|o| o == &selection)
        .ok_or_else(|| anyhow::anyhow!("Selected option not found in list"))?;

    Ok(ctx.get_worktree_path(&feature_names[index]))
}

fn find_worktree_by_name(ctx: &StorageCtx, target: &str) -> Result<PathBuf> {
    let feature_names = available_worktrees(ctx)?;

    if feature_names.iter().any(|n| n == target) {
        return Ok(ctx.get_worktree_path(target));
    }

    for candidate in monogram_shortcut_candidates(target) {
        if feature_names.iter().any(|n| n == &candidate) {
            return Ok(ctx.get_worktree_path(&candidate));
        }
    }

    let matches: Vec<&String> = feature_names
        .iter()
        .filter(|n| n.contains(target))
        .collect();

    match matches.len() {
        0 => anyhow::bail!("No worktree found matching '{}'", target),
        1 => Ok(ctx.get_worktree_path(matches[0])),
        _ => {
            eprintln!("Multiple worktrees match '{}'. Please be more specific:", target);
            for name in matches {
                eprintln!("  {}", name);
            }
            anyhow::bail!("Ambiguous worktree name");
        }
    }
}

/// Map a user-typed shortcut to candidate worktree names.
///
/// - Plain digits (`12345`)        → `bug-12345`, `patch-D12345`
/// - `D<digits>` (`D123456`)       → `patch-D123456`
/// - `bug <digits>` / `bug-<digits>` → `bug-<digits>`
fn monogram_shortcut_candidates(target: &str) -> Vec<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return vec![format!("bug-{}", trimmed), format!("patch-D{}", trimmed)];
    }

    if let Some(rest) = trimmed.strip_prefix('D').or_else(|| trimmed.strip_prefix('d')) {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return vec![format!("patch-D{}", rest)];
        }
    }

    for prefix in ["bug ", "bug-", "Bug ", "BUG "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return vec![format!("bug-{}", rest)];
            }
        }
    }

    Vec::new()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_bare_digits_offers_bug_and_patch() {
        assert_eq!(
            monogram_shortcut_candidates("12345"),
            vec!["bug-12345", "patch-D12345"]
        );
    }

    #[test]
    fn shortcut_d_prefix_offers_patch() {
        assert_eq!(
            monogram_shortcut_candidates("D123456"),
            vec!["patch-D123456"]
        );
        assert_eq!(monogram_shortcut_candidates("d99"), vec!["patch-D99"]);
    }

    #[test]
    fn shortcut_bug_prefix_offers_bug() {
        assert_eq!(monogram_shortcut_candidates("bug 42"), vec!["bug-42"]);
        assert_eq!(monogram_shortcut_candidates("bug-42"), vec!["bug-42"]);
    }

    #[test]
    fn shortcut_ignores_non_id_text() {
        assert!(monogram_shortcut_candidates("auth").is_empty());
        assert!(monogram_shortcut_candidates("").is_empty());
        assert!(monogram_shortcut_candidates("Dabc").is_empty());
        assert!(monogram_shortcut_candidates("bug-feature").is_empty());
    }
}
