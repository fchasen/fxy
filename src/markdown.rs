//! Markdown rendering for TUI detail panes.
//!
//! Bugzilla comments are Markdown; Phabricator revision summaries are Remarkup
//! (a Markdown-like syntax that overlaps for bold/italic/code/lists/links).
//! Both render acceptably through `tui-markdown`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Scan `text` for `http://` and `https://` URLs and emit spans where URL
/// substrings carry a blue+underline style on top of `base_style`. Most modern
/// terminals (Terminal.app, iTerm2, kitty, WezTerm) detect underlined URLs
/// and let the user click or Cmd-click them.
///
/// Trailing punctuation (`.,;:)]}'`) is excluded from the URL so a sentence
/// like "see https://example.com/foo." doesn't capture the period.
#[must_use]
pub fn linkify(text: &str, base_style: Style) -> Vec<Span<'static>> {
    let link_style = base_style
        .fg(Color::Blue)
        .add_modifier(Modifier::UNDERLINED);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cursor = 0;

    while cursor < text.len() {
        let remainder = &text[cursor..];
        let next_url = ["https://", "http://"]
            .iter()
            .filter_map(|scheme| remainder.find(scheme).map(|i| (i, scheme.len())))
            .min_by_key(|&(i, _)| i);

        let Some((rel_start, _scheme_len)) = next_url else {
            spans.push(Span::styled(remainder.to_string(), base_style));
            break;
        };

        if rel_start > 0 {
            spans.push(Span::styled(remainder[..rel_start].to_string(), base_style));
        }

        let url_slice = &remainder[rel_start..];
        let raw_end = url_slice
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|'))
            .unwrap_or(url_slice.len());
        let trim_chars: &[char] = &['.', ',', ';', ':', ')', ']', '}', '\'', '!', '?'];
        let trimmed = url_slice[..raw_end].trim_end_matches(trim_chars);
        let trimmed_len = trimmed.len();

        spans.push(Span::styled(trimmed.to_string(), link_style));
        cursor += rel_start + trimmed_len;
    }

    spans
}

/// Render a Markdown source string into owned ratatui `Line`s.
///
/// `tui-markdown` returns lines that borrow from the input string, so each
/// span's `Cow` content is moved into an owned `String` to detach the result
/// from the source slice.
#[must_use]
pub fn render(source: &str) -> Vec<Line<'static>> {
    let parsed = tui_markdown::from_str(source);
    parsed
        .lines
        .into_iter()
        .map(|line| {
            let spans: Vec<Span<'static>> = line
                .spans
                .into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect();
            let mut out = Line::from(spans).style(line.style);
            if let Some(alignment) = line.alignment {
                out = out.alignment(alignment);
            }
            out
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn texts<'a>(spans: &'a [Span<'static>]) -> Vec<&'a str> {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn linkify_no_url() {
        let spans = linkify("plain text", Style::default());
        assert_eq!(texts(&spans), vec!["plain text"]);
    }

    #[test]
    fn linkify_extracts_phabricator_url() {
        let line = "Differential Revision: https://phabricator.services.mozilla.com/D299648";
        let spans = linkify(line, Style::default());
        assert_eq!(
            texts(&spans),
            vec![
                "Differential Revision: ",
                "https://phabricator.services.mozilla.com/D299648",
            ]
        );
        assert!(spans[1].style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn linkify_drops_trailing_punctuation() {
        let spans = linkify("see https://example.com/foo. now", Style::default());
        assert_eq!(
            texts(&spans),
            vec!["see ", "https://example.com/foo", ". now"]
        );
    }

    #[test]
    fn linkify_multiple_urls() {
        let spans = linkify(
            "a https://a.example b https://b.example c",
            Style::default(),
        );
        assert_eq!(
            texts(&spans),
            vec![
                "a ",
                "https://a.example",
                " b ",
                "https://b.example",
                " c",
            ]
        );
    }
}
