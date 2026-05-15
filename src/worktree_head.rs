use std::path::Path;

#[derive(Clone, Debug)]
pub struct HeadCommit {
    pub short_sha: String,
    pub summary: String,
    pub body: String,
    pub author_name: String,
    pub author_email: String,
    pub when_relative: String,
}

/// True when HEAD of the worktree at `path` has commits beyond what it was
/// forked from — i.e., the user has actually started writing work on the
/// branch.
///
/// Fast path: the branch's reflog records the OID it was created at. If HEAD
/// still points there, no new commits have been made — a tiny file read, no
/// revwalk.
///
/// Fallback (reflog missing/disabled, or HEAD has moved): check whether HEAD
/// is reachable from the main repo's HEAD. One descendant check, bounded by
/// the divergence between the two refs.
///
/// Returns `true` defensively if the repo can't be inspected — callers fall
/// back to the existing commit-info view.
#[must_use]
pub fn worktree_has_new_commits(path: &Path) -> bool {
    let Ok(repo) = git2::Repository::open(path) else {
        return true;
    };
    let Ok(head_ref) = repo.head() else {
        return true;
    };
    let Ok(head_commit) = head_ref.peel_to_commit() else {
        return true;
    };
    let head_oid = head_commit.id();

    if let Some(branch_ref) = head_ref.name() {
        if let Ok(reflog) = repo.reflog(branch_ref) {
            let n = reflog.len();
            if n > 0 {
                if let Some(oldest) = reflog.get(n - 1) {
                    if oldest.id_new() == head_oid {
                        return false;
                    }
                }
            }
        }
    }

    let main_path = repo.commondir().parent().map(Path::to_path_buf);
    let Some(main_path) = main_path else {
        return true;
    };
    let Ok(main_repo) = git2::Repository::open(&main_path) else {
        return true;
    };
    let Ok(main_head) = main_repo.head() else {
        return true;
    };
    let Ok(main_commit) = main_head.peel_to_commit() else {
        return true;
    };
    let main_oid = main_commit.id();
    if main_oid == head_oid {
        return false;
    }
    !matches!(repo.graph_descendant_of(main_oid, head_oid), Ok(true))
}

/// A single uncommitted entry from `git status --porcelain=v1`.
/// `xy` is the raw two-byte status (index, worktree) — e.g. `??` for
/// untracked, ` M` for modified-in-worktree, `A ` for staged add.
#[derive(Clone, Debug)]
pub struct UncommittedEntry {
    pub xy: [u8; 2],
    pub path: String,
}

/// Enumerate uncommitted entries in the worktree at `path` — modified,
/// added, deleted, renamed, and untracked. Shells out to `git status` so the
/// scan picks up fsmonitor (watchman) configuration — libgit2 has no
/// fsmonitor support and would always pay the full directory walk.
/// Untracked directories collapse to a single entry with a trailing `/`,
/// matching `--untracked-files=normal`.
///
/// Returns an empty list when `git` fails — callers treat "no changes" and
/// "couldn't check" the same.
#[must_use]
pub fn read_worktree_uncommitted(path: &Path) -> Vec<UncommittedEntry> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "status",
            "--porcelain=v1",
            "--untracked-files=normal",
            "--ignore-submodules=all",
            "-z",
        ])
        .output()
        .ok();
    let Some(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let mut entries: Vec<UncommittedEntry> = Vec::new();
    let mut skip_next = false;
    for record in output.stdout.split(|&b| b == 0) {
        if record.is_empty() {
            continue;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        if record.len() < 4 {
            continue;
        }
        let xy = [record[0], record[1]];
        if xy[0] == b'R' || xy[0] == b'C' {
            skip_next = true;
        }
        let path = String::from_utf8_lossy(&record[3..]).into_owned();
        entries.push(UncommittedEntry { xy, path });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

#[must_use]
pub fn read_worktree_head_commit(path: &Path) -> Option<HeadCommit> {
    let repo = git2::Repository::open(path).ok()?;
    let head = repo.head().ok()?;
    let commit = head.peel_to_commit().ok()?;

    let short_sha: String = commit.id().to_string().chars().take(7).collect();
    let summary = commit.summary().unwrap_or("").to_string();
    let body = commit.body().map(ToString::to_string).unwrap_or_default();
    let author = commit.author();
    let author_name = author.name().unwrap_or("").to_string();
    let author_email = author.email().unwrap_or("").to_string();

    let when_secs = commit.time().seconds();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let when_relative = format_relative_seconds(now_secs - when_secs);

    Some(HeadCommit {
        short_sha,
        summary,
        body,
        author_name,
        author_email,
        when_relative,
    })
}

fn format_relative_seconds(diff: i64) -> String {
    if diff < 0 {
        return "in the future".to_string();
    }
    let mins = diff / 60;
    let hours = diff / 3600;
    let days = diff / 86_400;
    let weeks = days / 7;
    let months = days / 30;
    let years = days / 365;
    match () {
        _ if diff < 60 => "just now".to_string(),
        _ if mins < 60 => format!("{} minute{} ago", mins, if mins == 1 { "" } else { "s" }),
        _ if hours < 24 => format!("{} hour{} ago", hours, if hours == 1 { "" } else { "s" }),
        _ if days < 7 => format!("{} day{} ago", days, if days == 1 { "" } else { "s" }),
        _ if weeks < 5 => format!("{} week{} ago", weeks, if weeks == 1 { "" } else { "s" }),
        _ if months < 12 => format!(
            "{} month{} ago",
            months,
            if months == 1 { "" } else { "s" }
        ),
        _ => format!("{} year{} ago", years, if years == 1 { "" } else { "s" }),
    }
}
