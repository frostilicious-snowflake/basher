//! Central error type for Basher.
//!
//! All production code paths return `Result<_, AppError>`; panics are reserved for
//! genuinely unrecoverable initialization (see CONVENTIONS.md hard rules).

use thiserror::Error;

/// The single error type returned by Basher's production code paths.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("standard i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("pty error: {0}")]
    Pty(String),

    #[error("failed to spawn the shell in a PTY: {0}")]
    Spawn(String),

    #[error("failed to resize the PTY: {0}")]
    Resize(String),

    #[error("terminal backend error: {0}")]
    Term(String),

    #[error("config file error: {0}")]
    Config(String),

    #[error("llm client error: {0}")]
    Llm(String),

    #[error("open terminal sidecar error: {0}")]
    Sidecar(String),

    #[error("tool execution error: {0}")]
    Tool(String),
}
