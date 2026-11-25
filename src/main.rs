//! Basher entry point.
//!
//! Parses the CLI, loads the config (defaults when the file is missing),
//! shows the animated splash when the config says so, runs the onboarding
//! wizard on first launch or with `--wizard`, then runs the terminal
//! application (a real PTY-backed terminal emulator).

mod agent;
mod ai;
// The animation framework (task 097, DC-084): the effect registry and gate.
// The `Goal` vocabulary is consumed as the effect cards (098–103) land.
#[allow(dead_code)]
mod anim;
mod app;
// `brand` is the shared wordmark for the splash and the wizard's Welcome (040).
mod brand;
mod cli;
// `clipboard` is the copy seam (DC-075; the macOS pasteboard leg is DC-109).
mod clipboard;
mod config;
// `export` renders the session transcript for `:export` (task 024).
mod error;
mod export;
mod hud;
// `history` feeds the `Ctrl+R` fuzzy history picker (task 019).
mod history;
// `i18n` is the localization seam (task 078, DC-066): the compile-time-embedded
// Fluent catalogues and the process-wide active language. The lookup helpers
// are consumed as the settings/wizard copy is converted, so the module carries
// the same in-progress `allow(dead_code)` as `llm`/`settings` above.
#[allow(dead_code)]
mod i18n;
mod input;
// `journal` exposes the record hooks consumed by `app` (human path) and
// `tools` (AI path); the binary initializes it at startup.
#[allow(dead_code)]
mod journal;
// `llm`, `sidecar` and `tools` expose public API surface (and test helpers)
// that later chunks consume; the binary does not use all of it yet.
#[allow(dead_code)]
mod llm;
// `notes` is the model-written fact store (`notes.jsonl`, DC-049): the
// `remember`/`recall`/`forget` tools and the system prompt's index read it.
mod notes;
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
mod trace;
mod widgets;
mod wizard;

use clap::Parser;
use cli::Cli;
use config::Config;
use error::AppError;
use wizard::WizardOutcome;

/// While Basher owns the screen, stderr writes from the main thread (diagnostic
/// `eprintln!`s) land on the real terminal and interleave byte-for-byte with
/// ratatui's frames, garbling the display. This guard redirects fd 2 (unix) or
/// `STD_ERROR_HANDLE` (Windows) to a log file
/// (`~/.local/state/basher/basher.log`) for the app's lifetime and restores it
/// on drop.
///
/// Best-effort on both platforms: any failure leaves stderr untouched.
#[cfg(unix)]
struct StderrLog {
    old_fd: libc::c_int,
}

#[cfg(unix)]
impl StderrLog {
    /// Redirect fd 2 to the log file, saving the original fd for restoration.
    fn start() -> Option<Self> {
        use std::os::unix::io::AsRawFd;

        let dir = crate::config::state_dir()?;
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

/// The Windows `StderrLog`: redirect the process's `STD_ERROR_HANDLE` to the
/// log file with `SetStdHandle`, saving the previous handle for restoration.
///
/// Rust's Windows stderr resolves `GetStdHandle(STD_ERROR_HANDLE)` on each
/// write rather than caching it at startup (measured on this machine: writes
/// after `SetStdHandle` land in the redirected file even when stderr was used
/// before), so this is effective for the rest of the process, exactly like the
/// unix fd-2 redirect (task 062).
#[cfg(windows)]
struct StderrLog {
    /// The handle `STD_ERROR_HANDLE` pointed at before the redirect.
    previous: windows_sys::Win32::Foundation::HANDLE,
    /// The log file. Kept alive for the guard's lifetime; `STD_ERROR_HANDLE`
    /// refers to this handle, and [`Drop`] restores `previous` before it drops.
    _file: std::fs::File,
}

#[cfg(windows)]
impl StderrLog {
    /// Redirect `STD_ERROR_HANDLE` to the log file, saving the previous handle.
    /// Same best-effort contract as the unix fd-2 redirect: any failure leaves
    /// stderr untouched.
    fn start() -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE};

        let dir = crate::config::state_dir()?;
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("basher.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;

        // SAFETY: `GetStdHandle`/`SetStdHandle` only touch the process's
        // std-handle table; `file` owns its handle for the guard's lifetime.
        unsafe {
            let previous = GetStdHandle(STD_ERROR_HANDLE);
            if SetStdHandle(
                STD_ERROR_HANDLE,
                file.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
            ) == 0
            {
                return None;
            }
            Some(Self {
                previous,
                _file: file,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for StderrLog {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};

        // SAFETY: restoring the handle that `start` captured.
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, self.previous);
        }
    }
}

fn main() -> Result<(), AppError> {
    // The sidecar guard (BR-027): a re-exec of this binary with the hidden
    // `__sidecar-guard` argument, started by `sidecar::guard::spawn` to reap an
    // Open Terminal sidecar whose Basher has died — even on a `SIGKILL`.
    // Dispatched before any CLI parsing so the hidden argument never reaches
    // clap and the guard process touches nothing else; it never returns.
    if std::env::args().nth(1).as_deref() == Some(sidecar::guard::GUARD_ARG) {
        sidecar::guard::run_from_args();
    }

    // Opt-in tracing (task 047): `BASHER_TRACE=1` writes a timing log to
    // ~/.local/state/basher/trace-<unix>.log. A no-op otherwise.
    let started = std::time::Instant::now();
    trace::log(format!(
        "start: basher {}, argv {:?}",
        env!("CARGO_PKG_VERSION"),
        std::env::args().skip(1).collect::<Vec<_>>()
    ));

    let cli = Cli::parse();

    // Load the config (defaults when the file is missing — that is also what
    // "first launch" means) and let it drive the splash decision.
    let mut config = Config::load()?;
    // The active palette (task 048): the config's `ui.theme`, resolved before
    // anything paints.
    theme::set_by_name(&config.ui.theme);
    // The active language (task 078, DC-066): resolved before the splash, the
    // wizard and the app so every surface paints in `ui.language` (`auto` =
    // the system locale). A saved change re-applies via `apply_config`.
    i18n::set_by_name(&config.ui.language);
    let first_launch = config::first_launch();
    trace::log(format!(
        "config loaded (first launch: {first_launch}, theme {}, text width {}, llm {:?}, open_terminal {}, searxng {}{})",
        config.ui.theme,
        config.ui.text_width,
        config.llm.mode,
        config.tools.open_terminal.enabled,
        config.tools.searxng.enabled,
        if config.tools.searxng.managed { " (managed)" } else { "" },
    ));
    trace::took("config load", started.elapsed());

    // Watch the terminal that drives Basher: if it goes away (the outer pty's
    // master closed — a driver that finished or died), every event loop below
    // must stop cleanly instead of spinning in crossterm's EOF busy-loop.
    terminal::liveness::install();

    // The splash plays when forced with `--splash`, or when `ui.splash` is on —
    // which it is by default, so the splash shows on every launch unless it is
    // turned off (DC-058). It is skippable by a key typed after a short grace
    // window; everything typed while it was up is handed to the shell as
    // type-ahead (held back from the wizard below).
    let show_splash = cli.splash || config.ui.splash;
    let mut typeahead: Vec<splash::SplashInput> = Vec::new();
    // The onboarding wizard takes the screen right after the splash on first
    // launch (or with `--wizard`), so the splash must not glide the wordmark
    // into a startup banner that will never paint (DC-057).
    let wizard_runs = cli.wizard || first_launch;
    trace::log(if show_splash {
        "splash: start"
    } else {
        "splash: skipped"
    });
    let splash_at = std::time::Instant::now();
    if show_splash {
        match splash::run(app::splash_ending(wizard_runs, config.ui.banner)) {
            Ok(collected) => {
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
    if show_splash {
        trace::took("splash", splash_at.elapsed());
    }
    let wizard_at = std::time::Instant::now();
    if wizard_runs {
        trace::log("wizard: start");
        match wizard::run(&config, first_launch)? {
            WizardOutcome::Saved(saved) => {
                // Persist (on first launch this creates the file); the app
                // then runs with the fresh config.
                saved.save()?;
                config = *saved;
            }
            WizardOutcome::Aborted => {
                // The user aborted: exit quietly without launching the shell.
                // On first launch the next launch re-runs the wizard. Any
                // theme the wizard previewed is rolled back first (task 048).
                theme::set_by_name(&config.ui.theme);
                return Ok(());
            }
        }
    }

    if wizard_runs {
        trace::took("wizard", wizard_at.elapsed());
    }

    // Seed the skills/ and plugins/ config folders (task 012): built-in
    // skill files (never overwriting user edits) and the plugins
    // placeholder. Best-effort — a missing config dir skips it.
    let _ = skills::seed();

    // Arm the command journal + snapshots (DC-024, task 013): create the
    // 0700 journal/ and snapshots/ trees and apply startup retention
    // pruning. Best-effort — a failure means "no journaling", never a
    // crash. Must run after the wizard, which may replace the config.
    // Journal init (retention pruning rewrites the whole journal, and the
    // snapshot budget walks the tree) is O(history): off the startup path
    // (task 047). It is best-effort by design — until it lands the app simply
    // has no journal.
    {
        let config = config.clone();
        std::thread::spawn(move || {
            crate::trace::span("journal init (background)", || journal::init(&config));
        });
    }

    // Keep main-thread stderr off the TUI screen for the app's lifetime.
    #[cfg(any(unix, windows))]
    let _stderr_log = StderrLog::start();

    trace::took("startup (to the app loop)", started.elapsed());
    app::run(&typeahead, &config)
}
