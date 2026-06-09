//! # Foxy
//!
//! Git worktree management for Firefox development. Thin layer over the
//! upstream [`worktree`] crate adding `switch`/`clear`/`mach`/`patch`/`bug`
//! subcommands and Bugzilla/Phabricator/Mozilla integration.
//!
//! Always operates on a single Firefox source checkout. Set
//! `$FIREFOX_SOURCE` to point at it, or rely on the platform default —
//! `~/firefox` on macOS, `/firefox` on Linux, `C:\mozilla-source` on
//! Windows. Worktrees are stored under upstream's centralized
//! `$WORKTREE_STORAGE_ROOT/<repo>/<feature>/` (default `~/.worktrees`).

pub use worktree::{config, git, selection, storage, traits};

pub mod bugzilla;
pub mod commands;
pub mod git_create;
pub mod icons;
pub mod markdown;
pub mod mozilla;
pub mod phabricator;
pub mod presets;
pub mod progress;
pub mod storage_ctx;
pub mod ui;
pub mod worktree_head;

pub use anyhow::Result;
