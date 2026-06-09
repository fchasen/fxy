#![allow(clippy::unwrap_used)]

use anyhow::Result;
use assert_fs::TempDir;
use assert_fs::prelude::*;
use predicates::prelude::*;
use std::path::{Path, PathBuf};
use test_support::CliTestEnvironment;

struct FakeMozPhab {
    _dir: TempDir,
    path: PathBuf,
}

fn install_fake_moz_phab(exit_code: u8) -> Result<FakeMozPhab> {
    let dir = TempDir::new()?;
    let path = dir.child("moz-phab").to_path_buf();
    std::fs::write(
        &path,
        format!(
            "#!/usr/bin/env bash\necho \"moz-phab called: $*\"\necho \"cwd: $(pwd)\"\nexit {}\n",
            exit_code
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms)?;
    }
    Ok(FakeMozPhab { _dir: dir, path })
}

fn run_in_worktree(
    env: &CliTestEnvironment,
    wt: &Path,
    moz_phab: &Path,
    args: &[&str],
) -> assert_cmd::Command {
    let mut cmd = assert_cmd::Command::cargo_bin("fxy-bin").unwrap();
    cmd.current_dir(wt)
        .env("WORKTREE_STORAGE_ROOT", env.storage_root.path())
        .env("FIREFOX_SOURCE", env.repo_dir.path())
        .env("MOZ_PHAB", moz_phab)
        .args(args);
    cmd
}

fn run_from_origin(
    env: &CliTestEnvironment,
    moz_phab: &Path,
    args: &[&str],
) -> Result<assert_cmd::Command> {
    let mut cmd = env.run_command(args)?;
    cmd.env("MOZ_PHAB", moz_phab);
    Ok(cmd)
}

#[test]
fn submit_runs_in_current_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-x", "feat-x"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-x");
    let moz_phab = install_fake_moz_phab(0)?;

    run_in_worktree(&env, wt.path(), &moz_phab.path, &["submit"])
        .assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit"));
    Ok(())
}

#[test]
fn submit_forwards_options_without_double_dash() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-args", "feat-args"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-args");
    let moz_phab = install_fake_moz_phab(0)?;

    run_in_worktree(&env, wt.path(), &moz_phab.path, &["submit", "--bug", "999"])
        .assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit --bug 999"));
    Ok(())
}

#[test]
fn submit_accepts_bug_id_prefix_from_origin() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "bug-12345", "bug-12345"])?
        .assert()
        .success();
    let wt = env.worktree_path("bug-12345");
    let moz_phab = install_fake_moz_phab(0)?;

    run_from_origin(&env, &moz_phab.path, &["submit", "12345", "--bug", "999"])?
        .assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit --bug 999"))
        .stdout(predicate::str::contains("bug-12345"));
    let _ = wt; // worktree path kept alive via env
    Ok(())
}

#[test]
fn submit_accepts_patch_revision_prefix_from_origin() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "patch-D567", "patch-D567"])?
        .assert()
        .success();
    let _wt = env.worktree_path("patch-D567");
    let moz_phab = install_fake_moz_phab(0)?;

    run_from_origin(&env, &moz_phab.path, &["submit", "D567"])?
        .assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit"))
        .stdout(predicate::str::contains("patch-D567"));
    Ok(())
}

#[test]
fn submit_unknown_id_falls_back_to_cwd_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-here", "feat-here"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-here");
    let moz_phab = install_fake_moz_phab(0)?;

    // 99999 has no matching worktree, so it stays as a moz-phab arg.
    run_in_worktree(&env, wt.path(), &moz_phab.path, &["submit", "99999"])
        .assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit 99999"));
    Ok(())
}

#[test]
fn submit_outside_worktree_falls_back_to_firefox_source() -> Result<()> {
    // From outside any worktree, `submit` targets the configured Firefox
    // source root.
    let env = CliTestEnvironment::new()?;
    let moz_phab = install_fake_moz_phab(0)?;
    let mut cmd = assert_cmd::Command::cargo_bin("fxy-bin")?;
    let outside = env.storage_root.path();
    cmd.current_dir(outside)
        .env("WORKTREE_STORAGE_ROOT", env.storage_root.path())
        .env("FIREFOX_SOURCE", env.repo_dir.path())
        .env("MOZ_PHAB", &moz_phab.path)
        .args(["submit"]);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("moz-phab called: submit"));
    Ok(())
}

#[test]
fn submit_propagates_child_exit_code() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-fail", "feat-fail"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-fail");
    let moz_phab = install_fake_moz_phab(42)?;

    run_in_worktree(&env, wt.path(), &moz_phab.path, &["submit"])
        .assert()
        .code(42);
    Ok(())
}
