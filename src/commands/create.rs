//! `create --preset <name>` — sparse-checkout-aware worktree creation.
//!
//! Plain `fxy create` routes through the upstream `worktree` crate, which has
//! no sparse support. When a preset is requested we instead resolve the
//! feature/branch/base-ref (prompting interactively for whatever is missing,
//! reusing the upstream selection helpers so the UX matches) and create the
//! worktree via [`create_worktree_with_progress`], which applies the sparse
//! patterns before populating the tree.

use anyhow::Result;

use crate::git_create::{GitProgress, create_worktree_with_progress};
use crate::progress::Spinner;
use crate::storage_ctx::StorageCtx;
use worktree::commands::create::{validate_branch_name, validate_feature_name};
use worktree::git::GitRepo;
use worktree::selection::{RealSelectionProvider, SelectionProvider, select_git_reference_interactive};

/// Create a sparse worktree, prompting for any of feature / branch / base-ref
/// that wasn't supplied on the command line.
///
/// # Errors
/// Returns an error if an interactive prompt is cancelled, the repository
/// can't be opened, or worktree creation (including the sparse-checkout step)
/// fails.
pub fn create_sparse(
    feature_name: Option<&str>,
    branch: Option<&str>,
    from: Option<&str>,
    patterns: &[String],
) -> Result<()> {
    let provider = RealSelectionProvider;

    let feature = match feature_name {
        Some(f) => f.to_string(),
        None => provider.get_text_input(
            "Feature name (used as the worktree directory name):",
            Some(validate_feature_name),
        )?,
    };
    let branch = match branch {
        Some(b) => b.to_string(),
        None => provider.get_text_input("Starting branch name:", Some(validate_branch_name))?,
    };

    let ctx = StorageCtx::discover()?;
    let git_repo = GitRepo::open(&ctx.repo_path)?;

    let from_ref = match from {
        Some(f) => Some(f.to_string()),
        None if git_repo.branch_exists(&branch)? => None,
        None => Some(select_git_reference_interactive(&git_repo, &provider)?),
    };

    let spinner = Spinner::start(format!("{feature} — creating worktree"));
    let result = create_worktree_with_progress(
        &ctx,
        &feature,
        Some(&branch),
        from_ref.as_deref(),
        Some(patterns),
        |p| match p {
            GitProgress::UpdatingFiles { current, total, .. } => {
                spinner.progress(current, total, format!("{feature} — creating worktree"));
            }
            GitProgress::Message(_) => {}
        },
    );

    match result {
        Ok(path) => {
            spinner.finish_ok(format!("{feature} → {}", path.display()));
            Ok(())
        }
        Err(e) => {
            spinner.finish_err(format!("{feature} — worktree creation failed"));
            Err(e)
        }
    }
}
