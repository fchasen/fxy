//! Shared comment-thread renderer for the TUI detail panes.
//!
//! Bug- and revision-comment sources project their native shapes into a
//! [`CommentView`], then both call [`push_thread`] so the rendering — bold
//! author + dim timestamp, body in markdown, horizontal-rule separators —
//! stays identical across browsers.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::markdown;

/// One ready-to-render comment. The native source structs (Bugzilla
/// `Comment`, Phabricator `RevisionComment`) lower into this before the
/// renderer touches them, so author/timestamp formatting concerns stay at
/// the call site and the renderer is data-source-agnostic.
pub(crate) struct CommentView {
    /// Display name (nick, username, or anything the caller wants shown).
    pub author: String,
    /// Pre-formatted timestamp, e.g. `2026-01-15 12:34`. Empty to suppress.
    pub timestamp: String,
    /// Raw markdown body.
    pub text: String,
    pub is_private: bool,
}

/// Upper bound on rendered lines in the thread. Stops runaway allocation on
/// items with very long histories — the caller's scroll still works within
/// the cap.
const MAX_THREAD_LINES: usize = 2000;

/// Append a chronological comment thread to `lines`. Empty input yields a
/// dim "(no comments)" placeholder. `width` is the pane's inner content
/// width and governs the horizontal-rule separator length.
pub(crate) fn push_thread(
    lines: &mut Vec<Line<'static>>,
    comments: &[CommentView],
    width: u16,
) {
    if comments.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no comments)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )));
        return;
    }

    let start_len = lines.len();
    for (i, c) in comments.iter().enumerate() {
        if lines.len().saturating_sub(start_len) >= MAX_THREAD_LINES {
            let remaining = comments.len() - i;
            lines.push(separator(width));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "… {} more comment{} omitted",
                    remaining,
                    if remaining == 1 { "" } else { "s" }
                ),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
            break;
        }
        // Divider before every comment — including the first — so the
        // thread is clearly separated from the summary section above and
        // adjacent comments are visually distinct without relying on a
        // numeric index in the header.
        lines.push(separator(width));
        lines.push(Line::from(""));
        push_header(lines, c);
        push_body(lines, c);
        // Trailing blank line so the body has breathing room before the
        // next divider (or the end of the thread).
        lines.push(Line::from(""));
    }
}

/// Solid horizontal rule, centered, nearly full pane width with a one-column
/// left/right margin. Falls back to a few chars when the pane is very narrow.
fn separator(width: u16) -> Line<'static> {
    let rule_width = width.saturating_sub(2).max(8) as usize;
    let pad = if (width as usize) > rule_width {
        ((width as usize) - rule_width) / 2
    } else {
        0
    };
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled("━".repeat(rule_width), Style::default().fg(Color::DarkGray)),
    ])
}

fn push_header(lines: &mut Vec<Line<'static>>, c: &CommentView) {
    let dim = Style::default().fg(Color::DarkGray);
    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(
        c.author.clone(),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    ));
    if !c.timestamp.is_empty() {
        spans.push(Span::styled(" · ", dim));
        spans.push(Span::styled(c.timestamp.clone(), dim));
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

fn push_body(lines: &mut Vec<Line<'static>>, c: &CommentView) {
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
#[must_use]
pub(crate) fn nick_from_login(login: &str) -> String {
    login.split('@').next().unwrap_or(login).to_string()
}

/// `2026-01-15T12:34:56Z` → `2026-01-15 12:34`. Returns the input unchanged
/// if the prefix doesn't look like ISO-8601.
#[must_use]
pub(crate) fn format_iso_short(s: &str) -> String {
    let Some((date, time)) = s.split_once('T') else {
        return s.to_string();
    };
    let hhmm: String = time.chars().take(5).collect();
    if date.len() == 10 && hhmm.len() == 5 {
        format!("{date} {hhmm}")
    } else {
        s.to_string()
    }
}

/// Format Unix epoch seconds as `YYYY-MM-DD HH:MM` in UTC. Returns an empty
/// string for non-positive timestamps so callers can suppress missing dates.
#[must_use]
pub(crate) fn format_unix_short(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, hour, minute)
}

/// Days-since-epoch → `(year, month, day)` via Howard Hinnant's
/// `civil_from_days` algorithm. Branch-free, valid across the full proleptic
/// Gregorian calendar.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn iso_short_truncates_to_minute() {
        assert_eq!(format_iso_short("2026-01-15T12:34:56Z"), "2026-01-15 12:34");
    }

    #[test]
    fn iso_short_passes_through_non_iso() {
        assert_eq!(format_iso_short("abc"), "abc");
        assert_eq!(format_iso_short(""), "");
    }

    #[test]
    fn iso_short_multibyte_does_not_panic() {
        assert_eq!(format_iso_short("2026-01-15T12:3é"), "2026-01-15T12:3é");
    }

    #[test]
    fn unix_short_epoch() {
        assert_eq!(format_unix_short(0), "");
        assert_eq!(format_unix_short(-5), "");
        assert_eq!(format_unix_short(1), "1970-01-01 00:00");
    }

    #[test]
    fn unix_short_known_dates() {
        assert_eq!(format_unix_short(1_763_209_240), "2025-11-15 12:20");
        assert_eq!(format_unix_short(951_782_400), "2000-02-29 00:00");
        assert_eq!(format_unix_short(1_735_689_540), "2024-12-31 23:59");
    }

    #[test]
    fn nick_strips_at_host() {
        assert_eq!(nick_from_login("glob@mozilla.com"), "glob");
        assert_eq!(nick_from_login("plain"), "plain");
        assert_eq!(nick_from_login(""), "");
    }
}
