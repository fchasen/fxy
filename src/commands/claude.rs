use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bugzilla::BugzillaClient;

const CLAUDE_BIN: &str = "claude";
const DEFAULT_PHAB_HOST: &str = "https://phabricator.services.mozilla.com";
const DEFAULT_BUGZILLA_HOST: &str = "https://bugzilla.mozilla.org";

/// Run `claude <args...>` inside `worktree` (or the cwd-enclosing worktree
/// when `worktree` is `None`) with stdio inherited.
///
/// When the caller passes no args, an initial prompt is derived from the
/// worktree directory name: `patch-D<id>` → `Review <phab-url>`,
/// `bug-<id>` → bug title fetched from Bugzilla.
///
/// # Errors
/// Returns an error if no worktree can be resolved or `claude` can't be
/// spawned.
pub fn run_claude(worktree: Option<&Path>, args: &[String]) -> Result<i32> {
    let worktree_path = resolve_worktree_root(worktree)?;

    let mut final_args: Vec<String> = args.to_vec();
    if final_args.is_empty() {
        if let Some(prompt) = derive_initial_prompt(&worktree_path) {
            final_args.push(prompt);
        }
    }

    let status = Command::new(CLAUDE_BIN)
        .args(&final_args)
        .current_dir(&worktree_path)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to spawn '{CLAUDE_BIN}' — is it on $PATH?"))?;

    Ok(status.code().unwrap_or(1))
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

/// Build the initial prompt for a worktree, or `None` if the directory name
/// doesn't match a known `patch-D<id>` / `bug-<id>` shape.
#[must_use]
pub fn derive_initial_prompt(worktree_path: &Path) -> Option<String> {
    let name = worktree_path.file_name()?.to_str()?;

    if let Some(monogram) = name.strip_prefix("patch-") {
        if is_phab_monogram(monogram) {
            return Some(format!("Review {}/{}", phab_web_host(), monogram));
        }
    }

    if let Some(id_str) = name.strip_prefix("bug-") {
        if let Ok(id) = id_str.parse::<u64>() {
            return Some(bug_prompt(id));
        }
    }

    None
}

fn is_phab_monogram(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('D') else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

fn phab_web_host() -> String {
    std::env::var("PHABRICATOR_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.trim_end_matches('/')
                .trim_end_matches("/api")
                .trim_end_matches('/')
                .to_string()
        })
        .unwrap_or_else(|| DEFAULT_PHAB_HOST.to_string())
}

fn bug_prompt(id: u64) -> String {
    if let Some(title) = fetch_bug_title(id) {
        return format!("Working on Bug {} - {}", id, title);
    }
    let host = std::env::var("BUGZILLA_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| DEFAULT_BUGZILLA_HOST.to_string());
    format!("Working on Bug {} — {}/show_bug.cgi?id={}", id, host, id)
}

fn fetch_bug_title(id: u64) -> Option<String> {
    let client = BugzillaClient::from_env().ok()?;
    let bug = client.get_bug(id).ok().flatten()?;
    Some(bug.summary)
}
