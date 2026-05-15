//! # moztree
//!
//! Git worktree management for Firefox development. Thin layer over the
//! upstream [`worktree`] crate adding `switch`/`clear`/`mach`/`patch`/`bug`
//! subcommands and Bugzilla/Phabricator/Mozilla integration.
//!
//! Storage layout is upstream's centralized
//! `$WORKTREE_STORAGE_ROOT/<repo>/<feature>/` (default `~/.worktrees`); set
//! `WORKTREE_STORAGE_ROOT` to point at `~/firefox/.worktrees` for Firefox use.

pub use worktree::{config, git, selection, storage, traits};

pub mod bugzilla;
pub mod commands;
pub mod git_create;
pub mod markdown;
pub mod mozilla;
pub mod phabricator;
pub mod progress;
pub mod storage_ctx;
pub mod ui;
pub mod worktree_head;

pub use anyhow::Result;
