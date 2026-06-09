//! Icon selection with Nerd Font detection.
//!
//! Terminal apps can't query font glyph coverage, so we can't truly *detect*
//! Nerd Font availability. Instead we sniff a few env vars set by terminals
//! that commonly ship with Nerd Fonts (kitty, WezTerm, Ghostty, VS Code) and
//! let the user override with `FXY_NERD_FONT=0|1`.
//!
//! Resolved once per process via [`active`], so callers don't have to thread
//! an [`IconSet`] through the render path.

use std::sync::OnceLock;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IconSet {
    Nerd,
    Plain,
}

static ACTIVE: OnceLock<IconSet> = OnceLock::new();

/// Returns the icon set for this process, resolving once on first call.
#[must_use]
pub fn active() -> IconSet {
    *ACTIVE.get_or_init(IconSet::detect)
}

impl IconSet {
    /// Resolve the icon set from environment variables.
    ///
    /// Precedence:
    /// 1. `FXY_NERD_FONT=0|false` → `Plain`
    /// 2. `FXY_NERD_FONT=1|true` → `Nerd`
    /// 3. Heuristic: known Nerd-Font-shipping terminals → `Nerd`
    /// 4. Default → `Plain`
    #[must_use]
    pub fn detect() -> Self {
        Self::detect_from(&EnvSource)
    }

    fn detect_from(env: &dyn Env) -> Self {
        if let Some(raw) = env.var("FXY_NERD_FONT") {
            match raw.trim().to_ascii_lowercase().as_str() {
                "0" | "false" | "no" | "off" => return IconSet::Plain,
                "1" | "true" | "yes" | "on" => return IconSet::Nerd,
                _ => {}
            }
        }

        if env.var("KITTY_WINDOW_ID").is_some()
            || env.var("WEZTERM_PANE").is_some()
            || env.var("GHOSTTY_RESOURCES_DIR").is_some()
        {
            return IconSet::Nerd;
        }

        if let Some(tp) = env.var("TERM_PROGRAM") {
            let tp = tp.to_ascii_lowercase();
            if tp == "wezterm" || tp == "ghostty" || tp == "vscode" {
                return IconSet::Nerd;
            }
        }

        if let Some(term) = env.var("TERM") {
            let term = term.to_ascii_lowercase();
            if term.contains("kitty") || term.contains("wezterm") {
                return IconSet::Nerd;
            }
        }

        IconSet::Plain
    }
}

trait Env {
    fn var(&self, key: &str) -> Option<String>;
}

struct EnvSource;

impl Env for EnvSource {
    fn var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

/// Action icons for the worktree detail action strip.
pub mod action {
    use super::IconSet;

    #[must_use]
    pub fn cd(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f120}",
            IconSet::Plain => "❯",
        }
    }

    #[must_use]
    pub fn build(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f0ad}",
            IconSet::Plain => "⚙",
        }
    }

    #[must_use]
    pub fn test(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f0c3}",
            IconSet::Plain => "⚗",
        }
    }

    #[must_use]
    pub fn run(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f04b}",
            IconSet::Plain => "▶",
        }
    }

    #[must_use]
    pub fn submit(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f1d8}",
            IconSet::Plain => "↑",
        }
    }

    #[must_use]
    pub fn open(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f15c}",
            IconSet::Plain => "✎",
        }
    }

    #[must_use]
    pub fn claude(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f075}",
            IconSet::Plain => "✉",
        }
    }

    #[must_use]
    pub fn delete(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{f1f8}",
            IconSet::Plain => "✗",
        }
    }
}

/// Git-status icons mirroring VS Code's Codicons family.
pub mod uncommitted {
    use super::IconSet;

    #[must_use]
    pub fn untracked(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eb32}",
            IconSet::Plain => "?",
        }
    }

    #[must_use]
    pub fn ignored(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eadd}",
            IconSet::Plain => "!",
        }
    }

    #[must_use]
    pub fn unmerged(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eac0}",
            IconSet::Plain => "‼",
        }
    }

    #[must_use]
    pub fn added(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eadc}",
            IconSet::Plain => "+",
        }
    }

    #[must_use]
    pub fn deleted(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eadf}",
            IconSet::Plain => "−",
        }
    }

    #[must_use]
    pub fn renamed(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eae0}",
            IconSet::Plain => "→",
        }
    }

    #[must_use]
    pub fn copied(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{ebcc}",
            IconSet::Plain => "⇒",
        }
    }

    #[must_use]
    pub fn type_changed(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eb37}",
            IconSet::Plain => "~",
        }
    }

    #[must_use]
    pub fn modified(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{eade}",
            IconSet::Plain => "●",
        }
    }

    #[must_use]
    pub fn fallback(set: IconSet) -> &'static str {
        match set {
            IconSet::Nerd => "\u{ea71}",
            IconSet::Plain => "○",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapEnv(HashMap<String, String>);

    impl MapEnv {
        fn new() -> Self {
            Self(HashMap::new())
        }
        fn with(mut self, k: &str, v: &str) -> Self {
            self.0.insert(k.to_string(), v.to_string());
            self
        }
    }

    impl Env for MapEnv {
        fn var(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    #[test]
    fn empty_env_defaults_to_plain() {
        assert_eq!(IconSet::detect_from(&MapEnv::new()), IconSet::Plain);
    }

    #[test]
    fn explicit_override_off_wins_over_heuristic() {
        let env = MapEnv::new()
            .with("FXY_NERD_FONT", "0")
            .with("KITTY_WINDOW_ID", "abc");
        assert_eq!(IconSet::detect_from(&env), IconSet::Plain);
    }

    #[test]
    fn explicit_override_on_wins_without_terminal_signal() {
        let env = MapEnv::new().with("FXY_NERD_FONT", "1");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn unrecognized_override_falls_through_to_heuristic() {
        let env = MapEnv::new()
            .with("FXY_NERD_FONT", "maybe")
            .with("WEZTERM_PANE", "1");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn kitty_window_id_implies_nerd() {
        let env = MapEnv::new().with("KITTY_WINDOW_ID", "1");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn ghostty_resources_dir_implies_nerd() {
        let env = MapEnv::new().with("GHOSTTY_RESOURCES_DIR", "/tmp");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn term_program_wezterm_implies_nerd() {
        let env = MapEnv::new().with("TERM_PROGRAM", "WezTerm");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn term_program_vscode_implies_nerd() {
        let env = MapEnv::new().with("TERM_PROGRAM", "vscode");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }

    #[test]
    fn apple_terminal_stays_plain() {
        let env = MapEnv::new()
            .with("TERM_PROGRAM", "Apple_Terminal")
            .with("TERM", "xterm-256color");
        assert_eq!(IconSet::detect_from(&env), IconSet::Plain);
    }

    #[test]
    fn term_contains_kitty_implies_nerd() {
        let env = MapEnv::new().with("TERM", "xterm-kitty");
        assert_eq!(IconSet::detect_from(&env), IconSet::Nerd);
    }
}
