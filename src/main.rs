//! Basher entry point.
//!
//! Parses the CLI, loads the config (defaults when the file is missing),
//! shows the animated splash when the config says so, runs the onboarding
//! wizard on first launch or with `--wizard`, then runs the terminal
//! application (a real PTY-backed terminal emulator).

mod agent;
mod ai;
mod app;
mod cli;
mod config;
// `export` renders the session transcript for `:export` (task 024).
mod error;
mod export;
mod hud;
// `history` feeds the `Ctrl+R` fuzzy history picker (task 019).
mod history;
mod input;
// `journal` exposes the record hooks consumed by `app` (human path) and
// `tools` (AI path); the binary initializes it at startup.
#[allow(dead_code)]
mod journal;
// `llm`, `sidecar` and `tools` expose public API surface (and test helpers)
// that later chunks consume; the binary does not use all of it yet.
#[allow(dead_code)]
mod llm;
#[allow(dead_code)]
mod settings;
mod setup;
mod sidecar;
mod skills;
mod splash;
mod terminal;
mod theme;
#[allow(dead_code)]
mod tools;
mod widgets;
mod wizard;

use clap::Parser;
use cli::Cli;
use config::{Config, SplashMode};
use error::AppError;
use wizard::WizardOutcome;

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

    // Load the config (defaults when the file is missing — that is also what
    // "first launch" means) and let it drive the splash decision.
    let mut config = Config::load()?;
    let first_launch = config::first_launch();

    // Watch the terminal that drives Basher: if it goes away (the outer pty's
    // master closed — a driver that finished or died), every event loop below
    // must stop cleanly instead of spinning in crossterm's EOF busy-loop.
    terminal::liveness::install();

    // The splash plays when forced with `--splash`, or when the configured
    // mode says so: `never` → never, `always` → every launch,
    // `first_launch` → only before the marker file exists. It is skippable by
    // a key typed after a short grace window; everything typed while it was up
    // is handed to the shell as type-ahead (held back from the wizard below).
    let show_splash = cli.splash
        || match config.ui.splash {
            SplashMode::Never => false,
            SplashMode::Always => true,
            SplashMode::FirstLaunch => !splash::has_been_seen(),
        };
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

    // The onboarding wizard: on first launch (no config file) or when forced
    // with `--wizard`. Splash type-ahead is deliberately held back — it must
    // not reach the wizard, and is forwarded to the shell after it.
    if cli.wizard || first_launch {
        match wizard::run(&config, first_launch)? {
            WizardOutcome::Saved(saved) => {
                // Persist (on first launch this creates the file); the app
                // then runs with the fresh config.
                saved.save()?;
                config = *saved;
            }
            WizardOutcome::Aborted => {
                // The user aborted: exit quietly without launching the shell.
                // On first launch the next launch re-runs the wizard.
                return Ok(());
            }
        }
    }

    // Seed the skills/ and plugins/ config folders (task 012): built-in
    // skill files (never overwriting user edits) and the plugins
    // placeholder. Best-effort — a missing config dir skips it.
    let _ = skills::seed();

    // Arm the command journal + snapshots (DC-024, task 013): create the
    // 0700 journal/ and snapshots/ trees and apply startup retention
    // pruning. Best-effort — a failure means "no journaling", never a
    // crash. Must run after the wizard, which may replace the config.
    journal::init(&config);

    // Keep main-thread stderr off the TUI screen for the app's lifetime.
    #[cfg(unix)]
    let _stderr_log = StderrLog::start();

    app::run(&typeahead, &config)
}
