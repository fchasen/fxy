//! End-to-end integration tests for `moztree patch`.
//!
//! We can't talk to real Phabricator from tests, so we stub `moz-phab` with a
//! fake script and pass it via `--moz-phab`. The fake records its invocation
//! into a marker file so the assertions can inspect what `patch` did.

#![allow(clippy::unwrap_used)]

use anyhow::Result;
use assert_fs::prelude::*;
use predicates::prelude::*;
use std::path::Path;
use test_support::CliTestEnvironment;

fn install_fake_moz_phab(repo_dir: &Path, exit_code: u8) -> Result<std::path::PathBuf> {
    let bin = repo_dir.join("fake-moz-phab");
    let marker = repo_dir.join("moz-phab-calls.log");
    std::fs::write(
        &bin,
        format!(
            r#"#!/usr/bin/env bash
echo "$@" >> "{marker}"
echo "cwd: $(pwd)" >> "{marker}"

# Mimic `moz-phab patch --name <branch>`: record whether the branch
# already exists at entry (moztree must drop any leftover before calling
# us, else real moz-phab would suffix `_2`), then create it at HEAD.
branch=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--name" ]; then
    branch="$arg"
  fi
  prev="$arg"
done
if [ -n "$branch" ]; then
  if git show-ref --verify --quiet "refs/heads/$branch"; then
    echo "branch-at-entry: $branch present" >> "{marker}"
  else
    echo "branch-at-entry: $branch absent" >> "{marker}"
  fi
  git checkout -B "$branch" >/dev/null 2>&1 || true
fi

exit {code}
"#,
            marker = marker.display(),
            code = exit_code
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&bin)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms)?;
    }
    Ok(bin)
}

fn setup_firefox_branding(repo: &Path) -> Result<()> {
    let unofficial = repo.join("browser").join("branding").join("unofficial");
    std::fs::create_dir_all(&unofficial)?;
    std::fs::write(
        unofficial.join("configure.sh"),
        "MOZ_APP_DISPLAYNAME=\"Nightly\"\n",
    )?;
    std::fs::write(repo.join("mozconfig"), "ac_add_options --enable-debug\n")?;
    std::fs::write(
        repo.join(".worktree-config.toml"),
        r#"[copy-patterns]
include = ["mozconfig", "browser/branding/unofficial/"]
"#,
    )?;
    Ok(())
}

#[test]
fn patch_creates_worktree_and_runs_moz_phab() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    setup_firefox_branding(env.repo_dir.path())?;
    let moz_phab = install_fake_moz_phab(env.repo_dir.path(), 0)?;

    env.run_command(&[
        "patch",
        "D12345",
        "--local-branding",
        "--moz-phab",
        moz_phab.to_str().unwrap(),
    ])?
    .assert()
    .success();

    let wt = env.worktree_path("patch-D12345");
    wt.assert(predicate::path::is_dir());
    wt.child("mozconfig")
        .assert(predicate::str::contains("--enable-debug"))
        .assert(predicate::str::contains(
            "ac_add_options --with-branding=browser/branding/local",
        ));
    wt.child("browser")
        .child("branding")
        .child("local")
        .child("configure.sh")
        .assert(predicate::str::contains(
            "MOZ_APP_DISPLAYNAME=\"Firefox D12345\"",
        ));

    let log = std::fs::read_to_string(env.repo_dir.path().join("moz-phab-calls.log"))?;
    assert!(
        log.contains("patch --yes --name phab/D12345"),
        "log: {}",
        log
    );
    assert!(log.contains("12345"), "revision number missing from call");

    Ok(())
}

#[test]
fn patch_skips_local_branding_by_default() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    setup_firefox_branding(env.repo_dir.path())?;
    let moz_phab = install_fake_moz_phab(env.repo_dir.path(), 0)?;

    env.run_command(&["patch", "D55", "--moz-phab", moz_phab.to_str().unwrap()])?
        .assert()
        .success();

    let wt = env.worktree_path("patch-D55");
    wt.assert(predicate::path::is_dir());
    // Without --local-branding, the seed directory and mozconfig override
    // must NOT be created.
    wt.child("browser")
        .child("branding")
        .child("local")
        .assert(predicate::path::missing());
    let mozconfig = std::fs::read_to_string(wt.child("mozconfig").path())?;
    assert!(
        !mozconfig.contains("--with-branding=browser/branding/local"),
        "mozconfig must not pin the local branding by default; got:\n{}",
        mozconfig
    );
    Ok(())
}

#[test]
fn patch_collision_reuses_worktree_but_drops_branch() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    setup_firefox_branding(env.repo_dir.path())?;
    let moz_phab = install_fake_moz_phab(env.repo_dir.path(), 0)?;

    env.run_command(&["patch", "D77", "--moz-phab", moz_phab.to_str().unwrap()])?
        .assert()
        .success();

    let branches_before = std::process::Command::new("git")
        .args([
            "-C",
            env.repo_dir.path().to_str().unwrap(),
            "branch",
            "--list",
            "phab/D77",
        ])
        .output()?;
    assert!(
        String::from_utf8_lossy(&branches_before.stdout).contains("phab/D77"),
        "phab/D77 should exist after first patch"
    );

    let marker = env.worktree_path("patch-D77").path().join("marker.txt");
    std::fs::write(&marker, "first")?;

    env.run_command(&["patch", "D77", "--moz-phab", moz_phab.to_str().unwrap()])?
        .assert()
        .success();

    env.worktree_path("patch-D77").assert(predicate::path::is_dir());
    env.worktree_path("patch-D77-2").assert(predicate::path::missing());
    assert!(
        marker.exists(),
        "existing worktree should be reused, not recreated"
    );

    // The leftover phab/D77 must be dropped before moz-phab runs the second
    // time (otherwise real moz-phab would suffix `_2`). Check the fake's log
    // for the branch state at each invocation rather than the final state —
    // the fake recreates the branch on its way out, like the real tool does.
    let log = std::fs::read_to_string(env.repo_dir.path().join("moz-phab-calls.log"))?;
    let calls = log.matches("patch --yes --name phab/D77").count();
    assert_eq!(calls, 2, "moz-phab should have been re-run; log: {}", log);
    let absent_count = log.matches("branch-at-entry: phab/D77 absent").count();
    assert_eq!(
        absent_count, 2,
        "moz-phab should have seen no leftover phab/D77 on either call; log:\n{}",
        log
    );
    Ok(())
}

#[test]
fn patch_rolls_back_on_moz_phab_failure() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    setup_firefox_branding(env.repo_dir.path())?;
    let moz_phab = install_fake_moz_phab(env.repo_dir.path(), 1)?;

    env.run_command(&["patch", "D999", "--moz-phab", moz_phab.to_str().unwrap()])?
        .assert()
        .failure();

    env.worktree_path("patch-D999")
        .assert(predicate::path::missing());
    Ok(())
}

#[test]
fn patch_emits_cd_on_success() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    setup_firefox_branding(env.repo_dir.path())?;
    let moz_phab = install_fake_moz_phab(env.repo_dir.path(), 0)?;

    let assert = env
        .run_command(&["patch", "D7", "--moz-phab", moz_phab.to_str().unwrap()])?
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone())?;
    let wt = env.worktree_path("patch-D7");
    let expected = format!("cd '{}'", wt.path().display());
    assert!(
        stdout.contains(&expected),
        "expected `{}` in stdout, got:\n{}",
        expected,
        stdout
    );
    Ok(())
}
