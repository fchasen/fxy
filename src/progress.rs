//! Single-line progress UI for the patch/bug flows.
//!
//! Uses `indicatif` for an animated spinner on stderr that updates in place.
//! `suspend(f)` hides the spinner while `f` runs so chatty children
//! (moz-phab, mach build) own the terminal cleanly, then resumes.
//!
//! `with_silenced_stdout` is unrelated to the spinner — it suppresses noisy
//! callees that `println!` to stdout (which the shell wrapper `eval`s).

use indicatif::{ProgressBar, ProgressStyle};
use std::cell::Cell;
use std::io::Write;
use std::time::Duration;

const SPINNER_TEMPLATE: &str = "{spinner:.cyan.bold} {wide_msg}";
const BAR_TEMPLATE: &str = "{spinner:.cyan.bold} {msg} [{bar:30.cyan/blue}]";

#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    Spinner,
    Bar,
}

pub struct Spinner {
    bar: ProgressBar,
    mode: Cell<Mode>,
}

fn spinner_style() -> ProgressStyle {
    ProgressStyle::with_template(SPINNER_TEMPLATE)
        .unwrap_or_else(|_| ProgressStyle::default_spinner())
}

fn bar_style() -> ProgressStyle {
    ProgressStyle::with_template(BAR_TEMPLATE)
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("█░ ")
}

impl Spinner {
    #[must_use]
    pub fn start(initial: impl Into<String>) -> Self {
        let bar = ProgressBar::new_spinner()
            .with_style(spinner_style())
            .with_message(initial.into());
        bar.enable_steady_tick(Duration::from_millis(80));
        Self {
            bar,
            mode: Cell::new(Mode::Spinner),
        }
    }

    pub fn set(&self, msg: impl Into<String>) {
        if self.mode.get() == Mode::Bar {
            self.bar.set_style(spinner_style());
            self.mode.set(Mode::Spinner);
        }
        self.bar.set_message(msg.into());
    }

    /// Switch to bar mode (or stay there) and update position.
    pub fn progress(&self, current: u64, total: u64, msg: impl Into<String>) {
        if self.mode.get() == Mode::Spinner {
            self.bar.set_style(bar_style());
            self.mode.set(Mode::Bar);
        }
        self.bar.set_length(total);
        self.bar.set_position(current);
        self.bar.set_message(msg.into());
    }

    /// Finish the current step with a ✓ line (left on the terminal) and start
    /// a fresh spinner-mode step labelled `msg`.
    pub fn next(&mut self, msg: impl Into<String>) {
        let prev = self.bar.message().to_string();
        self.bar.finish_and_clear();
        let _ = writeln!(std::io::stderr(), "\x1b[32m✓\x1b[0m {}", prev);

        let bar = ProgressBar::new_spinner()
            .with_style(spinner_style())
            .with_message(msg.into());
        bar.enable_steady_tick(Duration::from_millis(80));
        self.bar = bar;
        self.mode.set(Mode::Spinner);
    }

    /// Hide the spinner, run `f`, then resume.
    ///
    /// Use this around child processes whose own output needs to flow to the
    /// terminal without the spinner overwriting it.
    pub fn suspend<F, R>(&self, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        self.bar.suspend(f)
    }

    pub fn finish_ok(self, msg: impl Into<String>) {
        self.finish_with(format!("\x1b[32m✓\x1b[0m {}", msg.into()));
    }

    pub fn finish_warn(self, msg: impl Into<String>) {
        self.finish_with(format!("\x1b[2m·\x1b[0m {}", msg.into()));
    }

    pub fn finish_err(self, msg: impl Into<String>) {
        self.finish_with(format!("\x1b[31m✗\x1b[0m {}", msg.into()));
    }

    fn finish_with(self, line: String) {
        self.bar.disable_steady_tick();
        self.bar.finish_and_clear();
        let _ = writeln!(std::io::stderr(), "{}", line);
    }
}

/// Run `f` with stdout redirected to `/dev/null`, restoring it after. Silences
/// in-process callees that `println!` to stdout (which would otherwise be
/// captured by the shell wrapper and `eval`'d as commands). If the redirect
/// can't be set up the closure still runs with stdout untouched.
#[cfg(unix)]
pub fn with_silenced_stdout<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    use std::os::unix::io::AsRawFd;

    let _ = std::io::stdout().lock().flush();

    let Ok(devnull) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
        return f();
    };

    let stdout_fd = std::io::stdout().as_raw_fd();
    let saved_fd = unsafe { libc::dup(stdout_fd) };
    if saved_fd < 0 {
        return f();
    }

    if unsafe { libc::dup2(devnull.as_raw_fd(), stdout_fd) } < 0 {
        unsafe { libc::close(saved_fd) };
        return f();
    }

    let result = f();

    let _ = std::io::stdout().lock().flush();
    unsafe { libc::dup2(saved_fd, stdout_fd) };
    unsafe { libc::close(saved_fd) };

    result
}

#[cfg(not(unix))]
pub fn with_silenced_stdout<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    f()
}
