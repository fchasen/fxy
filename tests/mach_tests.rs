#![allow(clippy::unwrap_used)]

use anyhow::Result;
use predicates::prelude::*;
use std::path::Path;
use test_support::CliTestEnvironment;

fn install_fake_mach(worktree_path: &Path, exit_code: u8) -> Result<()> {
    let mach = worktree_path.join("mach");
    std::fs::write(
        &mach,
        format!(
            "#!/usr/bin/env bash\necho \"mach called: $*\"\necho \"cwd: $(pwd)\"\nexit {}\n",
            exit_code
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&mach)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mach, perms)?;
    }
    Ok(())
}

fn run_in_worktree(env: &CliTestEnvironment, wt: &Path, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = assert_cmd::Command::cargo_bin("fxy-bin").unwrap();
    cmd.current_dir(wt)
        .env("WORKTREE_STORAGE_ROOT", env.storage_root.path())
        .env("FIREFOX_SOURCE", env.repo_dir.path())
        .args(args);
    cmd
}

#[test]
fn build_runs_in_current_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-x", "feat-x"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-x");
    install_fake_mach(wt.path(), 0)?;

    run_in_worktree(&env, wt.path(), &["build"])
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build"));
    Ok(())
}

#[test]
fn build_forwards_options_without_double_dash() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-args", "feat-args"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-args");
    install_fake_mach(wt.path(), 0)?;

    run_in_worktree(&env, wt.path(), &["build", "--jobs", "8"])
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build --jobs 8"));
    Ok(())
}

#[test]
fn build_outside_worktree_falls_back_to_firefox_source() -> Result<()> {
    // From outside any worktree, `build` should target the configured
    // Firefox source root. The fixture repo has no `mach`, so the
    // expected outcome is the missing-script error from that path.
    let env = CliTestEnvironment::new()?;
    let mut cmd = assert_cmd::Command::cargo_bin("fxy-bin")?;
    let outside = env.storage_root.path();
    cmd.current_dir(outside)
        .env("WORKTREE_STORAGE_ROOT", env.storage_root.path())
        .env("FIREFOX_SOURCE", env.repo_dir.path())
        .args(["build"]);
    cmd.assert()
        .failure()
        .stderr(predicate::str::contains("No `mach` script"));
    Ok(())
}

#[test]
fn build_errors_when_worktree_has_no_mach_script() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-no-mach", "feat-no-mach"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-no-mach");
    run_in_worktree(&env, wt.path(), &["build"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No `mach` script"));
    Ok(())
}

#[test]
fn build_propagates_child_exit_code() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-fail", "feat-fail"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-fail");
    install_fake_mach(wt.path(), 42)?;

    run_in_worktree(&env, wt.path(), &["build"]).assert().code(42);
    Ok(())
}

#[test]
fn test_shortcut_invokes_mach_test() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-test", "feat-test"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-test");
    install_fake_mach(wt.path(), 0)?;

    run_in_worktree(&env, wt.path(), &["test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: test"));
    Ok(())
}

#[test]
fn build_accepts_bug_id_prefix_from_origin() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "bug-12345", "bug-12345"])?
        .assert()
        .success();
    let wt = env.worktree_path("bug-12345");
    install_fake_mach(wt.path(), 0)?;

    env.run_command(&["build", "12345", "--jobs", "8"])?
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build --jobs 8"))
        .stdout(predicate::str::contains("bug-12345"));
    Ok(())
}

#[test]
fn build_accepts_patch_revision_prefix_from_origin() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "patch-D567", "patch-D567"])?
        .assert()
        .success();
    let wt = env.worktree_path("patch-D567");
    install_fake_mach(wt.path(), 0)?;

    env.run_command(&["build", "D567"])?
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build"))
        .stdout(predicate::str::contains("patch-D567"));
    Ok(())
}

#[test]
fn build_accepts_exact_feature_name_prefix() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-target", "feat-target"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-target");
    install_fake_mach(wt.path(), 0)?;

    env.run_command(&["build", "feat-target", "clobber"])?
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build clobber"))
        .stdout(predicate::str::contains("feat-target"));
    Ok(())
}

#[test]
fn build_unknown_id_falls_back_to_cwd_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "feat-here", "feat-here"])?
        .assert()
        .success();
    let wt = env.worktree_path("feat-here");
    install_fake_mach(wt.path(), 0)?;

    // 99999 has no matching worktree, so it stays as a mach arg and we build in cwd.
    run_in_worktree(&env, wt.path(), &["build", "99999"])
        .assert()
        .success()
        .stdout(predicate::str::contains("mach called: build 99999"));
    Ok(())
}
