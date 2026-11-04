//! Command-line interface for Basher (clap, derive API).

use clap::Parser;

/// Basher — a modern, AI-powered terminal that looks and feels like bash.
#[derive(Debug, Parser)]
#[command(name = "basher", version, about)]
pub struct Cli {
    /// Replay the animated splash screen even if it has been seen before.
    #[arg(long)]
    pub splash: bool,
    /// Open the onboarding wizard (pre-filled from the existing config).
    #[arg(long)]
    pub wizard: bool,
}
