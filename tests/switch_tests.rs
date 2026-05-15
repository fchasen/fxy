#![allow(clippy::unwrap_used)]

use anyhow::Result;
use predicates::prelude::*;
use test_support::CliTestEnvironment;

#[test]
fn switch_prints_cd_for_existing_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;

    env.run_command(&["create", "feature-a", "feature-a"])?
        .assert()
        .success();

    let assert = env.run_command(&["switch", "feature-a"])?.assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone())?;

    let worktree_path = env.worktree_path("feature-a");
    let worktree_str = worktree_path.path().display().to_string();
    let expected = format!("cd '{}'", worktree_str);
    assert!(
        stdout.contains(&expected),
        "expected `{}` in stdout, got:\n{}",
        expected,
        stdout
    );

    Ok(())
}

#[test]
fn switch_fails_for_missing_worktree() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["switch", "does-not-exist"])?
        .assert()
        .failure()
        .stderr(predicate::str::contains("No worktree found"));
    Ok(())
}

#[test]
fn switch_list_completions_emits_worktree_names() -> Result<()> {
    let env = CliTestEnvironment::new()?;
    env.run_command(&["create", "alpha", "alpha"])?
        .assert()
        .success();
    env.run_command(&["create", "beta", "beta"])?
        .assert()
        .success();

    let assert = env
        .run_command(&["switch", "--list-completions"])?
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone())?;
    let names: Vec<&str> = stdout.lines().collect();
    assert!(names.contains(&"alpha"), "got: {:?}", names);
    assert!(names.contains(&"beta"), "got: {:?}", names);
    Ok(())
}
