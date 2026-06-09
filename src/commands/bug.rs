//! `bug <id>` — open or create a worktree for a Bugzilla bug.
//!
//! Mirrors the `patch` command but skips `moz-phab patch`: a bug worktree is
//! just a fresh checkout on branch `bug/<id>`. Pass `local_branding: true`
//! to also seed `browser/branding/local/` and patch mozconfig for a
//! distinctly-named build; off by default.

use anyhow::{Context, Result};
use std::path::PathBuf;

use crate::git_create::{GitProgress, create_worktree_with_progress};
use crate::mozilla::{BrandingPrep, copy_mozconfig_from_origin, prepare_branding};
use crate::presets;
use crate::progress::{Spinner, with_silenced_stdout};
use crate::storage_ctx::StorageCtx;
use worktree::commands::remove;

pub struct BugWorktree {
    pub feature_name: String,
    pub path: PathBuf,
    pub reused: bool,
}

/// Open the worktree for `bug_id`, creating it (and the `bug/<id>` branch) if
/// it doesn't already exist. When `local_branding` is true, also seed
/// `browser/branding/local/` for a per-worktree build name. When `preset` is
/// set, create the worktree as a sparse checkout (see [`crate::presets`]).
///
/// # Errors
/// Returns an error if the bug id is invalid, the preset is unknown, worktree
/// creation fails, or branding prep fails. On failure during creation the
/// partial worktree is rolled back.
pub fn open_or_create_bug_worktree(
    bug_id_input: &str,
    local_branding: bool,
    preset: Option<&str>,
) -> Result<BugWorktree> {
    let bug_id = parse_bug_id(bug_id_input)?;
    let feature_name = format!("bug-{}", bug_id);
    let branch_name = format!("bug/{}", bug_id);
    let sparse = presets::patterns_for(preset)?;

    let ctx = StorageCtx::discover()?;
    let worktree_path = ctx.get_worktree_path(&feature_name);

    if worktree_path.exists() {
        let spinner = Spinner::start(format!("bug {} — already exists", bug_id));
        spinner.finish_ok(format!("{} → {}", feature_name, worktree_path.display()));
        return Ok(BugWorktree {
            feature_name,
            path: worktree_path,
            reused: true,
        });
    }

    let spinner = Spinner::start(format!("bug {} — creating worktree", bug_id));

    let create_result = create_worktree_with_progress(
        &ctx,
        &feature_name,
        Some(&branch_name),
        None,
        sparse.as_deref(),
        |p| match p {
            GitProgress::UpdatingFiles { current, total, .. } => {
                spinner.progress(current, total, format!("bug {} — creating worktree", bug_id));
            }
            GitProgress::Message(_) => {}
        },
    );
    if let Err(e) = create_result {
        spinner.finish_err(format!("bug {} — failed to create worktree", bug_id));
        return Err(e).with_context(|| format!("Failed to create worktree for bug {}", bug_id));
    }

    if local_branding {
        let branding_result = with_silenced_stdout(|| {
            prepare_branding(&BrandingPrep {
                origin_repo: &ctx.repo_path,
                worktree: &worktree_path,
                display_suffix: &format!("bug {}", bug_id),
            })
        });
        if let Err(e) = branding_result {
            rollback_worktree(&feature_name);
            spinner.finish_err(format!("bug {} — branding prep failed", bug_id));
            return Err(e.context("Failed to prepare branding"));
        }
    } else {
        copy_mozconfig_from_origin(&ctx.repo_path, &worktree_path);
    }

    spinner.finish_ok(format!("{} → {}", feature_name, worktree_path.display()));

    Ok(BugWorktree {
        feature_name,
        path: worktree_path,
        reused: false,
    })
}

fn rollback_worktree(feature_name: &str) {
    let _ = with_silenced_stdout(|| {
        remove::remove_worktree(Some(feature_name), false, false, false, true)
    });
}

fn parse_bug_id(input: &str) -> Result<u64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Bug id is required");
    }
    let stripped = trimmed
        .strip_prefix('#')
        .or_else(|| trimmed.strip_prefix("bug "))
        .or_else(|| trimmed.strip_prefix("Bug "))
        .or_else(|| trimmed.strip_prefix("BUG "))
        .unwrap_or(trimmed)
        .trim();
    stripped
        .parse::<u64>()
        .with_context(|| format!("Invalid bug id '{}': expected a number", input))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_plain_digits() {
        assert_eq!(parse_bug_id("12345").unwrap(), 12345);
    }

    #[test]
    fn parse_hash_prefix() {
        assert_eq!(parse_bug_id("#12345").unwrap(), 12345);
    }

    #[test]
    fn parse_bug_prefix() {
        assert_eq!(parse_bug_id("bug 12345").unwrap(), 12345);
        assert_eq!(parse_bug_id("Bug 12345").unwrap(), 12345);
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(parse_bug_id("").is_err());
        assert!(parse_bug_id("abc").is_err());
        assert!(parse_bug_id("D123").is_err());
    }
}
