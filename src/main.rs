//! Basher entry point.
//!
//! Parses the CLI, optionally shows the animated splash on first launch, then
//! runs the terminal application (a real PTY-backed terminal emulator).

mod ai;
mod app;
mod cli;
// Not wired into the app yet — introduced in task 002 chunk 1, consumed by
// the onboarding wizard (chunk 2).
#[allow(dead_code)]
mod config;
mod error;
mod hud;
mod input;
// Not wired into the app yet — introduced in task 002 chunk 1, consumed by
// the onboarding wizard (chunk 2).
#[allow(dead_code)]
mod llm;
mod splash;
mod terminal;
mod theme;
// Not wired into the app yet — introduced in task 002 chunk 1, consumed by
// the onboarding wizard (chunk 2).
#[allow(dead_code)]
mod widgets;
// Not wired into the app yet — introduced in task 002 chunk 2; runs on first
// launch / from `:settings` (task 002).
#[allow(dead_code)]
mod wizard;

use clap::Parser;
use cli::Cli;
use error::AppError;

/// While Basher owns the screen, stderr writes from the main thread (diagnostic
/// `eprintln!`s) land on the real terminal and interleave byte-for-byte with
/// ratatui's frames, garbling the display. This guard redirects fd 2 to a log
/// file (`~/.local/state/basher/basher.log`) for the app's lifetime and
/// restores it on drop.
///
/// Unix-only, best-effort: any failure leaves stderr untouched.
#[cfg(unix)]
struct StderrLog {
    old_fd: libc::c_int,
}

#[cfg(unix)]
impl StderrLog {
    /// Redirect fd 2 to the log file, saving the original fd for restoration.
    fn start() -> Option<Self> {
        use std::os::unix::io::AsRawFd;

        let dir = dirs::state_dir()?.join("basher");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("basher.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;

        let old_fd = unsafe { libc::dup(2) };
        if old_fd < 0 {
            return None;
        }
        if unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
            unsafe { libc::close(old_fd) };
            return None;
        }
        Some(Self { old_fd })
    }
}

#[cfg(unix)]
impl Drop for StderrLog {
    fn drop(&mut self) {
        unsafe {
            libc::dup2(self.old_fd, 2);
            libc::close(self.old_fd);
        }
    }
}

fn main() -> Result<(), AppError> {
    let cli = Cli::parse();

    // The splash plays on the very first launch (no marker file) or when forced
    // with `--splash`. It is skippable by a key typed after a short grace
    // window; everything typed while it was up is handed to the shell as
    // type-ahead.
    let show_splash = cli.splash || !splash::has_been_seen();
    let mut typeahead: Vec<u8> = Vec::new();
    if show_splash {
        match splash::run() {
            Ok(collected) => {
                // Mark seen only when the splash actually displayed (or was
                // deliberately skipped after the grace window). A failed run
                // leaves the marker unset so the next launch retries it.
                splash::mark_seen();
                typeahead = collected;
            }
            Err(err) => {
                // A splash failure must never block the terminal from starting.
                eprintln!("splash failed to run: {err}");
            }
        }
    }

    // Keep main-thread stderr off the TUI screen for the app's lifetime.
    #[cfg(unix)]
    let _stderr_log = StderrLog::start();

    app::run(&typeahead)
}
