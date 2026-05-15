#![allow(clippy::unwrap_used)]

use anyhow::{Context, Result};
use assert_fs::TempDir;
use assert_fs::prelude::*;

use std::process::Command;

/// Test environment: a temp dir containing a real git repo at `<temp>/test_repo`,
/// plus a sibling `<temp>/worktrees` directory used as `WORKTREE_STORAGE_ROOT`.
/// Worktrees land at `<temp>/worktrees/test_repo/<feature>/` (upstream's
/// centralized layout).
pub struct CliTestEnvironment {
    pub repo_dir: assert_fs::fixture::ChildPath,
    pub storage_root: assert_fs::fixture::ChildPath,
    _temp_dir: TempDir,
}

impl CliTestEnvironment {
    /// Create an empty git repo with a single commit on `main`.
    ///
    /// # Errors
    /// Returns an error if the temp dir or git commands fail.
    pub fn new() -> Result<Self> {
        let temp_dir = TempDir::new().context("Failed to create temporary directory")?;
        let repo_dir = temp_dir.child("test_repo");
        repo_dir.create_dir_all()?;
        let storage_root = temp_dir.child("worktrees");
        storage_root.create_dir_all()?;

        Self::run_git_command(&repo_dir, &["init", "-b", "main"])?;
        Self::run_git_command(&repo_dir, &["config", "user.name", "Test User"])?;
        Self::run_git_command(&repo_dir, &["config", "user.email", "test@example.com"])?;
        Self::run_git_command(&repo_dir, &["config", "commit.gpgsign", "false"])?;

        repo_dir.child("README.md").write_str("# Test Repo")?;
        Self::run_git_command(&repo_dir, &["add", "."])?;
        Self::run_git_command(&repo_dir, &["commit", "-m", "Initial commit"])?;

        Ok(Self {
            repo_dir,
            storage_root,
            _temp_dir: temp_dir,
        })
    }

    fn run_git_command(repo_path: &assert_fs::fixture::ChildPath, args: &[&str]) -> Result<()> {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo_path.path())
            .output()
            .context("Failed to execute git command")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("Git command failed: {}", stderr);
        }
        Ok(())
    }

    /// Spawn a `moztree-bin` invocation rooted at the test repo with
    /// `WORKTREE_STORAGE_ROOT` pointing at this test's storage dir.
    ///
    /// # Errors
    /// Returns an error if the binary can't be located.
    pub fn run_command(&self, args: &[&str]) -> Result<assert_cmd::Command> {
        let mut cmd = assert_cmd::Command::cargo_bin("moztree-bin")
            .context("Failed to find moztree-bin binary")?;
        cmd.current_dir(self.repo_dir.path())
            .env("WORKTREE_STORAGE_ROOT", self.storage_root.path());
        cmd.args(args);
        Ok(cmd)
    }

    /// Path to where a worktree feature lives under this repo's centralized
    /// storage (`<storage_root>/test_repo/<feature>`).
    #[must_use]
    pub fn worktree_path(&self, feature_name: &str) -> assert_fs::fixture::ChildPath {
        self.storage_root.child("test_repo").child(feature_name)
    }
}
