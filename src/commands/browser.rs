//! Tabbed interactive browser: Worktrees / Patches / Bugs.
//!
//! Layout per tab is the same: tab bar at top, search box, two-pane body
//! (list + detail), footer with key hints. Each tab has its own filter and
//! cursor. Patches and Bugs load lazily in background threads the first time
//! their tab is activated; results stream in while a spinner animates.
//!
//! The Bugs tab only appears when a Bugzilla API key is configured. The
//! standalone `fxy bug list` browser (see [`crate::commands::bug_list`])
//! has both Assigned and Needinfo tabs; this in-browser tab shows assigned
//! bugs only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph, Wrap};

use crate::bugzilla::{Bug, BugzillaClient};
use crate::commands::bug_list::{
    CommentFetch, bug_matches_filter, draw_bug_detail, drain_comments, focused_detail_block,
    inner_width_for, render_bug_row,
};
use crate::commands::comments::{self, CommentView, format_unix_short};
use crate::icons;
use crate::markdown;
use crate::phabricator::{ConduitClient, Revision, RevisionComment};
use crate::storage_ctx::StorageCtx;
use crate::worktree_head::{
    HeadCommit, UncommittedEntry, read_worktree_head_commit, read_worktree_uncommitted,
    worktree_has_new_commits,
};
use worktree::storage::read_worktree_head_branch;

pub(crate) const SPINNER_FRAMES: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
pub(crate) const TICK_RATE: Duration = Duration::from_millis(120);

pub(crate) const FOXY_ORANGE: Color = Color::Rgb(0xFF, 0x7A, 0x00);
pub(crate) const FOXY_ORANGE_MUTED: Color = Color::Rgb(0xB2, 0x55, 0x00);
pub(crate) const FOXY_MAGENTA: Color = Color::Rgb(0xA0, 0x0E, 0x55);
pub(crate) const FOXY_BADGE_WIDTH: u16 = 4;

pub(crate) fn foxy_badge_spans() -> Vec<Span<'static>> {
    vec![Span::raw(" 🦊 ")]
}

// ─── Public surface ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Worktrees,
    Patches,
    Bugs,
}

impl TabKind {
    fn next(self, bugs_enabled: bool) -> Self {
        match self {
            TabKind::Worktrees => TabKind::Patches,
            TabKind::Patches => {
                if bugs_enabled {
                    TabKind::Bugs
                } else {
                    TabKind::Worktrees
                }
            }
            TabKind::Bugs => TabKind::Worktrees,
        }
    }
    fn prev(self, bugs_enabled: bool) -> Self {
        match self {
            TabKind::Worktrees => {
                if bugs_enabled {
                    TabKind::Bugs
                } else {
                    TabKind::Patches
                }
            }
            TabKind::Patches => TabKind::Worktrees,
            TabKind::Bugs => TabKind::Patches,
        }
    }
    fn label(self) -> &'static str {
        match self {
            TabKind::Worktrees => "Worktrees",
            TabKind::Patches => "Patches",
            TabKind::Bugs => "Bugs",
        }
    }
}

#[derive(Clone, Debug)]
pub struct WorktreeRow {
    pub feature_name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub commit: Option<HeadCommit>,
    pub exists: bool,
    /// Parsed bug id when `feature_name` is `bug-<digits>`.
    pub bug_id: Option<u64>,
    /// Parsed Phabricator monogram (e.g., `D12345`) when `feature_name` is
    /// `patch-D<digits>`.
    pub patch_monogram: Option<String>,
    /// True for the synthetic top-of-list entry that cds back to the origin
    /// repository checkout. Not a real worktree — it can't be removed.
    pub is_root: bool,
    /// True when this worktree contains the current working directory.
    pub is_current: bool,
    /// True when git considers this worktree prunable.
    pub is_prunable: bool,
}

#[derive(Debug)]
pub enum UnifiedAction {
    /// Print `cd <path>` and exit.
    CdTo(PathBuf),
    /// Remove the worktree (Ctrl-D on the Worktrees tab).
    RemoveWorktree(WorktreeRow),
    /// Apply a Phabricator revision (monogram like `D12345`).
    ApplyPatch(String),
    /// Run a `mach` subcommand inside `worktree`.
    RunMach {
        worktree: PathBuf,
        subcommand: &'static str,
        args: Vec<String>,
    },
    /// Run `moz-phab submit` inside `worktree`.
    RunSubmit { worktree: PathBuf },
    /// Open `worktree` in the configured editor CLI.
    OpenInEditor { worktree: PathBuf },
    /// Launch `claude` inside `worktree`.
    RunClaude { worktree: PathBuf },
    /// Create-or-open a worktree for a Bugzilla bug id (digits only).
    OpenBug(String),
    Quit,
}

/// Actions exposed inline on the active Worktrees-tab row. Each maps to a
/// CLI shortcut that already accepts an optional worktree path. `Cd` is the
/// default (left-most) action so Enter on a freshly highlighted row drops
/// into a shell at the worktree, matching the prior Enter behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetailAction {
    Cd,
    Build,
    Test,
    Run,
    Submit,
    Open,
    Claude,
    Delete,
}

impl DetailAction {
    /// Short verb shown in the footer when this action is the armed one,
    /// so the user knows what Enter will do.
    fn label(self) -> &'static str {
        match self {
            DetailAction::Cd => "switch",
            DetailAction::Build => "build",
            DetailAction::Test => "test",
            DetailAction::Run => "run",
            DetailAction::Submit => "submit",
            DetailAction::Open => "open",
            DetailAction::Claude => "prompt",
            DetailAction::Delete => "delete",
        }
    }

    /// Glyph for the inline action strip. Nerd Font codepoints from the
    /// FontAwesome-4 range when Nerd Fonts are detected; standard BMP
    /// fallbacks otherwise. See [`crate::icons`].
    fn icon(self) -> &'static str {
        let set = icons::active();
        match self {
            DetailAction::Cd => icons::action::cd(set),
            DetailAction::Build => icons::action::build(set),
            DetailAction::Test => icons::action::test(set),
            DetailAction::Run => icons::action::run(set),
            DetailAction::Submit => icons::action::submit(set),
            DetailAction::Open => icons::action::open(set),
            DetailAction::Claude => icons::action::claude(set),
            DetailAction::Delete => icons::action::delete(set),
        }
    }
}

/// Compute the action set visible for a Worktrees-tab row. Returns empty for
/// a missing worktree. Submit only appears when HEAD's author email matches
/// the local git `user.email`. Root rows get the standard mach/editor/claude
/// actions but no Delete (you can't remove the origin checkout).
fn actions_for_worktree(row: &WorktreeRow, local_email: Option<&str>) -> Vec<DetailAction> {
    if !row.exists {
        return Vec::new();
    }
    let mut actions = vec![
        DetailAction::Cd,
        DetailAction::Build,
        DetailAction::Test,
        DetailAction::Run,
    ];
    if let (Some(me), Some(commit)) = (local_email, row.commit.as_ref()) {
        if !me.is_empty() && commit.author_email.eq_ignore_ascii_case(me) {
            actions.push(DetailAction::Submit);
        }
    }
    actions.push(DetailAction::Open);
    actions.push(DetailAction::Claude);
    if !row.is_root {
        actions.push(DetailAction::Delete);
    }
    actions
}

fn unified_action_for(row: &WorktreeRow, action: DetailAction) -> UnifiedAction {
    match action {
        DetailAction::Cd => UnifiedAction::CdTo(row.path.clone()),
        DetailAction::Build => UnifiedAction::RunMach {
            worktree: row.path.clone(),
            subcommand: "build",
            args: Vec::new(),
        },
        DetailAction::Test => UnifiedAction::RunMach {
            worktree: row.path.clone(),
            subcommand: "test",
            args: vec!["--auto".to_string()],
        },
        DetailAction::Run => UnifiedAction::RunMach {
            worktree: row.path.clone(),
            subcommand: "run",
            args: Vec::new(),
        },
        DetailAction::Submit => UnifiedAction::RunSubmit {
            worktree: row.path.clone(),
        },
        DetailAction::Open => UnifiedAction::OpenInEditor {
            worktree: row.path.clone(),
        },
        DetailAction::Claude => UnifiedAction::RunClaude {
            worktree: row.path.clone(),
        },
        DetailAction::Delete => UnifiedAction::RemoveWorktree(row.clone()),
    }
}

// ─── Async fetch primitives ──────────────────────────────────────────────────

/// Top-level remote list (patches): not yet started, loading, loaded, or
/// failed. The `Loading` variant owns the channel from the background thread.
enum RemoteList<T> {
    NotStarted,
    Loading(Receiver<Result<RemoteListPayload<T>>>),
    Loaded(RemoteListPayload<T>),
    Failed(String),
}

struct RemoteListPayload<T> {
    items: Vec<T>,
}

// ─── Per-tab state ───────────────────────────────────────────────────────────

struct WorktreesTab {
    rows: Vec<WorktreeRow>,
    cursor: usize,
    filter: String,
    /// Cached "has this branch diverged from its base?" answers, keyed by
    /// worktree path. Used to suppress stale commit info on freshly-created
    /// bug worktrees: a `bug-<id>` row whose branch has no local commits yet
    /// shouldn't advertise the upstream base commit as if it were the user's
    /// own work.
    divergence: HashMap<PathBuf, DivergenceFetch>,
    /// Uncommitted-change listing per worktree path. Filled lazily as rows
    /// are highlighted, drained in the main loop.
    uncommitted: HashMap<PathBuf, UncommittedFetch>,
    /// Top-of-window offset for the list pane. Recomputed each frame inside
    /// the draw_*_pane fns to keep the cursor visible — `Cell` lets the
    /// immutable renderer update it.
    list_scroll: std::cell::Cell<u16>,
    /// Scroll offset inside the detail pane. The uncommitted-changes list
    /// can outgrow the pane; Detail focus drives this via up/down/pgup/pgdn.
    detail_scroll: u16,
    /// Which pane has keyboard focus. Detail focus scrolls the right pane
    /// (Left returns to the list); List focus drives both the row cursor
    /// and the inline action strip on the active row.
    focus: PaneFocus,
    /// Index into the active row's inline action strip. Left/Right cycle
    /// through it; Right past the last icon hands focus to the detail pane.
    /// Clamped on render — the action set changes per row.
    action_cursor: usize,
}

enum DivergenceFetch {
    Pending(Receiver<bool>),
    Done(bool),
}

enum UncommittedFetch {
    Pending(Receiver<Vec<UncommittedEntry>>),
    Done(Vec<UncommittedEntry>),
}

struct PatchesTab {
    list: RemoteList<Revision>,
    cursor: usize,
    filter: String,
    list_scroll: std::cell::Cell<u16>,
    /// Keyed by revision id; populated lazily when the user highlights a row.
    comments: HashMap<u64, RevisionCommentFetch>,
    /// Scroll offset inside the detail pane, in pre-wrap rows. Reset to 0
    /// whenever the cursor jumps to a different revision.
    detail_scroll: u16,
    /// Which pane has keyboard focus. Detail focus scrolls the right pane;
    /// Left returns to the list, mirroring the Bugs tab.
    focus: PaneFocus,
}

enum RevisionCommentFetch {
    Pending(Receiver<Vec<RevisionComment>>),
    Done(Vec<RevisionComment>),
}

/// The Bugs tab borrows the focus-aware list+detail model from
/// [`crate::commands::bug_list`]: left/right swap focus between panes, and
/// the detail pane supports its own up/down/page scrolling so long comment
/// threads stay readable.
struct BugsTab {
    list: RemoteList<Bug>,
    cursor: usize,
    filter: String,
    comments: HashMap<u64, CommentFetch>,
    list_scroll: std::cell::Cell<u16>,
    detail_scroll: u16,
    focus: PaneFocus,
}

impl BugsTab {
    fn new() -> Self {
        Self {
            list: RemoteList::NotStarted,
            cursor: 0,
            filter: String::new(),
            comments: HashMap::new(),
            list_scroll: std::cell::Cell::new(0),
            detail_scroll: 0,
            focus: PaneFocus::List,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneFocus {
    List,
    Detail,
}

/// Cursor jump for PageUp/PageDown.
const PAGE_JUMP: i32 = 10;
/// Row jump for detail-focused PageUp/PageDown on the Bugs tab. Approximate —
/// chosen so a page-down on a typical 30-row terminal skips ~one screenful.
const DETAIL_PAGE_JUMP: u16 = 18;

// ─── Unified list item ───────────────────────────────────────────────────────

/// Status of a worktree backing a bug/patch row.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LocalState {
    Current,
    Missing,
    Prunable,
    Present,
}

impl LocalState {
    pub(crate) fn from_row(row: &WorktreeRow) -> Self {
        if row.is_current {
            LocalState::Current
        } else if !row.exists {
            LocalState::Missing
        } else if row.is_prunable {
            LocalState::Prunable
        } else {
            LocalState::Present
        }
    }
    pub(crate) fn color(self) -> Color {
        match self {
            LocalState::Current => Color::Blue,
            LocalState::Missing => Color::Red,
            LocalState::Prunable => Color::Yellow,
            LocalState::Present => Color::White,
        }
    }
}

/// A row to render in the list pane. Each tab projects its underlying data
/// into a `ListItem`; the renderer below handles both uniformly.
enum ListItem<'a> {
    Worktree(&'a WorktreeRow),
    Revision { revision: &'a Revision, local: Option<LocalState> },
}

impl ListItem<'_> {
    fn primary_label(&self) -> String {
        match self {
            ListItem::Worktree(row) => row.feature_name.clone(),
            ListItem::Revision { revision, .. } => revision.monogram(),
        }
    }
    fn primary_style(&self, selected: bool) -> Style {
        let base = match self {
            ListItem::Worktree(row) => {
                if !row.exists {
                    Style::default().fg(Color::DarkGray)
                } else if row.is_root {
                    Style::default().fg(Color::White)
                } else {
                    Style::default().fg(Color::White)
                }
            }
            ListItem::Revision { .. } => Style::default()
                .fg(FOXY_MAGENTA)
                .add_modifier(Modifier::BOLD),
        };
        if selected {
            base.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            base
        }
    }
    fn secondary(&self) -> Option<String> {
        match self {
            ListItem::Worktree(row) => row.branch.clone(),
            ListItem::Revision { revision, .. } => Some(revision.title.clone()),
        }
    }
    fn separator(&self) -> &'static str {
        match self {
            ListItem::Worktree(_) => " - ",
            _ => " ",
        }
    }
    fn status_dot(&self) -> Option<Span<'static>> {
        let (glyph, color) = match self {
            ListItem::Worktree(row) if row.is_root => ("■", Color::White),
            ListItem::Worktree(row) => ("●", LocalState::from_row(row).color()),
            ListItem::Revision { local: Some(state), .. } => ("●", state.color()),
            _ => return None,
        };
        Some(Span::styled(glyph, Style::default().fg(color)))
    }
    fn matches_filter(&self, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        let n = needle.to_lowercase();
        match self {
            ListItem::Worktree(row) => {
                row.feature_name.to_lowercase().contains(&n)
                    || row.bug_id.is_some_and(|id| id.to_string().contains(&n))
                    || row
                        .patch_monogram
                        .as_deref()
                        .is_some_and(|m| m.to_lowercase().contains(&n))
                    || row
                        .branch
                        .as_deref()
                        .is_some_and(|b| b.to_lowercase().contains(&n))
                    || row
                        .commit
                        .as_ref()
                        .is_some_and(|c| c.summary.to_lowercase().contains(&n))
            }
            ListItem::Revision { revision, .. } => {
                revision.title.to_lowercase().contains(&n)
                    || revision.monogram().to_lowercase().contains(&n)
                    || revision.status.to_lowercase().contains(&n)
            }
        }
    }
}

fn render_list_row(item: &ListItem, selected: bool) -> Line<'static> {
    let marker = if selected { "› " } else { "  " };
    let mut spans = vec![Span::raw(marker)];
    if let Some(dot) = item.status_dot() {
        spans.push(dot);
    } else {
        spans.push(Span::styled("○", Style::default().fg(Color::DarkGray)));
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled(item.primary_label(), item.primary_style(selected)));
    if let Some(secondary) = item.secondary() {
        let sep = item.separator();
        spans.push(Span::styled(
            sep.to_string(),
            Style::default().fg(Color::DarkGray),
        ));
        spans.push(Span::styled(secondary, Style::default().fg(Color::White)));
    }
    Line::from(spans)
}

// ─── Entry point ─────────────────────────────────────────────────────────────

/// Open the unified tabbed browser. Returns the action chosen by the user.
///
/// `default_tab` decides which tab is active on entry. `phabricator` is
/// optional; the Patches tab renders a one-line "not configured" message if
/// it's missing. `bugzilla` is optional; when `None` the Bugs tab is hidden
/// from the tab bar and skipped by Tab/Shift-Tab cycling.
///
/// # Errors
/// Returns an error if storage access or the terminal setup fails.
pub fn browse(
    ctx: &StorageCtx,
    default_tab: TabKind,
    phabricator: Option<&ConduitClient>,
    bugzilla: Option<&BugzillaClient>,
) -> Result<UnifiedAction> {
    let worktree_rows = collect_worktree_rows(ctx)?;
    let existing_worktrees: HashMap<String, WorktreeRow> = worktree_rows
        .iter()
        .filter(|r| !r.is_root)
        .map(|r| (r.feature_name.clone(), (*r).clone()))
        .collect();

    let phab_owned: Option<ConduitClient> = phabricator.cloned();
    let bugzilla_owned: Option<BugzillaClient> = bugzilla.cloned();
    let bugzilla_base_url: Option<String> =
        bugzilla_owned.as_ref().map(|c| c.base_url().to_string());
    let bugs_enabled = bugzilla_owned.is_some();
    let local_user_email: Option<String> = git2::Config::open_default()
        .and_then(|c| c.get_string("user.email"))
        .ok();

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(std::io::stderr());
    let mut terminal = Terminal::new(backend)?;

    // If the caller asked for the Bugs tab but it's disabled, fall back to
    // the Worktrees tab so we don't render an empty unreachable surface.
    let mut active_tab = if !bugs_enabled && default_tab == TabKind::Bugs {
        TabKind::Worktrees
    } else {
        default_tab
    };
    let mut worktrees = WorktreesTab {
        rows: worktree_rows,
        cursor: 0,
        filter: String::new(),
        divergence: HashMap::new(),
        uncommitted: HashMap::new(),
        list_scroll: std::cell::Cell::new(0),
        detail_scroll: 0,
        focus: PaneFocus::List,
        action_cursor: 0,
    };
    let mut patches = PatchesTab {
        list: RemoteList::NotStarted,
        cursor: 0,
        filter: String::new(),
        list_scroll: std::cell::Cell::new(0),
        comments: HashMap::new(),
        detail_scroll: 0,
        focus: PaneFocus::List,
    };
    let mut bugs: Option<BugsTab> = bugs_enabled.then(BugsTab::new);
    let mut spinner_tick: usize = 0;
    let mut last_tick = Instant::now();

    loop {
        // 1) Drain background channels.
        drain_remote_list(&mut patches.list);
        drain_revision_comments(&mut patches.comments);
        drain_divergence(&mut worktrees.divergence);
        drain_uncommitted(&mut worktrees.uncommitted);
        if let Some(bt) = bugs.as_mut() {
            drain_remote_list(&mut bt.list);
            drain_comments(&mut bt.comments);
        }

        // 2) Lazy kickoffs for the active tab.
        kickoff_active_tab(
            active_tab,
            &mut worktrees,
            &mut patches,
            bugs.as_mut(),
            phab_owned.as_ref(),
            bugzilla_owned.as_ref(),
        );

        // 3) Render with immutable borrows.
        terminal.draw(|frame| {
            draw_frame(
                frame,
                active_tab,
                &worktrees,
                &patches,
                bugs.as_ref(),
                &existing_worktrees,
                bugzilla_base_url.as_deref(),
                spinner_tick,
                local_user_email.as_deref(),
            );
        })?;

        // 4) Wait for input (with spinner-tick timeout).
        let timeout = TICK_RATE
            .checked_sub(last_tick.elapsed())
            .unwrap_or(Duration::from_millis(10));
        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if let Some(action) = handle_key(
                    key.code,
                    key.modifiers,
                    &mut active_tab,
                    &mut worktrees,
                    &mut patches,
                    bugs.as_mut(),
                    &existing_worktrees,
                    local_user_email.as_deref(),
                    bugs_enabled,
                ) {
                    return Ok(action);
                }
            }
        }
        if last_tick.elapsed() >= TICK_RATE {
            spinner_tick = spinner_tick.wrapping_add(1);
            last_tick = Instant::now();
        }
    }
}

// ─── Key handling ────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn handle_key(
    code: KeyCode,
    mods: KeyModifiers,
    active_tab: &mut TabKind,
    worktrees: &mut WorktreesTab,
    patches: &mut PatchesTab,
    bugs: Option<&mut BugsTab>,
    existing_worktrees: &HashMap<String, WorktreeRow>,
    local_email: Option<&str>,
    bugs_enabled: bool,
) -> Option<UnifiedAction> {
    if mods.contains(KeyModifiers::CONTROL) {
        match code {
            KeyCode::Char('c') => return Some(UnifiedAction::Quit),
            KeyCode::Char('r') => {
                refresh_active_tab(*active_tab, patches, bugs);
                return None;
            }
            _ => return None,
        }
    }

    // Tab navigation and quit happen before tab-specific handling.
    match code {
        KeyCode::Esc => return Some(UnifiedAction::Quit),
        KeyCode::Tab => {
            *active_tab = active_tab.next(bugs_enabled);
            return None;
        }
        KeyCode::BackTab => {
            *active_tab = active_tab.prev(bugs_enabled);
            return None;
        }
        _ => {}
    }

    match *active_tab {
        TabKind::Worktrees => handle_worktrees_key(code, worktrees, local_email),
        TabKind::Patches => handle_patches_key(code, patches, existing_worktrees),
        TabKind::Bugs => bugs.and_then(|bt| handle_bugs_key(code, bt, existing_worktrees)),
    }
}

/// Worktrees-tab keys. List focus drives both the row cursor and the inline
/// action strip on the active row: Up/Down moves rows, Left/Right walks the
/// icons, Enter runs the highlighted one. Right past the last icon hands
/// focus to the detail pane (scroll-only); Left in detail returns.
fn handle_worktrees_key(
    code: KeyCode,
    tab: &mut WorktreesTab,
    local_email: Option<&str>,
) -> Option<UnifiedAction> {
    match tab.focus {
        PaneFocus::List => handle_worktrees_list_key(code, tab, local_email),
        PaneFocus::Detail => handle_worktrees_detail_key(code, tab),
    }
}

fn handle_worktrees_list_key(
    code: KeyCode,
    tab: &mut WorktreesTab,
    local_email: Option<&str>,
) -> Option<UnifiedAction> {
    let row = highlighted_worktree(tab);
    let actions = row
        .as_ref()
        .map(|r| actions_for_worktree(r, local_email))
        .unwrap_or_default();
    let max = actions.len().saturating_sub(1);
    if tab.action_cursor > max {
        tab.action_cursor = max;
    }
    match code {
        KeyCode::Enter => {
            let row = row?;
            actions
                .get(tab.action_cursor)
                .map(|action| unified_action_for(&row, *action))
        }
        KeyCode::Right => {
            if actions.is_empty() || tab.action_cursor >= max {
                tab.focus = PaneFocus::Detail;
            } else {
                tab.action_cursor += 1;
            }
            None
        }
        KeyCode::Left => {
            if tab.action_cursor > 0 {
                tab.action_cursor -= 1;
            }
            None
        }
        KeyCode::Up => {
            shift_worktree_cursor(tab, -1);
            None
        }
        KeyCode::Down => {
            shift_worktree_cursor(tab, 1);
            None
        }
        KeyCode::PageUp => {
            shift_worktree_cursor(tab, -PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            shift_worktree_cursor(tab, PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            if let Some(&first) = visible_indices_worktrees(tab).first() {
                if tab.cursor != first {
                    tab.cursor = first;
                    tab.action_cursor = 0;
                    tab.detail_scroll = 0;
                }
            }
            None
        }
        KeyCode::End => {
            if let Some(&last) = visible_indices_worktrees(tab).last() {
                if tab.cursor != last {
                    tab.cursor = last;
                    tab.action_cursor = 0;
                    tab.detail_scroll = 0;
                }
            }
            None
        }
        KeyCode::Backspace => {
            tab.filter.pop();
            tab.action_cursor = 0;
            tab.detail_scroll = 0;
            None
        }
        KeyCode::Char(c) => {
            tab.filter.push(c);
            tab.action_cursor = 0;
            tab.detail_scroll = 0;
            None
        }
        _ => None,
    }
}

fn handle_worktrees_detail_key(code: KeyCode, tab: &mut WorktreesTab) -> Option<UnifiedAction> {
    match code {
        KeyCode::Left => {
            tab.focus = PaneFocus::List;
            None
        }
        KeyCode::Up => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(1);
            None
        }
        KeyCode::Down => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(1);
            None
        }
        KeyCode::PageUp => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            tab.detail_scroll = 0;
            None
        }
        _ => None,
    }
}

fn shift_worktree_cursor(tab: &mut WorktreesTab, delta: i32) {
    let visible = visible_indices_worktrees(tab);
    let before = tab.cursor;
    shift_cursor(&visible, &mut tab.cursor, delta);
    if tab.cursor != before {
        tab.action_cursor = 0;
        tab.detail_scroll = 0;
    }
}

/// Patches-tab key handling. Enter opens the worktree (cd if local, else
/// apply). Left/Right swap focus between the list and detail panes; the
/// detail pane supports its own scrolling so long comment threads stay
/// readable — mirroring the Bugs tab.
fn handle_patches_key(
    code: KeyCode,
    tab: &mut PatchesTab,
    existing: &HashMap<String, WorktreeRow>,
) -> Option<UnifiedAction> {
    if code == KeyCode::Enter {
        let rev = highlighted_revision(tab)?;
        let feature_name = rev.feature_name();
        return match existing.get(&feature_name).filter(|r| r.exists) {
            Some(row) => Some(UnifiedAction::CdTo(row.path.clone())),
            None => Some(UnifiedAction::ApplyPatch(rev.monogram())),
        };
    }
    match tab.focus {
        PaneFocus::List => handle_patches_list_key(code, tab),
        PaneFocus::Detail => handle_patches_detail_key(code, tab),
    }
}

fn handle_patches_list_key(code: KeyCode, tab: &mut PatchesTab) -> Option<UnifiedAction> {
    match code {
        KeyCode::Right => {
            tab.focus = PaneFocus::Detail;
            None
        }
        KeyCode::Up => {
            shift_patch_cursor(tab, -1);
            None
        }
        KeyCode::Down => {
            shift_patch_cursor(tab, 1);
            None
        }
        KeyCode::PageUp => {
            shift_patch_cursor(tab, -PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            shift_patch_cursor(tab, PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            if let RemoteList::Loaded(payload) = &tab.list {
                let visible = visible_indices_revisions(payload, &tab.filter, &HashMap::new());
                if let Some(&first) = visible.first() {
                    if tab.cursor != first {
                        tab.cursor = first;
                        tab.detail_scroll = 0;
                    }
                }
            }
            None
        }
        KeyCode::End => {
            if let RemoteList::Loaded(payload) = &tab.list {
                let visible = visible_indices_revisions(payload, &tab.filter, &HashMap::new());
                if let Some(&last) = visible.last() {
                    if tab.cursor != last {
                        tab.cursor = last;
                        tab.detail_scroll = 0;
                    }
                }
            }
            None
        }
        KeyCode::Backspace => {
            tab.filter.pop();
            None
        }
        KeyCode::Char(c) => {
            tab.filter.push(c);
            None
        }
        _ => None,
    }
}

fn handle_patches_detail_key(code: KeyCode, tab: &mut PatchesTab) -> Option<UnifiedAction> {
    match code {
        KeyCode::Left => {
            tab.focus = PaneFocus::List;
            None
        }
        KeyCode::Up => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(1);
            None
        }
        KeyCode::Down => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(1);
            None
        }
        KeyCode::PageUp => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            tab.detail_scroll = 0;
            None
        }
        _ => None,
    }
}

fn shift_patch_cursor(tab: &mut PatchesTab, delta: i32) {
    let RemoteList::Loaded(payload) = &tab.list else {
        return;
    };
    let visible = visible_indices_revisions(payload, &tab.filter, &HashMap::new());
    if visible.is_empty() {
        return;
    }
    let before = tab.cursor;
    shift_cursor(&visible, &mut tab.cursor, delta);
    if tab.cursor != before {
        tab.detail_scroll = 0;
    }
}

fn shift_cursor(visible: &[usize], cursor: &mut usize, delta: i32) {
    if visible.is_empty() {
        return;
    }
    let pos = visible
        .iter()
        .position(|i| *i == *cursor)
        .unwrap_or(0);
    let next = if delta > 0 {
        pos.saturating_add(delta as usize).min(visible.len() - 1)
    } else {
        pos.saturating_sub((-delta) as usize)
    };
    *cursor = visible[next];
}

fn highlighted_worktree(tab: &WorktreesTab) -> Option<WorktreeRow> {
    let visible = visible_indices_worktrees(tab);
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    visible.get(pos).map(|i| tab.rows[*i].clone())
}

fn highlighted_revision(tab: &PatchesTab) -> Option<&Revision> {
    let RemoteList::Loaded(payload) = &tab.list else { return None };
    let visible = visible_indices_revisions(payload, &tab.filter, &HashMap::new());
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    visible.get(pos).map(|i| &payload.items[*i])
}

fn visible_indices_bugs(payload: &RemoteListPayload<Bug>, filter: &str) -> Vec<usize> {
    let needle = filter.to_lowercase();
    (0..payload.items.len())
        .filter(|i| bug_matches_filter(&payload.items[*i], &needle))
        .collect()
}

fn highlighted_bug(tab: &BugsTab) -> Option<&Bug> {
    let RemoteList::Loaded(payload) = &tab.list else { return None };
    let visible = visible_indices_bugs(payload, &tab.filter);
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    visible.get(pos).map(|i| &payload.items[*i])
}

fn shift_bug_cursor(tab: &mut BugsTab, delta: i32) {
    let RemoteList::Loaded(payload) = &tab.list else { return };
    let visible = visible_indices_bugs(payload, &tab.filter);
    if visible.is_empty() {
        return;
    }
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    let next = if delta > 0 {
        pos.saturating_add(delta as usize).min(visible.len() - 1)
    } else {
        pos.saturating_sub((-delta) as usize)
    };
    let new_cursor = visible[next];
    if new_cursor != tab.cursor {
        tab.cursor = new_cursor;
        tab.detail_scroll = 0;
    }
}

/// Bugs-tab key handling. Enter opens the worktree (cd if local, else create).
/// Left/Right swap focus between the list and detail panes; the detail pane
/// supports its own scrolling so long comment threads stay readable.
fn handle_bugs_key(
    code: KeyCode,
    tab: &mut BugsTab,
    existing: &HashMap<String, WorktreeRow>,
) -> Option<UnifiedAction> {
    if code == KeyCode::Enter {
        let bug = highlighted_bug(tab)?;
        let feature_name = format!("bug-{}", bug.id);
        return match existing.get(&feature_name).filter(|r| r.exists) {
            Some(row) => Some(UnifiedAction::CdTo(row.path.clone())),
            None => Some(UnifiedAction::OpenBug(bug.id.to_string())),
        };
    }
    match tab.focus {
        PaneFocus::List => handle_bugs_list_key(code, tab),
        PaneFocus::Detail => handle_bugs_detail_key(code, tab),
    }
}

fn handle_bugs_list_key(code: KeyCode, tab: &mut BugsTab) -> Option<UnifiedAction> {
    match code {
        KeyCode::Right => {
            tab.focus = PaneFocus::Detail;
            None
        }
        KeyCode::Up => {
            shift_bug_cursor(tab, -1);
            None
        }
        KeyCode::Down => {
            shift_bug_cursor(tab, 1);
            None
        }
        KeyCode::PageUp => {
            shift_bug_cursor(tab, -PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            shift_bug_cursor(tab, PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            if let RemoteList::Loaded(payload) = &tab.list {
                let visible = visible_indices_bugs(payload, &tab.filter);
                if let Some(&first) = visible.first() {
                    tab.cursor = first;
                    tab.detail_scroll = 0;
                }
            }
            None
        }
        KeyCode::End => {
            if let RemoteList::Loaded(payload) = &tab.list {
                let visible = visible_indices_bugs(payload, &tab.filter);
                if let Some(&last) = visible.last() {
                    tab.cursor = last;
                    tab.detail_scroll = 0;
                }
            }
            None
        }
        KeyCode::Backspace => {
            tab.filter.pop();
            None
        }
        KeyCode::Char(c) => {
            tab.filter.push(c);
            None
        }
        _ => None,
    }
}

fn handle_bugs_detail_key(code: KeyCode, tab: &mut BugsTab) -> Option<UnifiedAction> {
    match code {
        KeyCode::Left => {
            tab.focus = PaneFocus::List;
            None
        }
        KeyCode::Up => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(1);
            None
        }
        KeyCode::Down => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(1);
            None
        }
        KeyCode::PageUp => {
            tab.detail_scroll = tab.detail_scroll.saturating_sub(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            tab.detail_scroll = tab.detail_scroll.saturating_add(DETAIL_PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            tab.detail_scroll = 0;
            None
        }
        _ => None,
    }
}

// ─── Filtering / visible indices ─────────────────────────────────────────────

fn visible_indices_worktrees(tab: &WorktreesTab) -> Vec<usize> {
    (0..tab.rows.len())
        .filter(|i| ListItem::Worktree(&tab.rows[*i]).matches_filter(&tab.filter))
        .collect()
}

fn visible_indices_revisions(
    payload: &RemoteListPayload<Revision>,
    filter: &str,
    _existing: &HashMap<String, WorktreeRow>,
) -> Vec<usize> {
    (0..payload.items.len())
        .filter(|i| {
            ListItem::Revision {
                revision: &payload.items[*i],
                local: None,
            }
            .matches_filter(filter)
        })
        .collect()
}

// ─── Background fetch kickoffs and drains ───────────────────────────────────

/// Drop the cached remote list (and comment cache) for the active tab so the
/// next kickoff re-fetches. No-op on the Worktrees tab, which builds its rows
/// eagerly from local git state — those don't go stale between key presses.
fn refresh_active_tab(
    tab: TabKind,
    patches: &mut PatchesTab,
    bugs: Option<&mut BugsTab>,
) {
    match tab {
        TabKind::Worktrees => {}
        TabKind::Patches => {
            patches.list = RemoteList::NotStarted;
            patches.comments.clear();
            patches.cursor = 0;
            patches.detail_scroll = 0;
            patches.list_scroll.set(0);
        }
        TabKind::Bugs => {
            if let Some(bt) = bugs {
                bt.list = RemoteList::NotStarted;
                bt.comments.clear();
                bt.cursor = 0;
                bt.detail_scroll = 0;
                bt.list_scroll.set(0);
            }
        }
    }
}

fn kickoff_active_tab(
    tab: TabKind,
    worktrees: &mut WorktreesTab,
    patches: &mut PatchesTab,
    bugs: Option<&mut BugsTab>,
    phabricator: Option<&ConduitClient>,
    bugzilla: Option<&BugzillaClient>,
) {
    match tab {
        TabKind::Worktrees => {
            kickoff_divergence_for_highlighted_bug(worktrees);
            kickoff_uncommitted_for_highlighted(worktrees);
        }
        TabKind::Patches => {
            if matches!(patches.list, RemoteList::NotStarted) {
                patches.list = match phabricator {
                    Some(client) => {
                        let client = client.clone();
                        let (tx, rx) = channel();
                        thread::spawn(move || {
                            let _ = tx.send(fetch_revision_list(&client));
                        });
                        RemoteList::Loading(rx)
                    }
                    None => RemoteList::Failed(
                        "Phabricator not configured. Set PHABRICATOR_API_TOKEN.".into(),
                    ),
                };
            }
            if let (Some(rev), Some(client)) =
                (highlighted_revision(patches).cloned(), phabricator)
            {
                patches.comments.entry(rev.id).or_insert_with(|| {
                    let client = client.clone();
                    let monogram = rev.monogram();
                    let (tx, rx) = channel();
                    thread::spawn(move || {
                        let _ = tx.send(
                            client.revision_comments(&monogram).ok().unwrap_or_default(),
                        );
                    });
                    RevisionCommentFetch::Pending(rx)
                });
            }
        }
        TabKind::Bugs => {
            if let Some(bt) = bugs {
                kickoff_bugs_tab(bt, bugzilla);
            }
        }
    }
}

/// Kick off the bug-list fetch (if not started) and, on every tick, a
/// comment fetch for the currently-highlighted bug. Both run on background
/// threads; results flow back through the per-tab drain helpers.
fn kickoff_bugs_tab(tab: &mut BugsTab, client: Option<&BugzillaClient>) {
    if matches!(tab.list, RemoteList::NotStarted) {
        tab.list = match client {
            Some(client) => {
                let client = client.clone();
                let (tx, rx) = channel();
                thread::spawn(move || {
                    let _ = tx.send(fetch_assigned_bug_list(&client));
                });
                RemoteList::Loading(rx)
            }
            None => RemoteList::Failed("Bugzilla not configured. Set BUGZILLA_API_KEY.".into()),
        };
    }
    if let (Some(bug), Some(client)) = (highlighted_bug(tab).cloned(), client) {
        tab.comments.entry(bug.id).or_insert_with(|| {
            let client = client.clone();
            let (tx, rx) = channel();
            let id = bug.id;
            thread::spawn(move || {
                let _ = tx.send(client.bug_comments(id).ok().unwrap_or_default());
            });
            CommentFetch::Pending(rx)
        });
    }
}

fn fetch_assigned_bug_list(client: &BugzillaClient) -> Result<RemoteListPayload<Bug>> {
    let me = client.whoami()?;
    if me.name.is_empty() {
        anyhow::bail!("Bugzilla /whoami returned no email; check your API key.");
    }
    let items = client.open_bugs_assigned_to(&me.name)?;
    Ok(RemoteListPayload { items })
}

/// If the highlighted row is a bug worktree we haven't inspected yet, spawn
/// a background `worktree_has_new_commits` check. Result lands in the
/// `divergence` cache on a later loop iteration; the renderer reads it to
/// decide whether to show the upstream-base commit info or hide it.
fn kickoff_divergence_for_highlighted_bug(worktrees: &mut WorktreesTab) {
    let visible = visible_indices_worktrees(worktrees);
    let pos = visible
        .iter()
        .position(|i| *i == worktrees.cursor)
        .unwrap_or(0);
    let Some(&idx) = visible.get(pos) else {
        return;
    };
    let row = &worktrees.rows[idx];
    if !row.exists || row.bug_id.is_none() {
        return;
    }
    if worktrees.divergence.contains_key(&row.path) {
        return;
    }
    let path = row.path.clone();
    let (tx, rx) = channel();
    thread::spawn(move || {
        let _ = tx.send(worktree_has_new_commits(&path));
    });
    worktrees
        .divergence
        .insert(row.path.clone(), DivergenceFetch::Pending(rx));
}

fn drain_divergence(states: &mut HashMap<PathBuf, DivergenceFetch>) {
    let mut updates: Vec<(PathBuf, bool)> = Vec::new();
    for (path, state) in states.iter() {
        if let DivergenceFetch::Pending(rx) = state {
            if let Ok(v) = rx.try_recv() {
                updates.push((path.clone(), v));
            }
        }
    }
    for (path, v) in updates {
        states.insert(path, DivergenceFetch::Done(v));
    }
}

fn drain_uncommitted(states: &mut HashMap<PathBuf, UncommittedFetch>) {
    let mut updates: Vec<(PathBuf, Vec<UncommittedEntry>)> = Vec::new();
    for (path, state) in states.iter() {
        if let UncommittedFetch::Pending(rx) = state {
            if let Ok(v) = rx.try_recv() {
                updates.push((path.clone(), v));
            }
        }
    }
    for (path, v) in updates {
        states.insert(path, UncommittedFetch::Done(v));
    }
}

/// Spawn a background `git status` walk for the highlighted worktree if we
/// haven't already cached an answer. Result lands in `uncommitted` on a
/// later loop iteration; the renderer shows the list once it arrives.
fn kickoff_uncommitted_for_highlighted(worktrees: &mut WorktreesTab) {
    let visible = visible_indices_worktrees(worktrees);
    let pos = visible
        .iter()
        .position(|i| *i == worktrees.cursor)
        .unwrap_or(0);
    let Some(&idx) = visible.get(pos) else {
        return;
    };
    let row = &worktrees.rows[idx];
    if !row.exists {
        return;
    }
    if worktrees.uncommitted.contains_key(&row.path) {
        return;
    }
    let path = row.path.clone();
    let (tx, rx) = channel();
    thread::spawn(move || {
        let _ = tx.send(read_worktree_uncommitted(&path));
    });
    worktrees
        .uncommitted
        .insert(row.path.clone(), UncommittedFetch::Pending(rx));
}

fn drain_revision_comments(states: &mut HashMap<u64, RevisionCommentFetch>) {
    let mut updates: Vec<(u64, Vec<RevisionComment>)> = Vec::new();
    for (id, state) in states.iter() {
        if let RevisionCommentFetch::Pending(rx) = state {
            if let Ok(v) = rx.try_recv() {
                updates.push((*id, v));
            }
        }
    }
    for (id, v) in updates {
        states.insert(id, RevisionCommentFetch::Done(v));
    }
}

fn drain_remote_list<T>(state: &mut RemoteList<T>) {
    let received = if let RemoteList::Loading(rx) = state {
        rx.try_recv().ok()
    } else {
        return;
    };
    if let Some(result) = received {
        *state = match result {
            Ok(payload) => RemoteList::Loaded(payload),
            Err(e) => RemoteList::Failed(format!("{:#}", e)),
        };
    }
}

// ─── Data loaders ────────────────────────────────────────────────────────────

pub(crate) fn collect_worktree_rows(ctx: &StorageCtx) -> Result<Vec<WorktreeRow>> {
    let names = ctx.list_worktrees().context("Failed to list worktrees")?;
    let mut rows: Vec<WorktreeRow> = Vec::with_capacity(names.len() + 1);

    let prunable_by_path: HashMap<PathBuf, bool> = worktree::git::GitRepo::open(&ctx.repo_path)
        .and_then(|r| r.list_worktrees_with_paths())
        .map(|list| {
            list.into_iter()
                .map(|(_, path, prunable)| (path, prunable))
                .collect()
        })
        .unwrap_or_default();

    let cwd = std::env::current_dir().ok();
    let path_is_current = |p: &Path| -> bool {
        let Some(cwd) = cwd.as_ref() else { return false };
        cwd.starts_with(p)
    };

    let root_path = ctx.repo_path.clone();
    let root_exists = root_path.exists();
    let root_is_current = path_is_current(&root_path);
    rows.push(WorktreeRow {
        feature_name: "root".to_string(),
        branch: if root_exists {
            read_worktree_head_branch(&root_path)
        } else {
            None
        },
        commit: if root_exists {
            read_worktree_head_commit(&root_path)
        } else {
            None
        },
        path: root_path,
        exists: root_exists,
        bug_id: None,
        patch_monogram: None,
        is_root: true,
        is_current: root_is_current,
        is_prunable: false,
    });

    for feature_name in names {
        let path = ctx.get_worktree_path(&feature_name);
        let exists = path.exists();
        let branch = if exists { read_worktree_head_branch(&path) } else { None };
        let commit = if exists { read_worktree_head_commit(&path) } else { None };
        let bug_id = parse_bug_feature_name(&feature_name);
        let patch_monogram = parse_patch_feature_name(&feature_name);
        let is_current = path_is_current(&path);
        let is_prunable = prunable_by_path.get(&path).copied().unwrap_or(false);
        rows.push(WorktreeRow {
            feature_name,
            path,
            branch,
            commit,
            exists,
            bug_id,
            patch_monogram,
            is_root: false,
            is_current,
            is_prunable,
        });
    }

    Ok(rows)
}

fn parse_bug_feature_name(name: &str) -> Option<u64> {
    name.strip_prefix("bug-")
        .filter(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        .and_then(|rest| rest.parse::<u64>().ok())
}

/// Parse `patch-D<digits>` into the canonical monogram `D<digits>`. Returns
/// `None` for any other shape, including `patch-D` with no digits.
fn parse_patch_feature_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("patch-")?;
    let digits = rest.strip_prefix('D').or_else(|| rest.strip_prefix('d'))?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("D{}", digits))
}

fn fetch_revision_list(client: &ConduitClient) -> Result<RemoteListPayload<Revision>> {
    let me = client.whoami()?;
    let revisions = client.revisions_to_review(&me.phid)?;
    Ok(RemoteListPayload { items: revisions })
}

// ─── Detail-kind resolution for the Worktrees tab ────────────────────────────

enum WorktreeDetail<'a> {
    Commit(&'a HeadCommit),
    NoCommit,
    Missing,
    /// Bug worktree whose branch has no commits beyond the upstream base.
    /// Rendered as a "no local commits yet" placeholder so we don't pass off
    /// the upstream tip commit as if the user wrote it.
    NoLocalChanges,
    /// Bug worktree whose divergence check is still running. Renders as a
    /// short loading line; the next frame after the check completes flips
    /// to either `Commit` or `NoLocalChanges`.
    DivergencePending,
}

// ─── Rendering ───────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn draw_frame(
    frame: &mut ratatui::Frame,
    active_tab: TabKind,
    worktrees: &WorktreesTab,
    patches: &PatchesTab,
    bugs: Option<&BugsTab>,
    existing_worktrees: &HashMap<String, WorktreeRow>,
    bugzilla_base_url: Option<&str>,
    spinner_tick: usize,
    local_email: Option<&str>,
) {
    let area = frame.area();
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // tab bar
            Constraint::Min(1),    // body
            Constraint::Length(1), // footer
        ])
        .split(area);

    draw_tab_bar(frame, outer[0], active_tab, bugs.is_some());

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(outer[1]);

    match active_tab {
        TabKind::Worktrees => {
            draw_worktrees_pane(
                frame,
                body[0],
                worktrees,
                worktrees.focus == PaneFocus::List,
                local_email,
            );
            let visible = visible_indices_worktrees(worktrees);
            let pos = visible
                .iter()
                .position(|i| *i == worktrees.cursor)
                .unwrap_or(0);
            let highlighted = visible.get(pos).map(|i| &worktrees.rows[*i]);
            draw_worktree_detail(
                frame,
                body[1],
                highlighted,
                &worktrees.divergence,
                &worktrees.uncommitted,
                spinner_tick,
                worktrees.focus == PaneFocus::Detail,
                worktrees.detail_scroll,
            );
        }
        TabKind::Patches => {
            draw_patches_pane(
                frame,
                body[0],
                patches,
                existing_worktrees,
                spinner_tick,
                patches.focus == PaneFocus::List,
            );
            draw_revision_detail(
                frame,
                body[1],
                highlighted_revision(patches),
                existing_worktrees,
                &patches.comments,
                spinner_tick,
                patches.focus == PaneFocus::Detail,
                patches.detail_scroll,
            );
        }
        TabKind::Bugs => {
            if let Some(bt) = bugs {
                draw_bugs_pane(
                    frame,
                    body[0],
                    bt,
                    existing_worktrees,
                    spinner_tick,
                    bt.focus == PaneFocus::List,
                );
                draw_bug_detail(
                    frame,
                    body[1],
                    highlighted_bug(bt),
                    &bt.comments,
                    existing_worktrees,
                    bugzilla_base_url,
                    spinner_tick,
                    bt.focus == PaneFocus::Detail,
                    bt.detail_scroll,
                );
            }
        }
    }

    let armed_action_label = if active_tab == TabKind::Worktrees {
        highlighted_worktree(worktrees).and_then(|row| {
            let actions = actions_for_worktree(&row, local_email);
            actions
                .get(worktrees.action_cursor.min(actions.len().saturating_sub(1)))
                .map(|a| a.label())
        })
    } else {
        None
    };
    let detail_focused = match active_tab {
        TabKind::Worktrees => worktrees.focus == PaneFocus::Detail,
        TabKind::Patches => patches.focus == PaneFocus::Detail,
        TabKind::Bugs => bugs.is_some_and(|b| b.focus == PaneFocus::Detail),
    };
    draw_footer(
        frame,
        outer[2],
        active_tab,
        armed_action_label,
        detail_focused,
    );
}

fn draw_tab_bar(
    frame: &mut ratatui::Frame,
    area: Rect,
    active: TabKind,
    bugs_enabled: bool,
) {
    let mut tabs: Vec<TabKind> = vec![TabKind::Worktrees, TabKind::Patches];
    if bugs_enabled {
        tabs.push(TabKind::Bugs);
    }
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    for tab in tabs {
        let is_active = tab == active;
        let style = if is_active {
            Style::default()
                .fg(Color::Black)
                .bg(FOXY_ORANGE_MUTED)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {} ", tab.label()), style));
        spans.push(Span::raw(" "));
    }
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(FOXY_BADGE_WIDTH)])
        .split(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), chunks[0]);
    frame.render_widget(Paragraph::new(Line::from(foxy_badge_spans())), chunks[1]);
}

fn draw_footer(
    frame: &mut ratatui::Frame,
    area: Rect,
    active: TabKind,
    armed_action_label: Option<&'static str>,
    detail_focused: bool,
) {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let dim = |s: &str| Span::styled(s.to_string(), Style::default().fg(Color::DarkGray));
    let on_worktrees = active == TabKind::Worktrees;

    if detail_focused {
        spans.push(styled_key("↑↓"));
        spans.push(dim(" scroll  "));
        spans.push(styled_key("←"));
        spans.push(dim(" back  "));
    } else {
        spans.push(styled_key("Enter"));
        let verb = armed_action_label.unwrap_or("switch");
        spans.push(dim(&format!(" {}  ", verb)));
        if on_worktrees && armed_action_label.is_some() {
            spans.push(styled_key("←→"));
            spans.push(dim(" pick  "));
        }
        spans.push(styled_key("Tab"));
        spans.push(dim(" next tab  "));
    }
    if matches!(active, TabKind::Patches | TabKind::Bugs) {
        spans.push(styled_key("^R"));
        spans.push(dim(" refresh  "));
    }
    spans.push(styled_key("Esc"));
    spans.push(dim(" quit"));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub(crate) fn styled_key(label: &str) -> Span<'static> {
    Span::styled(
        label.to_string(),
        Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
    )
}

// ─── List panes ──────────────────────────────────────────────────────────────

fn draw_worktrees_pane(
    frame: &mut ratatui::Frame,
    area: Rect,
    tab: &WorktreesTab,
    focused: bool,
    local_email: Option<&str>,
) {
    let visible = visible_indices_worktrees(tab);
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    let mut lines: Vec<Line> = Vec::with_capacity(visible.len().max(1));
    if visible.is_empty() {
        lines.push(empty_list_line(tab.rows.is_empty(), "No worktrees yet"));
    }
    // The list area sits inside the search-bar block, so we lose two columns
    // for the outer border. The active row uses this width to right-align
    // the action strip.
    let content_width = area.width.saturating_sub(2) as usize;
    for (i, &row_idx) in visible.iter().enumerate() {
        let row = &tab.rows[row_idx];
        let item = ListItem::Worktree(row);
        let is_active = i == pos;
        let line = render_list_row(&item, is_active);
        let line = if is_active && focused {
            decorate_with_actions(line, row, local_email, tab.action_cursor, content_width)
        } else {
            line
        };
        lines.push(line);
    }
    let cursor_row = (!visible.is_empty()).then(|| u16::try_from(pos).unwrap_or(u16::MAX));
    let count = u16::try_from(visible.len()).unwrap_or(u16::MAX);
    draw_list_pane_with_search(
        frame,
        area,
        &tab.filter,
        lines,
        &tab.list_scroll,
        cursor_row,
        count,
        focused,
    );
}

/// Append the inline action strip to the active row, right-aligned by
/// padding the gap with spaces. Falls back to the bare row when the action
/// list is empty or the pane is too narrow to fit both halves.
fn decorate_with_actions(
    line: Line<'static>,
    row: &WorktreeRow,
    local_email: Option<&str>,
    action_cursor: usize,
    content_width: usize,
) -> Line<'static> {
    let actions = actions_for_worktree(row, local_email);
    if actions.is_empty() {
        return line;
    }
    let strip_width = action_strip_width(&actions);
    let left_width: usize = line.spans.iter().map(|s| s.width()).sum();
    // Need at least one space separator between the row content and the
    // action strip — bail out if the pane is too narrow.
    if left_width + 1 + strip_width > content_width {
        return line;
    }
    let pad = content_width - left_width - strip_width;
    let armed = action_cursor.min(actions.len().saturating_sub(1));
    let mut spans = line.spans;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(action_strip_spans(&actions, Some(armed)));
    Line::from(spans)
}

fn draw_patches_pane(
    frame: &mut ratatui::Frame,
    area: Rect,
    tab: &PatchesTab,
    existing: &HashMap<String, WorktreeRow>,
    spinner_tick: usize,
    focused: bool,
) {
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor_row: Option<u16> = None;
    let mut count: u16 = 0;
    match &tab.list {
        RemoteList::NotStarted | RemoteList::Loading(_) => {
            lines.push(loading_line("Loading revisions from Phabricator", spinner_tick));
        }
        RemoteList::Failed(msg) => {
            lines.push(Line::from(Span::styled(
                msg.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        RemoteList::Loaded(payload) => {
            let visible = visible_indices_revisions(payload, &tab.filter, existing);
            let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
            if visible.is_empty() {
                lines.push(empty_list_line(
                    payload.items.is_empty(),
                    "Nothing waiting on you",
                ));
            } else {
                cursor_row = Some(u16::try_from(pos).unwrap_or(u16::MAX));
                count = u16::try_from(visible.len()).unwrap_or(u16::MAX);
            }
            for (i, &idx) in visible.iter().enumerate() {
                let rev = &payload.items[idx];
                let item = ListItem::Revision {
                    revision: rev,
                    local: existing
                        .get(&rev.feature_name())
                        .map(LocalState::from_row),
                };
                lines.push(render_list_row(&item, i == pos));
            }
        }
    }
    draw_list_pane_with_search(
        frame,
        area,
        &tab.filter,
        lines,
        &tab.list_scroll,
        cursor_row,
        count,
        focused,
    );
}

fn draw_bugs_pane(
    frame: &mut ratatui::Frame,
    area: Rect,
    tab: &BugsTab,
    existing: &HashMap<String, WorktreeRow>,
    spinner_tick: usize,
    focused: bool,
) {
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor_row: Option<u16> = None;
    let mut count: u16 = 0;
    match &tab.list {
        RemoteList::NotStarted | RemoteList::Loading(_) => {
            lines.push(loading_line("Loading assigned bugs", spinner_tick));
        }
        RemoteList::Failed(msg) => {
            lines.push(Line::from(Span::styled(
                msg.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        RemoteList::Loaded(payload) => {
            let visible = visible_indices_bugs(payload, &tab.filter);
            let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
            if visible.is_empty() {
                lines.push(empty_list_line(
                    payload.items.is_empty(),
                    "No open bugs assigned to you",
                ));
            } else {
                cursor_row = Some(u16::try_from(pos).unwrap_or(u16::MAX));
                count = u16::try_from(visible.len()).unwrap_or(u16::MAX);
            }
            for (i, &idx) in visible.iter().enumerate() {
                let bug = &payload.items[idx];
                let local = existing
                    .get(&format!("bug-{}", bug.id))
                    .map(LocalState::from_row);
                lines.push(render_bug_row(bug, local, i == pos));
            }
        }
    }
    draw_list_pane_with_search(
        frame,
        area,
        &tab.filter,
        lines,
        &tab.list_scroll,
        cursor_row,
        count,
        focused,
    );
}

/// Adjust `state` so a cursor at `cursor_row` stays inside a viewport that
/// is `visible_rows` tall. Returns the offset to pass to `Paragraph::scroll`.
pub(crate) fn compute_list_scroll(
    state: &std::cell::Cell<u16>,
    visible_rows: u16,
    cursor_row: Option<u16>,
    item_count: u16,
) -> u16 {
    if visible_rows == 0 || item_count <= visible_rows {
        state.set(0);
        return 0;
    }
    let max_scroll = item_count - visible_rows;
    let mut offset = state.get().min(max_scroll);
    if let Some(cursor) = cursor_row {
        if cursor < offset {
            offset = cursor;
        } else if cursor >= offset.saturating_add(visible_rows) {
            offset = cursor + 1 - visible_rows;
        }
    }
    state.set(offset);
    offset
}

/// Render a list pane whose top row is a search input. The block has no
/// title — the tab bar above the body already labels the active list. The
/// inner area starts with the search input, a thin divider, and the
/// scrollable list. `focused` tints the border cyan when this pane has the
/// keyboard, dim gray otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_list_pane_with_search(
    frame: &mut ratatui::Frame,
    area: Rect,
    filter: &str,
    lines: Vec<Line<'static>>,
    scroll_state: &std::cell::Cell<u16>,
    cursor_row: Option<u16>,
    item_count: u16,
    focused: bool,
) {
    let border_color = if focused { FOXY_ORANGE } else { Color::DarkGray };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // search input
            Constraint::Length(1), // divider
            Constraint::Min(0),    // list rows
        ])
        .split(inner);

    let search_line = Line::from(vec![
        Span::styled(" \u{f002} ", Style::default().fg(FOXY_ORANGE)),
        Span::styled(
            filter.to_string(),
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "▏",
            Style::default()
                .fg(FOXY_ORANGE)
                .add_modifier(Modifier::SLOW_BLINK),
        ),
    ]);
    frame.render_widget(Paragraph::new(search_line), rows[0]);

    let divider = Span::styled(
        "─".repeat(inner.width as usize),
        Style::default().fg(Color::DarkGray),
    );
    frame.render_widget(Paragraph::new(Line::from(divider)), rows[1]);

    let list_area = rows[2];
    let scroll = compute_list_scroll(scroll_state, list_area.height, cursor_row, item_count);
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)), list_area);
}

pub(crate) fn empty_list_line(no_data: bool, no_data_text: &str) -> Line<'static> {
    if no_data {
        Line::from(Span::styled(
            no_data_text.to_string(),
            Style::default().fg(Color::Yellow),
        ))
    } else {
        Line::from(Span::styled(
            "(no matches)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        ))
    }
}

pub(crate) fn loading_line(text: &str, spinner_tick: usize) -> Line<'static> {
    let spinner = SPINNER_FRAMES[spinner_tick % SPINNER_FRAMES.len()];
    Line::from(vec![
        Span::styled(spinner.to_string(), Style::default().fg(FOXY_ORANGE)),
        Span::raw(" "),
        Span::styled(
            format!("{}…", text),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

// ─── Detail panes ────────────────────────────────────────────────────────────

fn draw_worktree_detail(
    frame: &mut ratatui::Frame,
    area: Rect,
    highlighted: Option<&WorktreeRow>,
    divergence: &HashMap<PathBuf, DivergenceFetch>,
    uncommitted: &HashMap<PathBuf, UncommittedFetch>,
    spinner_tick: usize,
    focused: bool,
    scroll: u16,
) {
    let block = worktree_detail_block(focused);
    let Some(row) = highlighted else {
        frame.render_widget(block, area);
        return;
    };
    // Detail block draws a 1-col border plus 1 col of padding on each side,
    // so the usable content width is 4 narrower than the outer area.
    let content_width = area.width.saturating_sub(4) as usize;

    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("Feature  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                row.feature_name.clone(),
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Branch   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                row.branch.clone().unwrap_or_else(|| "(detached)".to_string()),
                Style::default().fg(Color::Yellow),
            ),
        ]),
        Line::from(""),
    ];

    match derive_worktree_detail(row, divergence) {
        WorktreeDetail::Missing => lines.push(Line::from(Span::styled(
            "(worktree directory missing)",
            Style::default().fg(Color::Red),
        ))),
        WorktreeDetail::NoCommit => lines.push(Line::from(Span::styled(
            "(no commit on HEAD)",
            Style::default().fg(Color::DarkGray),
        ))),
        WorktreeDetail::NoLocalChanges => lines.push(Line::from(Span::styled(
            "(no local commits yet)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        ))),
        WorktreeDetail::DivergencePending => {
            lines.push(loading_line("Checking for local changes", spinner_tick));
        }
        WorktreeDetail::Commit(commit) => push_commit_lines(&mut lines, commit),
    }

    if row.exists {
        push_uncommitted_lines(
            &mut lines,
            uncommitted.get(&row.path),
            spinner_tick,
            content_width,
        );
    }

    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .block(block),
        area,
    );
}

/// Detail block whose border tints cyan when the pane has keyboard focus,
/// matching the visual cue used by the Bugs tab.
fn worktree_detail_block(focused: bool) -> Block<'static> {
    let mut block = detail_block();
    if focused {
        block = block.border_style(Style::default().fg(FOXY_ORANGE));
    }
    block
}

/// Inline action strip spans: one icon per available action, separated by
/// a single space. `selected_idx` colors the armed icon at full brightness;
/// the rest stay dim. Pass `None` to render every icon dim.
fn action_strip_spans(
    actions: &[DetailAction],
    selected_idx: Option<usize>,
) -> Vec<Span<'static>> {
    let mut spans = Vec::with_capacity(actions.len() * 2);
    for (i, action) in actions.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let armed = selected_idx == Some(i);
        let color = if armed {
            match action {
                DetailAction::Delete => Color::Red,
                _ => FOXY_ORANGE,
            }
        } else {
            Color::DarkGray
        };
        spans.push(Span::styled(
            format!(" {} ", action.icon()),
            Style::default().fg(color),
        ));
    }
    spans
}

/// Total cell width consumed by `action_strip_spans` so the renderer can
/// right-align it inside the row. Each icon takes 3 cells (` X `); icons are
/// joined by a single space.
fn action_strip_width(actions: &[DetailAction]) -> usize {
    if actions.is_empty() {
        0
    } else {
        actions.len() * 3 + actions.len().saturating_sub(1)
    }
}

fn derive_worktree_detail<'a>(
    row: &'a WorktreeRow,
    divergence: &HashMap<PathBuf, DivergenceFetch>,
) -> WorktreeDetail<'a> {
    if !row.exists {
        return WorktreeDetail::Missing;
    }
    // Bug worktrees only show their HEAD commit once we know the branch has
    // moved past the upstream base. Otherwise the "last commit" line would be
    // the upstream tip and look like the user's work.
    if row.bug_id.is_some() {
        match divergence.get(&row.path) {
            Some(DivergenceFetch::Done(false)) => return WorktreeDetail::NoLocalChanges,
            Some(DivergenceFetch::Done(true)) => {} // fall through to commit info
            _ => return WorktreeDetail::DivergencePending,
        }
    }
    match &row.commit {
        Some(c) => WorktreeDetail::Commit(c),
        None => WorktreeDetail::NoCommit,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_revision_detail(
    frame: &mut ratatui::Frame,
    area: Rect,
    rev: Option<&Revision>,
    existing: &HashMap<String, WorktreeRow>,
    comments: &HashMap<u64, RevisionCommentFetch>,
    spinner_tick: usize,
    focused: bool,
    scroll: u16,
) {
    let block = focused_detail_block(focused);
    let Some(rev) = rev else {
        frame.render_widget(block, area);
        return;
    };
    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("ID       ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                rev.monogram(),
                Style::default()
                    .fg(FOXY_MAGENTA)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Status   ", Style::default().fg(Color::DarkGray)),
            Span::styled(rev.status_label.clone(), revision_status_style(&rev.status)),
        ]),
    ];
    if let Some(row) = existing.get(&rev.feature_name()) {
        lines.push(Line::from(vec![
            Span::styled("Local    ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                row.path.display().to_string(),
                Style::default().fg(Color::Green),
            ),
        ]));
    }
    if !rev.uri.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("URL      ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                rev.uri.clone(),
                Style::default()
                    .fg(Color::Blue)
                    .add_modifier(Modifier::UNDERLINED),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        rev.title.clone(),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    if rev.summary.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "(no summary)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        for md_line in markdown::render(&rev.summary).into_iter().take(200) {
            lines.push(md_line);
        }
    }
    lines.push(Line::from(""));
    let separator_width = inner_width_for(area);
    match comments.get(&rev.id) {
        Some(RevisionCommentFetch::Done(items)) => {
            let views: Vec<CommentView> = items
                .iter()
                .map(|c| CommentView {
                    author: c.author.clone(),
                    timestamp: format_unix_short(c.date_created),
                    text: c.text.clone(),
                    is_private: false,
                })
                .collect();
            comments::push_thread(&mut lines, &views, separator_width);
        }
        Some(RevisionCommentFetch::Pending(_)) | None => {
            lines.push(loading_line("Loading comments", spinner_tick));
        }
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .block(block),
        area,
    );
}

pub(crate) fn detail_block() -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .padding(Padding::new(1, 1, 1, 1))
        .title(Span::styled(
            " Detail ",
            Style::default().fg(Color::DarkGray),
        ))
}

fn revision_status_style(status: &str) -> Style {
    match status {
        "needs-review" => Style::default().fg(Color::Yellow),
        "needs-revision" => Style::default().fg(Color::Red),
        "changes-planned" => Style::default().fg(Color::DarkGray),
        "accepted" => Style::default().fg(Color::Green),
        _ => Style::default().fg(Color::White),
    }
}

fn push_uncommitted_lines(
    lines: &mut Vec<Line<'static>>,
    fetch: Option<&UncommittedFetch>,
    spinner_tick: usize,
    content_width: usize,
) {
    lines.push(Line::from(""));
    let header = |count: Option<usize>| {
        let label = match count {
            Some(n) => format!("Uncommitted ({})", n),
            None => "Uncommitted".to_string(),
        };
        Line::from(Span::styled(
            label,
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ))
    };
    match fetch {
        None | Some(UncommittedFetch::Pending(_)) => {
            lines.push(header(None));
            lines.push(loading_line("Scanning worktree", spinner_tick));
        }
        Some(UncommittedFetch::Done(entries)) => {
            lines.push(header(Some(entries.len())));
            if entries.is_empty() {
                lines.push(Line::from(Span::styled(
                    "(none)",
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )));
            } else {
                for entry in entries {
                    lines.push(render_uncommitted_row(entry, content_width));
                }
            }
        }
    }
}

fn render_uncommitted_row(entry: &UncommittedEntry, content_width: usize) -> Line<'static> {
    let (icon, color) = uncommitted_icon(entry.xy);
    let icon_span = Span::styled(format!("{}  ", icon), Style::default().fg(color));
    let path_budget = content_width.saturating_sub(icon_span.width());
    let path = truncate_path_start(&entry.path, path_budget);
    Line::from(vec![icon_span, Span::styled(path, Style::default().fg(color))])
}

/// Drop characters from the *start* of `path` until it fits within
/// `max_width` cells, prefixing the visible suffix with `…` to signal the
/// elision. Falls back to an empty string when `max_width` is 0. Counts in
/// chars, which matches the ASCII paths that dominate source trees; CJK
/// filenames may be off by a column.
fn truncate_path_start(path: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_width {
        return path.to_string();
    }
    let keep = max_width.saturating_sub(1);
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{}", tail)
}

/// Map a porcelain `XY` status to a Codicon glyph and color — the same
/// icon family VS Code uses in its source-control gutter. Index status (X)
/// wins over worktree status (Y) when both are set, since the staged
/// intent is the more meaningful state to surface. Falls back to standard
/// Unicode glyphs when Nerd Fonts aren't detected; see [`crate::icons`].
fn uncommitted_icon(xy: [u8; 2]) -> (&'static str, Color) {
    let set = icons::active();
    match xy {
        [b'?', b'?'] => (icons::uncommitted::untracked(set), FOXY_MAGENTA),
        [b'!', b'!'] => (icons::uncommitted::ignored(set), Color::DarkGray),
        [b'U', _] | [_, b'U'] | [b'D', b'D'] | [b'A', b'A'] => {
            (icons::uncommitted::unmerged(set), Color::Red)
        }
        [b'A', _] | [_, b'A'] => (icons::uncommitted::added(set), Color::Green),
        [b'D', _] | [_, b'D'] => (icons::uncommitted::deleted(set), Color::Red),
        [b'R', _] | [_, b'R'] => (icons::uncommitted::renamed(set), FOXY_ORANGE),
        [b'C', _] | [_, b'C'] => (icons::uncommitted::copied(set), FOXY_ORANGE),
        [b'T', _] | [_, b'T'] => (icons::uncommitted::type_changed(set), Color::Yellow),
        [b'M', _] | [_, b'M'] => (icons::uncommitted::modified(set), Color::Yellow),
        _ => (icons::uncommitted::fallback(set), Color::Gray),
    }
}

fn push_commit_lines(lines: &mut Vec<Line<'static>>, commit: &HeadCommit) {
    lines.push(Line::from(vec![
        Span::styled("HEAD     ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            commit.short_sha.clone(),
            Style::default().fg(FOXY_MAGENTA),
        ),
        Span::raw("  "),
        Span::styled(
            commit.when_relative.clone(),
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Author   ", Style::default().fg(Color::DarkGray)),
        Span::raw(commit.author_name.clone()),
        Span::styled(
            format!(" <{}>", commit.author_email),
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        commit.summary.clone(),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    if !commit.body.is_empty() {
        lines.push(Line::from(""));
        for body_line in commit.body.lines() {
            lines.push(Line::from(markdown::linkify(
                body_line,
                Style::default().fg(Color::Gray),
            )));
        }
    }
}

// ─── Misc helpers ────────────────────────────────────────────────────────────

pub(crate) struct TerminalGuard;

impl TerminalGuard {
    pub(crate) fn enter() -> Result<Self> {
        enable_raw_mode()?;
        execute!(std::io::stderr(), EnterAlternateScreen)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(std::io::stderr(), LeaveAlternateScreen);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn make_row(exists: bool, is_root: bool, head_email: Option<&str>) -> WorktreeRow {
        WorktreeRow {
            feature_name: "bug-42".to_string(),
            path: PathBuf::from("/tmp/bug-42"),
            branch: Some("bug-42".to_string()),
            commit: head_email.map(|email| HeadCommit {
                short_sha: "abc1234".to_string(),
                summary: "wip".to_string(),
                body: String::new(),
                author_name: "Test".to_string(),
                author_email: email.to_string(),
                when_relative: "just now".to_string(),
            }),
            exists,
            bug_id: Some(42),
            patch_monogram: None,
            is_root,
            is_current: false,
            is_prunable: false,
        }
    }

    #[test]
    fn root_row_has_actions_but_no_delete() {
        let row = make_row(true, true, Some("me@example.com"));
        let actions = actions_for_worktree(&row, Some("me@example.com"));
        assert!(!actions.is_empty());
        assert!(!actions.contains(&DetailAction::Delete));
    }

    #[test]
    fn missing_worktree_has_no_actions() {
        let row = make_row(false, false, Some("me@example.com"));
        assert!(actions_for_worktree(&row, Some("me@example.com")).is_empty());
    }

    #[test]
    fn matching_author_gets_submit() {
        let row = make_row(true, false, Some("me@example.com"));
        let actions = actions_for_worktree(&row, Some("me@example.com"));
        assert_eq!(
            actions,
            vec![
                DetailAction::Cd,
                DetailAction::Build,
                DetailAction::Test,
                DetailAction::Run,
                DetailAction::Submit,
                DetailAction::Open,
                DetailAction::Claude,
                DetailAction::Delete,
            ]
        );
    }

    #[test]
    fn matching_author_is_case_insensitive() {
        let row = make_row(true, false, Some("Me@Example.com"));
        let actions = actions_for_worktree(&row, Some("me@example.com"));
        assert!(actions.contains(&DetailAction::Submit));
    }

    #[test]
    fn mismatched_author_no_submit() {
        let row = make_row(true, false, Some("other@example.com"));
        let actions = actions_for_worktree(&row, Some("me@example.com"));
        assert_eq!(
            actions,
            vec![
                DetailAction::Cd,
                DetailAction::Build,
                DetailAction::Test,
                DetailAction::Run,
                DetailAction::Open,
                DetailAction::Claude,
                DetailAction::Delete,
            ]
        );
    }

    #[test]
    fn delete_action_maps_to_remove() {
        let row = make_row(true, false, Some("me@example.com"));
        match unified_action_for(&row, DetailAction::Delete) {
            UnifiedAction::RemoveWorktree(r) => {
                assert_eq!(r.feature_name, row.feature_name);
            }
            other => panic!("expected RemoveWorktree, got {:?}", other),
        }
    }

    #[test]
    fn no_commit_no_submit() {
        let row = make_row(true, false, None);
        let actions = actions_for_worktree(&row, Some("me@example.com"));
        assert!(!actions.contains(&DetailAction::Submit));
    }

    #[test]
    fn no_local_email_no_submit() {
        let row = make_row(true, false, Some("me@example.com"));
        let actions = actions_for_worktree(&row, None);
        assert!(!actions.contains(&DetailAction::Submit));
    }

    #[test]
    fn test_action_maps_to_auto() {
        let row = make_row(true, false, Some("me@example.com"));
        let action = unified_action_for(&row, DetailAction::Test);
        match action {
            UnifiedAction::RunMach {
                subcommand, args, ..
            } => {
                assert_eq!(subcommand, "test");
                assert_eq!(args, vec!["--auto".to_string()]);
            }
            other => panic!("expected RunMach test --auto, got {:?}", other),
        }
    }

    #[test]
    fn build_action_takes_no_args() {
        let row = make_row(true, false, Some("me@example.com"));
        match unified_action_for(&row, DetailAction::Build) {
            UnifiedAction::RunMach {
                subcommand, args, ..
            } => {
                assert_eq!(subcommand, "build");
                assert!(args.is_empty());
            }
            other => panic!("expected RunMach build, got {:?}", other),
        }
    }

    #[test]
    fn submit_action_carries_worktree() {
        let row = make_row(true, false, Some("me@example.com"));
        match unified_action_for(&row, DetailAction::Submit) {
            UnifiedAction::RunSubmit { worktree } => {
                assert_eq!(worktree, PathBuf::from("/tmp/bug-42"));
            }
            other => panic!("expected RunSubmit, got {:?}", other),
        }
    }

}

