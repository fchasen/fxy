//! Simple progress / status output, formatted consistently across commands.
//!
//! All output goes to **stderr** so it doesn't pollute stdout — which we
//! reserve for machine-readable output (paths, `export` lines) consumed by
//! the shell wrapper.

use std::fmt::Display;
use std::io::{IsTerminal, Write};

const ESC: &str = "\x1b[";
const RESET: &str = "\x1b[0m";

fn use_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::stderr().is_terminal()
}

fn paint(color: &str, text: &str) -> String {
    if use_color() {
        format!("{ESC}{color}m{text}{RESET}")
    } else {
        text.to_string()
    }
}

/// A major progress step. Prints `◆ <message>` in cyan.
pub fn step(message: impl Display) {
    let prefix = paint("36;1", "◆");
    let _ = writeln!(std::io::stderr(), "{} {}", prefix, message);
}

/// A successful completion. Prints `  ✓ <message>` in green.
pub fn ok(message: impl Display) {
    let prefix = paint("32", "  ✓");
    let _ = writeln!(std::io::stderr(), "{} {}", prefix, message);
}

/// A warning. Prints `  ! <message>` in yellow.
pub fn warn(message: impl Display) {
    let prefix = paint("33", "  !");
    let _ = writeln!(std::io::stderr(), "{} {}", prefix, message);
}

/// An indented detail line. Prints `  · <message>` in dim gray.
pub fn detail(message: impl Display) {
    let prefix = paint("2", "  ·");
    let line = paint("2", &format!("{}", message));
    let _ = writeln!(std::io::stderr(), "{} {}", prefix, line);
}

/// A blank line to separate sections.
pub fn blank() {
    let _ = writeln!(std::io::stderr());
}

/// Single-quote a value for safe eval in POSIX shells. Embedded single quotes
/// are escaped as `'\''`.
#[must_use]
pub fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}
