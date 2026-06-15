use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::git_create::{GitProgress, create_worktree_with_progress};
use crate::mozilla::{BrandingPrep, copy_mozconfig_from_origin, prepare_branding, resolve_moz_phab};
use crate::presets;
use crate::progress::{Spinner, with_silenced_stdout};
use crate::storage_ctx::StorageCtx;
use crate::ui;
use worktree::commands::remove;
use worktree::git::GitRepo;

pub struct PatchOptions {
    pub revision: String,
    pub name: Option<String>,
    pub diff_id: Option<String>,
    pub skip_dependencies: bool,
    pub include_abandoned: bool,
    pub no_commit: bool,
    pub safe_mode: bool,
    pub force_vcs: bool,
    /// After applying, run a full `mach build` in the new worktree, streaming
    /// its output to the terminal. Off by default.
    pub build: bool,
    pub moz_phab: Option<PathBuf>,
    pub extra_args: Vec<String>,
    /// Seed per-worktree `browser/branding/local/` and patch mozconfig so the
    /// build produces a distinctly-named binary. Off by default; opt in via
    /// `--local-branding`.
    pub local_branding: bool,
    /// Sparse-checkout preset for the new worktree (see [`crate::presets`]).
    /// `None` (or `full`/`none`) checks out the whole tree.
    pub preset: Option<String>,
}

/// Apply a Phabricator revision into a new worktree.
///
/// # Errors
/// Returns an error if revision parsing, worktree creation, branding prep, or
/// `moz-phab patch` fails. On `moz-phab` failure the worktree is removed.
#[allow(clippy::needless_pass_by_value)]
pub fn apply_patch(opts: PatchOptions) -> Result<()> {
    let revision = parse_revision(&opts.revision)?;
    let feature_name = opts
        .name
        .clone()
        .unwrap_or_else(|| format!("patch-{}", revision.monogram));
    let branch_name = format!("phab/{}", revision.monogram);
    let sparse = presets::patterns_for(opts.preset.as_deref())?;

    let ctx = StorageCtx::discover()?;
    let git_repo = GitRepo::open(&ctx.repo_path)?;
    let moz_phab = resolve_moz_phab(opts.moz_phab.as_deref())?;
    let worktree_path = ctx.get_worktree_path(&feature_name);
    let reused = worktree_path.exists();

    let mut spinner = Spinner::start(format!("{} — fetching latest refs", revision.monogram));

    // Pull all branches before patching: Phabricator-recorded base commits
    // often land minutes before the diff and stale local refs make moz-phab
    // fail to resolve them with a misleading "Cinnabar extension not enabled"
    // error. Non-fatal — proceed with whatever refs we have.
    if let Err(e) = fetch_origin(&ctx.repo_path) {
        spinner.suspend(|| {
            eprintln!("⚠ git fetch failed: {:#}. Continuing with local refs.", e);
        });
    }

    spinner.set(format!("{} — creating worktree", revision.monogram));

    if reused {
        if let Err(e) = detach_worktree_head(&worktree_path) {
            spinner.finish_err(format!("{} — could not detach worktree HEAD", revision.monogram));
            return Err(e);
        }
    }
    if git_repo.branch_exists(&branch_name)? {
        if let Err(e) = git_repo.delete_branch(&branch_name) {
            spinner.finish_err(format!("{} — could not delete branch", revision.monogram));
            return Err(e).with_context(|| format!("Failed to delete branch '{}'", branch_name));
        }
    }
    if !reused {
        let mono = revision.monogram.clone();
        // Create the worktree at detached HEAD — moz-phab will create
        // `phab/D…` itself. If we pre-created the branch here, moz-phab
        // would see it as taken and suffix `_2`.
        let create_result = create_worktree_with_progress(
            &ctx,
            &feature_name,
            None,
            None,
            sparse.as_deref(),
            |p| match p {
                GitProgress::UpdatingFiles { current, total, .. } => {
                    spinner.progress(current, total, format!("{} — creating worktree", mono));
                }
                GitProgress::Message(_) => {}
            },
        );
        if let Err(e) = create_result {
            spinner.finish_err(format!("{} — worktree creation failed", revision.monogram));
            return Err(e);
        }
    }

    if opts.local_branding {
        let branding_result = with_silenced_stdout(|| {
            prepare_branding(&BrandingPrep {
                origin_repo: &ctx.repo_path,
                worktree: &worktree_path,
                display_suffix: &revision.monogram,
            })
        });
        if let Err(e) = branding_result {
            if !reused {
                rollback_worktree(&feature_name);
            }
            spinner.finish_err(format!("{} — branding prep failed", revision.monogram));
            return Err(e.context("Failed to prepare branding"));
        }
    } else {
        copy_mozconfig_from_origin(&ctx.repo_path, &worktree_path);
    }

    spinner.next(format!("{} — applying patch", revision.monogram));
    let result = run_moz_phab(&moz_phab, &branch_name, &revision.number, &opts, &worktree_path);

    match result {
        Ok((0, _)) => {
            if opts.build {
                spinner.next(format!("{} — building", revision.monogram));
                match run_mach_build(&spinner, &worktree_path) {
                    Ok(0) => {
                        spinner.finish_ok(format!(
                            "{} — applied + built → {}",
                            revision.monogram, feature_name
                        ));
                    }
                    Ok(code) => {
                        spinner.finish_warn(format!(
                            "{} — applied → {} (mach build exited {})",
                            revision.monogram, feature_name, code
                        ));
                    }
                    Err(e) => {
                        spinner.finish_warn(format!(
                            "{} — applied → {} (mach build did not run: {:#})",
                            revision.monogram, feature_name, e
                        ));
                    }
                }
            } else {
                spinner.finish_ok(format!("{} — applied → {}", revision.monogram, feature_name));
            }
            println!("cd {}", ui::shell_quote(&worktree_path.display().to_string()));
            Ok(())
        }
        Ok((code, tail)) => {
            if !reused {
                rollback_worktree(&feature_name);
                spinner.finish_err(format!("moz-phab exited {} — rolled back {}", code, feature_name));
            } else {
                spinner.finish_err(format!("moz-phab exited {}", code));
            }
            print_tail("moz-phab", &tail);
            anyhow::bail!("moz-phab exited with code {}", code)
        }
        Err(e) => {
            if !reused {
                rollback_worktree(&feature_name);
                spinner.finish_err(format!("moz-phab failed to launch — rolled back {}", feature_name));
            } else {
                spinner.finish_err(format!("moz-phab failed: {:#}", e));
            }
            Err(e)
        }
    }
}

fn print_tail(label: &str, tail: &str) {
    let tail = tail.trim();
    if tail.is_empty() {
        return;
    }
    eprintln!("--- {} output ---", label);
    eprintln!("{}", tail);
    eprintln!("---");
}

fn fetch_origin(repo_path: &Path) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .arg("fetch")
        .arg("--quiet")
        .arg("origin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("Failed to spawn git fetch")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "git fetch exited {}: {}",
            output.status.code().unwrap_or(-1),
            stderr.trim()
        );
    }
    Ok(())
}

fn detach_worktree_head(worktree_path: &Path) -> Result<()> {
    let status = Command::new("git")
        .arg("-C")
        .arg(worktree_path)
        .arg("checkout")
        .arg("--detach")
        .arg("--force")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| format!("Failed to run git in {}", worktree_path.display()))?;
    if !status.success() {
        anyhow::bail!("Failed to detach HEAD in worktree {}", worktree_path.display());
    }
    Ok(())
}

fn rollback_worktree(feature_name: &str) {
    let _ = with_silenced_stdout(|| {
        remove::remove_worktree(Some(feature_name), false, false, false, true)
    });
}

fn run_mach_build(spinner: &Spinner, worktree_path: &Path) -> Result<i32> {
    let mach_path = worktree_path.join("mach");
    if !mach_path.exists() {
        anyhow::bail!("No `mach` at {}", mach_path.display());
    }

    spinner.suspend(|| {
        let status = Command::new(&mach_path)
            .arg("build")
            .current_dir(worktree_path)
            .stdin(Stdio::null())
            .stdout(child_terminal_stdout())
            .stderr(Stdio::inherit())
            .status()
            .with_context(|| format!("Failed to spawn {}", mach_path.display()))?;
        Ok(status.code().unwrap_or(1))
    })
}

fn child_terminal_stdout() -> Stdio {
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() {
        return Stdio::inherit();
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/tty")
        .map_or_else(|_| Stdio::inherit(), Stdio::from)
}

fn run_moz_phab(
    moz_phab: &Path,
    branch_name: &str,
    revision_number: &str,
    opts: &PatchOptions,
    cwd: &Path,
) -> Result<(i32, String)> {
    let mut cmd = Command::new(moz_phab);
    cmd.arg("patch").arg("--yes").arg("--name").arg(branch_name);
    if let Some(diff_id) = &opts.diff_id {
        cmd.arg("--diff-id").arg(diff_id);
    }
    if opts.skip_dependencies {
        cmd.arg("--skip-dependencies");
    }
    if opts.include_abandoned {
        cmd.arg("--include-abandoned");
    }
    if opts.no_commit {
        cmd.arg("--no-commit");
    }
    if opts.safe_mode {
        cmd.arg("--safe-mode");
    }
    if opts.force_vcs {
        cmd.arg("--force-vcs");
    }
    for arg in &opts.extra_args {
        cmd.arg(arg);
    }
    cmd.arg(revision_number);

    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to spawn {}", moz_phab.display()))?;
    let stderr = child
        .stderr
        .take()
        .context("Failed to capture moz-phab stderr")?;
    let tail = capture_tail(stderr, 100);
    let status = child.wait().context("Failed to wait on moz-phab")?;
    Ok((status.code().unwrap_or(1), tail))
}

/// Stream a child's stderr line-by-line, keeping the last `n` lines.
fn capture_tail<R: std::io::Read>(stream: R, n: usize) -> String {
    let mut tail: VecDeque<String> = VecDeque::with_capacity(n);
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        if tail.len() == n {
            tail.pop_front();
        }
        tail.push_back(line);
    }
    tail.into_iter().collect::<Vec<_>>().join("\n")
}

#[derive(Debug, PartialEq, Eq)]
struct Revision {
    monogram: String,
    number: String,
}

fn parse_revision(input: &str) -> Result<Revision> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Revision is required");
    }
    let (number_part, _) = if let Some(rest) = trimmed.strip_prefix('D') {
        (rest, true)
    } else if let Some(rest) = trimmed.strip_prefix('d') {
        (rest, true)
    } else {
        (trimmed, false)
    };
    if number_part.is_empty() || !number_part.chars().all(|c| c.is_ascii_digit()) {
        anyhow::bail!(
            "Invalid revision '{}': expected D-prefixed number (e.g., D123456) or plain digits",
            input
        );
    }
    Ok(Revision {
        monogram: format!("D{}", number_part),
        number: number_part.to_string(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_revision_d_prefix() {
        let r = parse_revision("D123456").unwrap();
        assert_eq!(r.monogram, "D123456");
        assert_eq!(r.number, "123456");
    }

    #[test]
    fn test_parse_revision_lowercase_d() {
        let r = parse_revision("d123").unwrap();
        assert_eq!(r.monogram, "D123");
        assert_eq!(r.number, "123");
    }

    #[test]
    fn test_parse_revision_bare_digits() {
        let r = parse_revision("123456").unwrap();
        assert_eq!(r.monogram, "D123456");
        assert_eq!(r.number, "123456");
    }

    #[test]
    fn test_parse_revision_rejects_garbage() {
        assert!(parse_revision("").is_err());
        assert!(parse_revision("D").is_err());
        assert!(parse_revision("Dabc").is_err());
        assert!(parse_revision("foo123").is_err());
    }
}
