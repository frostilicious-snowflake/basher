//! Basher entry point.
//!
//! Parses the CLI, optionally shows the animated splash on first launch, then
//! runs the terminal application (a real PTY-backed terminal emulator).

mod ai;
mod app;
mod cli;
mod error;
mod hud;
mod input;
mod splash;
mod terminal;

use clap::Parser;
use cli::Cli;
use error::AppError;

fn main() -> Result<(), AppError> {
    let cli = Cli::parse();

    // The splash plays on the very first launch (no marker file) or when forced
    // with `--splash`. It is skippable by any key.
    let show_splash = cli.splash || !splash::has_been_seen();
    if show_splash {
        if let Err(err) = splash::run() {
            // A splash failure must never block the terminal from starting.
            eprintln!("splash failed to run: {err}");
        }
    }
    splash::mark_seen();

    app::run()
}
