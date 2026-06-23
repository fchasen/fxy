//! Worktree creation via the `git` CLI with live progress.
//!
//! The upstream worktree crate uses libgit2 (`git2::Repository::worktree`) for
//! the checkout, which is single-threaded and gives no progress callback. For
//! a Firefox-sized tree this is the slow phase of `patch` / `bug`. Here we
//! shell out to `git -c checkout.workers=0 worktree add --progress …` and
//! parse its `Updating files: N% (X/Y)` stream, then call the worktree crate's
//! public helpers (`inherit_config`, `create_symlinks`, `copy_config_files`,
//! `store_worktree_origin`, `run_on_create_hooks`) for everything that comes
//! after the checkout, so behavior matches `create::create_worktree`.
//!
//! When `sparse_patterns` are supplied (see [`crate::presets`]), a non-cone
//! `git sparse-checkout set` runs between the `--no-checkout` setup and the
//! populating `reset --hard`, so only the matching subset of the Firefox tree
//! is materialized. Sparse config is per-worktree (`extensions.worktreeConfig`),
//! leaving the source checkout and other worktrees untouched.

use anyhow::{Context, Result};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::progress::with_silenced_stdout;
use crate::storage_ctx::StorageCtx;
use worktree::commands::create::{copy_config_files, create_symlinks, run_on_create_hooks};
use worktree::config::WorktreeConfig;
use worktree::git::GitRepo;
use worktree::storage::WorktreeStorage;

/// Progress event from `git worktree add --progress`.
pub enum GitProgress {
    /// `Updating files: N% (current/total)` — parsed counts.
    UpdatingFiles { percent: u8, current: u64, total: u64 },
    /// Any other line on git's stderr (e.g. "Preparing worktree", "HEAD is now at …").
    Message(String),
}

/// Create a worktree shelling out to `git`, calling `on_progress` for each
/// progress line, then run the same post-create steps as the worktree crate's
/// `create::create_worktree`.
///
/// When `sparse_patterns` is `Some`, the worktree is configured as a non-cone
/// sparse checkout with those patterns before its files are populated, so only
/// the matching subset is written to disk.
///
/// # Errors
/// - Feature name invalid, worktree path already taken, parent dir can't be created
/// - `git worktree add` exits non-zero
/// - `git sparse-checkout set` exits non-zero
/// - Any post-create step fails
pub fn create_worktree_with_progress(
    ctx: &StorageCtx,
    feature_name: &str,
    branch: Option<&str>,
    from: Option<&str>,
    sparse_patterns: Option<&[String]>,
    mut on_progress: impl FnMut(GitProgress),
) -> Result<PathBuf> {
    WorktreeStorage::validate_feature_name(feature_name)?;

    let repo_path = ctx.repo_path.as_path();
    let worktree_path = ctx.get_worktree_path(feature_name);

    if worktree_path.exists() {
        anyhow::bail!(
            "Worktree '{}' already exists at: {}",
            feature_name,
            worktree_path.display()
        );
    }

    let git_repo = GitRepo::open(repo_path)?;
    let head = match branch {
        Some(b) if git_repo.branch_exists(b)? => Head::AttachExisting(b),
        Some(b) => Head::NewBranch(b),
        None => Head::Detached,
    };

    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create parent directory: {}", parent.display()))?;
    }

    run_git_worktree_add(
        repo_path,
        head,
        &worktree_path,
        from,
        sparse_patterns,
        &mut on_progress,
    )?;

    // Best-effort post-create steps — match worktree crate's create_worktree_internal.
    // All of these `println!` to stdout (e.g. "Copying configuration files...",
    // "  Copied: foo"), which the shell wrapper would otherwise `eval` as commands.
    with_silenced_stdout(|| -> Result<()> {
        let _ = git_repo.inherit_config(&worktree_path);
        let config = WorktreeConfig::load_from_repo(repo_path).unwrap_or_default();
        create_symlinks(repo_path, &worktree_path, &config)?;
        copy_config_files(repo_path, &worktree_path, &config)?;

        let canonical = repo_path
            .canonicalize()
            .unwrap_or_else(|_| repo_path.to_path_buf());
        ctx.storage
            .store_worktree_origin(&ctx.repo_name, feature_name, &canonical.to_string_lossy())
            .context("Failed to store worktree origin information")?;

        run_on_create_hooks(&worktree_path, &config)?;
        Ok(())
    })?;

    Ok(worktree_path)
}

#[derive(Clone, Copy)]
enum Head<'a> {
    NewBranch(&'a str),
    AttachExisting(&'a str),
    Detached,
}

fn run_git_worktree_add(
    repo_path: &Path,
    head: Head<'_>,
    worktree_path: &Path,
    from: Option<&str>,
    sparse_patterns: Option<&[String]>,
    on_progress: &mut dyn FnMut(GitProgress),
) -> Result<()> {
    // Step 1 — create the worktree linkage without populating files. Fast.
    // `git worktree add` itself doesn't accept `--progress`; we split the
    // slow checkout into step 2 so we can force progress on a piped stderr.
    let mut setup = Command::new("git");
    setup
        .arg("-C")
        .arg(repo_path)
        .arg("worktree")
        .arg("add")
        .arg("--no-checkout");
    match head {
        Head::NewBranch(name) => {
            setup.arg("-b").arg(name).arg(worktree_path);
            if let Some(from_ref) = from {
                setup.arg(from_ref);
            }
        }
        Head::AttachExisting(name) => {
            setup.arg(worktree_path).arg(name);
        }
        Head::Detached => {
            setup.arg("--detach").arg(worktree_path);
            if let Some(from_ref) = from {
                setup.arg(from_ref);
            }
        }
    }
    setup
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let setup_out = setup
        .output()
        .context("Failed to spawn `git worktree add --no-checkout`")?;
    if !setup_out.status.success() {
        let err = String::from_utf8_lossy(&setup_out.stderr);
        anyhow::bail!(
            "`git worktree add` exited {}: {}",
            setup_out.status.code().unwrap_or(-1),
            err.trim()
        );
    }

    // Step 1.5 — narrow the worktree to a sparse subset before populating it,
    // so the reset in step 2 only writes the matching files. Per-worktree
    // config (extensions.worktreeConfig) keeps the source checkout full.
    if let Some(patterns) = sparse_patterns.filter(|p| !p.is_empty()) {
        if let Err(e) = apply_sparse_checkout(worktree_path, patterns) {
            remove_worktree_shell(repo_path, worktree_path);
            return Err(e);
        }
    }

    // Step 2 — populate index + worktree from HEAD, with parallel workers.
    // `git reset --hard` emits `Updating files: N% (X/Y)` progress to stderr
    // even when piped (it doesn't take or need `--progress`), and parallel-
    // checkout (`checkout.workers`) applies to reset per `man git-config`.
    // `git checkout HEAD -- .` was tempting but takes the partial-checkout
    // code path which emits no progress at all.
    let mut reset = Command::new("git");
    reset
        .arg("-C")
        .arg(worktree_path)
        .arg("-c")
        .arg("checkout.workers=0")
        .arg("reset")
        .arg("--hard")
        .arg("HEAD");
    reset
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = reset.spawn().context("Failed to spawn `git reset`")?;
    let stderr = child
        .stderr
        .take()
        .context("Failed to capture git stderr")?;
    let messages = stream_progress(stderr, on_progress);

    let status = child.wait().context("Failed to wait on `git reset`")?;
    if !status.success() {
        // Roll back the empty worktree shell created in step 1.
        remove_worktree_shell(repo_path, worktree_path);
        let detail = if messages.is_empty() {
            String::new()
        } else {
            format!(": {}", messages.join("; "))
        };
        anyhow::bail!(
            "`git reset --hard` exited {}{}",
            status.code().unwrap_or(-1),
            detail
        );
    }
    Ok(())
}

/// Configure `worktree_path` as a non-cone sparse checkout with `patterns`,
/// feeding them to `git sparse-checkout set --stdin`. Run after the
/// `--no-checkout` setup and before the populating `reset --hard`, so the reset
/// only materializes matching files. Non-cone mode is required: the buildable
/// presets carve subtrees and file extensions out of an otherwise-full tree,
/// which cone mode (directory allowlist) cannot express.
fn apply_sparse_checkout(worktree_path: &Path, patterns: &[String]) -> Result<()> {
    use std::io::Write;

    let mut child = Command::new("git")
        .arg("-C")
        .arg(worktree_path)
        .arg("sparse-checkout")
        .arg("set")
        .arg("--no-cone")
        .arg("--stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to spawn `git sparse-checkout set`")?;

    {
        let mut stdin = child
            .stdin
            .take()
            .context("Failed to open `git sparse-checkout` stdin")?;
        for pattern in patterns {
            writeln!(stdin, "{pattern}").context("Failed to write sparse-checkout pattern")?;
        }
    }

    let out = child
        .wait_with_output()
        .context("Failed to wait on `git sparse-checkout set`")?;
    if !out.status.success() {
        anyhow::bail!(
            "`git sparse-checkout set` exited {}: {}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Best-effort removal of the worktree shell created by `--no-checkout`, used
/// to roll back when a later step fails.
fn remove_worktree_shell(repo_path: &Path, worktree_path: &Path) {
    let _ = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("worktree")
        .arg("remove")
        .arg("--force")
        .arg(worktree_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Read git's stderr byte-stream, splitting on both `\r` (in-place progress
/// updates) and `\n`. Each non-empty segment is classified and reported via
/// `on_progress`; non-progress lines are also collected and returned so they
/// can be surfaced if git later exits non-zero.
fn stream_progress<R: Read>(
    stream: R,
    on_progress: &mut dyn FnMut(GitProgress),
) -> Vec<String> {
    let mut reader = BufReader::new(stream);
    let mut line: Vec<u8> = Vec::with_capacity(128);
    let mut messages: Vec<String> = Vec::new();
    let mut byte = [0u8; 1];
    while let Ok(1) = reader.read(&mut byte) {
        let c = byte[0];
        if c == b'\r' || c == b'\n' {
            flush_segment(&line, on_progress, &mut messages);
            line.clear();
        } else {
            line.push(c);
        }
    }
    flush_segment(&line, on_progress, &mut messages);
    messages
}

fn flush_segment(
    bytes: &[u8],
    on_progress: &mut dyn FnMut(GitProgress),
    messages: &mut Vec<String>,
) {
    if bytes.is_empty() {
        return;
    }
    let s = String::from_utf8_lossy(bytes);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some((percent, current, total)) = parse_updating_files(trimmed) {
        on_progress(GitProgress::UpdatingFiles { percent, current, total });
    } else {
        messages.push(trimmed.to_string());
        on_progress(GitProgress::Message(trimmed.to_string()));
    }
}

fn parse_updating_files(line: &str) -> Option<(u8, u64, u64)> {
    let rest = line.strip_prefix("Updating files:")?.trim();
    let pct_end = rest.find('%')?;
    let percent: u8 = rest[..pct_end].trim().parse().ok()?;
    let open = rest.find('(')?;
    let close = rest.find(')')?;
    let counts = &rest[open + 1..close];
    let (cur, tot) = counts.split_once('/')?;
    Some((percent, cur.parse().ok()?, tot.parse().ok()?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_progress_basic() {
        let (p, c, t) = parse_updating_files("Updating files:  47% (123456/263789)").unwrap();
        assert_eq!(p, 47);
        assert_eq!(c, 123_456);
        assert_eq!(t, 263_789);
    }

    #[test]
    fn parse_progress_done() {
        let (p, c, t) =
            parse_updating_files("Updating files: 100% (263789/263789), done.").unwrap();
        assert_eq!(p, 100);
        assert_eq!(c, 263_789);
        assert_eq!(t, 263_789);
    }

    #[test]
    fn parse_progress_rejects_other_lines() {
        assert!(parse_updating_files("Preparing worktree (new branch 'foo')").is_none());
        assert!(parse_updating_files("HEAD is now at deadbeef Initial commit").is_none());
    }
}
