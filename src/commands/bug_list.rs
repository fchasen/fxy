//! Tabbed Bugzilla browser launched by `fxy bug list`.
//!
//! Mirrors the layout of [`crate::commands::browser`] (tab bar / search /
//! list+detail / footer) but its tabs are Bugzilla queries: **Assigned** (open
//! bugs assigned to me) and **Needinfo** (bugs flagged `needinfo?` against
//! me). Enter on a bug cds into the local `bug-<id>` worktree if one exists,
//! otherwise asks `main` to create it.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::bugzilla::{Bug, BugzillaClient, Comment};
use crate::commands::browser::{
    FOXY_BADGE_WIDTH, FOXY_MAGENTA, FOXY_ORANGE, FOXY_ORANGE_MUTED, LocalState, TICK_RATE,
    TerminalGuard, WorktreeRow, collect_worktree_rows, detail_block, draw_list_pane_with_search,
    empty_list_line, foxy_badge_spans, loading_line, styled_key,
};
use crate::markdown;
use crate::storage_ctx::StorageCtx;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Assigned,
    Needinfo,
}

impl TabKind {
    fn next(self) -> Self {
        match self {
            TabKind::Assigned => TabKind::Needinfo,
            TabKind::Needinfo => TabKind::Assigned,
        }
    }
    fn label(self) -> &'static str {
        match self {
            TabKind::Assigned => "Assigned",
            TabKind::Needinfo => "Needinfo",
        }
    }
    fn empty_text(self) -> &'static str {
        match self {
            TabKind::Assigned => "No open bugs assigned to you",
            TabKind::Needinfo => "No needinfo flags pointed at you",
        }
    }
    fn loading_text(self) -> &'static str {
        match self {
            TabKind::Assigned => "Loading assigned bugs",
            TabKind::Needinfo => "Loading needinfo bugs",
        }
    }
}

#[derive(Debug)]
pub enum BugListAction {
    /// Print `cd <path>` and exit.
    CdTo(std::path::PathBuf),
    /// Create-or-open a worktree for a Bugzilla bug id.
    OpenBug(String),
    Quit,
}

// ─── Async primitives ────────────────────────────────────────────────────────

enum RemoteList {
    NotStarted,
    Loading(Receiver<Result<RemoteListPayload>>),
    Loaded(RemoteListPayload),
    Failed(String),
}

struct RemoteListPayload {
    items: Vec<Bug>,
}

pub(crate) enum CommentFetch {
    Pending(Receiver<Vec<Comment>>),
    Done(Vec<Comment>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneFocus {
    List,
    Detail,
}

struct Tab {
    list: RemoteList,
    cursor: usize,
    filter: String,
    comments: HashMap<u64, CommentFetch>,
    /// Top-of-window offset for the list pane, in items. Recomputed each
    /// frame inside `draw_bugs_pane` to keep the cursor on-screen — stored
    /// in a `Cell` so the immutable renderer can update it.
    list_scroll: std::cell::Cell<u16>,
    /// Top-of-window offset for the detail pane, in pre-wrap rows. Reset to
    /// 0 whenever the cursor jumps to a different bug.
    detail_scroll: u16,
    focus: PaneFocus,
}

impl Tab {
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

/// Cursor jump for list-focused PageUp/PageDown.
const LIST_PAGE_JUMP: i32 = 10;
/// Row jump for detail-focused PageUp/PageDown. Approximate — chosen so a
/// page-down on a typical 30-row terminal skips ~one screenful.
const DETAIL_PAGE_JUMP: u16 = 18;

// ─── Entry point ─────────────────────────────────────────────────────────────

/// Open the tabbed bug browser. Returns the action chosen by the user.
///
/// # Errors
/// Returns an error if storage access or the terminal setup fails.
pub fn browse(ctx: &StorageCtx, bugzilla: Option<&BugzillaClient>) -> Result<BugListAction> {
    let worktree_rows = collect_worktree_rows(ctx)?;
    let existing: HashMap<String, WorktreeRow> = worktree_rows
        .into_iter()
        .filter(|r| !r.is_root)
        .map(|r| (r.feature_name.clone(), r))
        .collect();

    let repo_name = ctx.repo_name.clone();
    let bugzilla_owned: Option<BugzillaClient> = bugzilla.cloned();
    let bugzilla_base_url = bugzilla_owned.as_ref().map(|c| c.base_url().to_string());

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(std::io::stderr());
    let mut terminal = Terminal::new(backend)?;

    let mut active = TabKind::Assigned;
    let mut assigned = Tab::new();
    let mut needinfo = Tab::new();
    let mut spinner_tick: usize = 0;
    let mut last_tick = Instant::now();

    loop {
        drain_remote_list(&mut assigned.list);
        drain_remote_list(&mut needinfo.list);
        drain_comments(&mut assigned.comments);
        drain_comments(&mut needinfo.comments);

        kickoff_active(active, &mut assigned, &mut needinfo, bugzilla_owned.as_ref());

        terminal.draw(|frame| {
            draw_frame(
                frame,
                active,
                &repo_name,
                &assigned,
                &needinfo,
                &existing,
                bugzilla_base_url.as_deref(),
                spinner_tick,
            );
        })?;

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
                    &mut active,
                    &mut assigned,
                    &mut needinfo,
                    &existing,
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

fn handle_key(
    code: KeyCode,
    mods: KeyModifiers,
    active: &mut TabKind,
    assigned: &mut Tab,
    needinfo: &mut Tab,
    existing: &HashMap<String, WorktreeRow>,
) -> Option<BugListAction> {
    if mods.contains(KeyModifiers::CONTROL) {
        if matches!(code, KeyCode::Char('c')) {
            return Some(BugListAction::Quit);
        }
        return None;
    }

    // Global keys regardless of focus.
    match code {
        KeyCode::Esc => return Some(BugListAction::Quit),
        KeyCode::Tab | KeyCode::BackTab => {
            *active = active.next();
            return None;
        }
        KeyCode::Enter => return primary_action(*active, assigned, needinfo, existing),
        _ => {}
    }

    let tab = tab_mut(*active, assigned, needinfo);
    match tab.focus {
        PaneFocus::List => handle_list_key(code, tab),
        PaneFocus::Detail => handle_detail_key(code, tab),
    }
}

/// List-pane key bindings. Up/Down move the cursor (the renderer keeps the
/// row on-screen). Right hands focus to the detail pane. Any other char is
/// appended to the filter.
fn handle_list_key(code: KeyCode, tab: &mut Tab) -> Option<BugListAction> {
    match code {
        KeyCode::Right => {
            tab.focus = PaneFocus::Detail;
            None
        }
        KeyCode::Up => {
            shift_cursor(tab, -1);
            None
        }
        KeyCode::Down => {
            shift_cursor(tab, 1);
            None
        }
        KeyCode::PageUp => {
            shift_cursor(tab, -LIST_PAGE_JUMP);
            None
        }
        KeyCode::PageDown => {
            shift_cursor(tab, LIST_PAGE_JUMP);
            None
        }
        KeyCode::Home => {
            if let Some(&first) = visible_indices(tab).first() {
                tab.cursor = first;
                tab.detail_scroll = 0;
            }
            None
        }
        KeyCode::End => {
            if let Some(&last) = visible_indices(tab).last() {
                tab.cursor = last;
                tab.detail_scroll = 0;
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

/// Detail-pane key bindings. Left returns focus to the list. Up/Down scroll
/// by one row, PageUp/PageDown by ~one page. Other keys are ignored.
fn handle_detail_key(code: KeyCode, tab: &mut Tab) -> Option<BugListAction> {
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

fn tab_mut<'a>(kind: TabKind, assigned: &'a mut Tab, needinfo: &'a mut Tab) -> &'a mut Tab {
    match kind {
        TabKind::Assigned => assigned,
        TabKind::Needinfo => needinfo,
    }
}

fn tab_ref<'a>(kind: TabKind, assigned: &'a Tab, needinfo: &'a Tab) -> &'a Tab {
    match kind {
        TabKind::Assigned => assigned,
        TabKind::Needinfo => needinfo,
    }
}

fn shift_cursor(tab: &mut Tab, delta: i32) {
    let visible = visible_indices(tab);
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

fn primary_action(
    active: TabKind,
    assigned: &Tab,
    needinfo: &Tab,
    existing: &HashMap<String, WorktreeRow>,
) -> Option<BugListAction> {
    let bug = highlighted_bug(tab_ref(active, assigned, needinfo))?;
    let feature_name = format!("bug-{}", bug.id);
    match existing.get(&feature_name).filter(|r| r.exists) {
        Some(row) => Some(BugListAction::CdTo(row.path.clone())),
        None => Some(BugListAction::OpenBug(bug.id.to_string())),
    }
}

fn highlighted_bug(tab: &Tab) -> Option<&Bug> {
    let RemoteList::Loaded(payload) = &tab.list else {
        return None;
    };
    let visible = visible_indices(tab);
    let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
    visible.get(pos).map(|i| &payload.items[*i])
}

fn visible_indices(tab: &Tab) -> Vec<usize> {
    let RemoteList::Loaded(payload) = &tab.list else {
        return Vec::new();
    };
    let needle = tab.filter.to_lowercase();
    (0..payload.items.len())
        .filter(|i| bug_matches_filter(&payload.items[*i], &needle))
        .collect()
}

pub(crate) fn bug_matches_filter(bug: &Bug, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    bug.summary.to_lowercase().contains(needle)
        || bug.id.to_string().contains(needle)
        || bug.product.to_lowercase().contains(needle)
        || bug.component.to_lowercase().contains(needle)
        || bug.status.to_lowercase().contains(needle)
}

// ─── Background fetch lifecycle ──────────────────────────────────────────────

fn kickoff_active(
    active: TabKind,
    assigned: &mut Tab,
    needinfo: &mut Tab,
    bugzilla: Option<&BugzillaClient>,
) {
    let tab = tab_mut(active, assigned, needinfo);
    if matches!(tab.list, RemoteList::NotStarted) {
        tab.list = match bugzilla {
            Some(client) => {
                let client = client.clone();
                let (tx, rx) = channel();
                thread::spawn(move || {
                    let _ = tx.send(fetch_bug_list(&client, active));
                });
                RemoteList::Loading(rx)
            }
            None => RemoteList::Failed("Bugzilla not configured. Set BUGZILLA_API_KEY.".into()),
        };
    }
    if let (Some(bug), Some(client)) = (highlighted_bug(tab).cloned(), bugzilla) {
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

fn fetch_bug_list(client: &BugzillaClient, kind: TabKind) -> Result<RemoteListPayload> {
    let me = client.whoami()?;
    if me.name.is_empty() {
        anyhow::bail!("Bugzilla /whoami returned no email; check your API key.");
    }
    let items = match kind {
        TabKind::Assigned => client.open_bugs_assigned_to(&me.name)?,
        TabKind::Needinfo => client.needinfo_bugs(&me.name)?,
    };
    Ok(RemoteListPayload { items })
}

fn drain_remote_list(state: &mut RemoteList) {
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

pub(crate) fn drain_comments(states: &mut HashMap<u64, CommentFetch>) {
    let mut updates: Vec<(u64, Vec<Comment>)> = Vec::new();
    for (id, state) in states.iter() {
        if let CommentFetch::Pending(rx) = state {
            if let Ok(v) = rx.try_recv() {
                updates.push((*id, v));
            }
        }
    }
    for (id, v) in updates {
        states.insert(id, CommentFetch::Done(v));
    }
}

// ─── Rendering ───────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn draw_frame(
    frame: &mut ratatui::Frame,
    active: TabKind,
    repo_name: &str,
    assigned: &Tab,
    needinfo: &Tab,
    existing: &HashMap<String, WorktreeRow>,
    bugzilla_base_url: Option<&str>,
    spinner_tick: usize,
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

    draw_tab_bar(frame, outer[0], active, repo_name);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(outer[1]);

    let tab = tab_ref(active, assigned, needinfo);
    draw_bugs_pane(
        frame,
        body[0],
        active,
        tab,
        existing,
        spinner_tick,
        tab.focus == PaneFocus::List,
    );
    draw_bug_detail(
        frame,
        body[1],
        highlighted_bug(tab),
        &tab.comments,
        existing,
        bugzilla_base_url,
        spinner_tick,
        tab.focus == PaneFocus::Detail,
        tab.detail_scroll,
    );

    draw_footer(frame, outer[2]);
}

fn draw_tab_bar(frame: &mut ratatui::Frame, area: Rect, active: TabKind, repo_name: &str) {
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    for kind in [TabKind::Assigned, TabKind::Needinfo] {
        let is_active = kind == active;
        let style = if is_active {
            Style::default()
                .fg(Color::Black)
                .bg(FOXY_ORANGE_MUTED)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {} ", kind.label()), style));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(
        format!("· {}", repo_name),
        Style::default().fg(Color::DarkGray),
    ));
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(FOXY_BADGE_WIDTH)])
        .split(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), chunks[0]);
    frame.render_widget(Paragraph::new(Line::from(foxy_badge_spans())), chunks[1]);
}

fn draw_footer(frame: &mut ratatui::Frame, area: Rect) {
    let dim = |s: &str| Span::styled(s.to_string(), Style::default().fg(Color::DarkGray));
    let spans = vec![
        styled_key("Enter"),
        dim(" open  "),
        styled_key("Tab"),
        dim(" next tab  "),
        styled_key("Esc"),
        dim(" quit"),
    ];
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_bugs_pane(
    frame: &mut ratatui::Frame,
    area: Rect,
    active: TabKind,
    tab: &Tab,
    existing: &HashMap<String, WorktreeRow>,
    spinner_tick: usize,
    focused: bool,
) {
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor_pos: Option<u16> = None;
    let mut item_count: u16 = 0;
    match &tab.list {
        RemoteList::NotStarted | RemoteList::Loading(_) => {
            lines.push(loading_line(active.loading_text(), spinner_tick));
        }
        RemoteList::Failed(msg) => {
            lines.push(Line::from(Span::styled(
                msg.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        RemoteList::Loaded(payload) => {
            let visible = visible_indices(tab);
            let pos = visible.iter().position(|i| *i == tab.cursor).unwrap_or(0);
            if visible.is_empty() {
                lines.push(empty_list_line(payload.items.is_empty(), active.empty_text()));
            } else {
                cursor_pos = Some(u16::try_from(pos).unwrap_or(u16::MAX));
                item_count = u16::try_from(visible.len()).unwrap_or(u16::MAX);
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
        cursor_pos,
        item_count,
        focused,
    );
}


pub(crate) fn render_bug_row(bug: &Bug, local: Option<LocalState>, selected: bool) -> Line<'static> {
    let marker = if selected { "› " } else { "  " };
    let mut spans = vec![Span::raw(marker)];
    let (dot_glyph, dot_color) = match local {
        Some(state) => ("●", state.color()),
        None => ("○", Color::DarkGray),
    };
    spans.push(Span::styled(dot_glyph, Style::default().fg(dot_color)));
    spans.push(Span::raw(" "));
    let mut id_style = Style::default()
        .fg(FOXY_MAGENTA)
        .add_modifier(Modifier::BOLD);
    if selected {
        id_style = id_style.add_modifier(Modifier::UNDERLINED);
    }
    spans.push(Span::styled(format!("#{}", bug.id), id_style));
    spans.push(Span::styled(" ", Style::default().fg(Color::DarkGray)));
    spans.push(Span::styled(
        bug.summary.clone(),
        Style::default().fg(Color::White),
    ));
    Line::from(spans)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_bug_detail(
    frame: &mut ratatui::Frame,
    area: Rect,
    bug: Option<&Bug>,
    comments: &HashMap<u64, CommentFetch>,
    existing: &HashMap<String, WorktreeRow>,
    bugzilla_base_url: Option<&str>,
    spinner_tick: usize,
    focused: bool,
    scroll: u16,
) {
    let block = focused_detail_block(focused);
    let Some(bug) = bug else {
        frame.render_widget(block, area);
        return;
    };
    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("ID       ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("#{}", bug.id),
                Style::default()
                    .fg(FOXY_MAGENTA)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Status   ", Style::default().fg(Color::DarkGray)),
            Span::styled(bug.status.clone(), bug_status_style(&bug.status)),
        ]),
    ];
    if !bug.product.is_empty() || !bug.component.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("Product  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                bug.product.clone(),
                Style::default().fg(Color::DarkGray),
            ),
            Span::styled(
                format!(" · {}", bug.component),
                Style::default().fg(Color::White),
            ),
        ]));
    }
    if !bug.priority.is_empty() || !bug.severity.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("Triage   ", Style::default().fg(Color::DarkGray)),
            Span::styled(bug.priority.clone(), Style::default().fg(Color::Yellow)),
            Span::raw(" · "),
            Span::styled(bug.severity.clone(), Style::default().fg(Color::Yellow)),
        ]));
    }
    let feature_name = format!("bug-{}", bug.id);
    if let Some(row) = existing.get(&feature_name) {
        lines.push(Line::from(vec![
            Span::styled("Local    ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                row.path.display().to_string(),
                Style::default().fg(Color::Green),
            ),
        ]));
    }
    if let Some(base) = bugzilla_base_url {
        let url = format!("{}/show_bug.cgi?id={}", base.trim_end_matches('/'), bug.id);
        lines.push(Line::from(vec![
            Span::styled("URL      ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                url,
                Style::default()
                    .fg(Color::Blue)
                    .add_modifier(Modifier::UNDERLINED),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        bug.summary.clone(),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));

    let separator_width = inner_width_for(area);
    match comments.get(&bug.id) {
        Some(CommentFetch::Done(items)) => push_comment_thread(&mut lines, items, separator_width),
        Some(CommentFetch::Pending(_)) | None => {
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

/// `framed_pane`/`detail_block` eat 4 columns total (border + padding on
/// each side). Returns the inner width, or 0 if the area is too narrow.
pub(crate) fn inner_width_for(area: Rect) -> u16 {
    area.width.saturating_sub(4)
}

/// `detail_block` with the border tinted cyan when the detail pane has
/// keyboard focus, so the user can tell where Left/Right will land.
pub(crate) fn focused_detail_block(focused: bool) -> ratatui::widgets::Block<'static> {
    let mut block = detail_block();
    if focused {
        block = block.border_style(Style::default().fg(FOXY_ORANGE));
    }
    block
}

/// Upper bound on rendered lines in the thread. Stops runaway allocation on
/// bugs with very long histories — the user can still scroll within the cap.
const MAX_THREAD_LINES: usize = 2000;

pub(crate) fn push_comment_thread(lines: &mut Vec<Line<'static>>, comments: &[Comment], width: u16) {
    // Comment 0 is the bug description, already shown as `bug.summary` above
    // — skip it so we don't render the same text twice.
    let visible: Vec<&Comment> = comments.iter().filter(|c| c.count != 0).collect();

    if visible.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no comments)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )));
        return;
    }

    let start_len = lines.len();
    for (i, comment) in visible.iter().enumerate() {
        if lines.len().saturating_sub(start_len) >= MAX_THREAD_LINES {
            let remaining = visible.len() - i;
            lines.push(Line::from(""));
            lines.push(comment_separator(width));
            lines.push(Line::from(Span::styled(
                format!("… {} more comment{} omitted", remaining, plural(remaining)),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
            break;
        }
        if i > 0 {
            lines.push(Line::from(""));
            lines.push(comment_separator(width));
            lines.push(Line::from(""));
        }
        push_comment_header(lines, comment);
        push_comment_body(lines, comment);
    }
}

/// Solid horizontal rule, centered, nearly full pane width with a one-column
/// left/right margin. Falls back to a few chars when the pane is very narrow.
fn comment_separator(width: u16) -> Line<'static> {
    let rule_width = width.saturating_sub(2).max(8) as usize;
    let pad = if width as usize > rule_width { (width as usize - rule_width) / 2 } else { 0 };
    let rule = "━".repeat(rule_width);
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(rule, Style::default().fg(Color::DarkGray)),
    ])
}

fn push_comment_header(lines: &mut Vec<Line<'static>>, c: &Comment) {
    let dim = Style::default().fg(Color::DarkGray);
    let mut spans: Vec<Span<'static>> = Vec::new();

    let label = if c.count == 0 {
        Span::styled(
            "Description",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            format!("#{}", c.count),
            Style::default()
                .fg(FOXY_MAGENTA)
                .add_modifier(Modifier::BOLD),
        )
    };
    spans.push(label);
    spans.push(Span::styled("  ", dim));
    spans.push(Span::styled(
        nick_from_login(&c.creator),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    ));
    if !c.creation_time.is_empty() {
        spans.push(Span::styled(" · ", dim));
        spans.push(Span::styled(format_iso_short(&c.creation_time), dim));
    }
    if c.is_private {
        spans.push(Span::styled("  ", dim));
        spans.push(Span::styled(
            "private",
            Style::default()
                .fg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ));
    }
    lines.push(Line::from(spans));
    lines.push(Line::from(""));
}

fn push_comment_body(lines: &mut Vec<Line<'static>>, c: &Comment) {
    if c.text.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "(empty)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )));
        return;
    }
    for md_line in markdown::render(&c.text) {
        lines.push(md_line);
    }
}

/// `glob@mozilla.com` → `glob`. Plain logins are passed through.
fn nick_from_login(login: &str) -> String {
    login.split('@').next().unwrap_or(login).to_string()
}

/// `2026-01-15T12:34:56Z` → `2026-01-15 12:34`. Returns the input unchanged
/// if the prefix doesn't look like ISO-8601.
fn format_iso_short(s: &str) -> String {
    if s.len() >= 16 && s.as_bytes().get(10) == Some(&b'T') {
        format!("{} {}", &s[..10], &s[11..16])
    } else {
        s.to_string()
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

pub(crate) fn bug_status_style(status: &str) -> Style {
    match status {
        "NEW" => Style::default().fg(Color::Yellow),
        "ASSIGNED" => Style::default().fg(Color::Gray),
        "REOPENED" => Style::default().fg(Color::Red),
        "UNCONFIRMED" => Style::default().fg(Color::DarkGray),
        _ => Style::default().fg(Color::White),
    }
}
