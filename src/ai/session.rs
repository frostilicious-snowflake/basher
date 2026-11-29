//! AI session state and the sticky-conversation decision helpers (DC-016,
//! amended by DC-033).
//!
//! Pure logic only: the app owns the state machine and calls into these.
//! The seam's `command not found` detection starts an AI turn; consecutive
//! unrecognized inputs continue the same conversation. Since DC-033 a
//! *real* command (one the shell accepted) no longer clears the context —
//! the conversation runs for the app's lifetime and `:new` is the explicit
//! reset.

use super::trust::TrustRules;
use crate::agent::{ApprovalPolicy, ConversationState};
use crate::config::{Config, LlmMode};
use crate::sidecar::SidecarInfo;
use serde::{Deserialize, Serialize};

/// Whether AI features are available for this config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiAvailability {
    /// An OpenAI-compatible endpoint is configured: the agent can run.
    Enabled,
    /// No LLM in v1 (`Native` is a placeholder, `Disabled` turns AI off).
    Disabled,
}

impl AiAvailability {
    /// `OpenAiCompatible` has an LLM in v1; `Native` and `Disabled` do not.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        if matches!(config.llm.mode, LlmMode::OpenAiCompatible | LlmMode::Native) {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    /// Whether AI turns may start for this availability.
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// The maximum number of shell lines injected as context (the most recent).
const MAX_CONTEXT_LINES: usize = 30;

/// The AI input with the shell context injected (DC-021): the lines the
/// user ran on the shell since the previous AI turn, plus the current
/// working directory, prefixed to the input.
///
/// The directory is per-turn context, not a property of the log (card 161,
/// BR-031): the model must know "here" on **every** turn — including a prose
/// ask with no shell command since the previous one, the case that used to
/// drop it and let the model invent a directory. An unknown cwd adds no line
/// (never a bogus path), so only a completely empty context — no lines *and*
/// no cwd — leaves the input byte-identical.
#[must_use]
pub fn inject_shell_context(input: &str, log: &[String], cwd: Option<&std::path::Path>) -> String {
    if log.is_empty() && cwd.is_none() {
        return input.to_owned();
    }
    let recent = if log.len() > MAX_CONTEXT_LINES {
        &log[log.len() - MAX_CONTEXT_LINES..]
    } else {
        log
    };
    let mut out = String::from("(");
    if !log.is_empty() {
        out.push_str("Since the previous turn, the user ran these shell commands:");
        for command in recent {
            out.push('\n');
            out.push_str("$ ");
            out.push_str(command);
        }
        if cwd.is_some() {
            out.push('\n');
        }
    }
    if let Some(dir) = cwd {
        out.push_str("Current shell directory: ");
        out.push_str(&dir.display().to_string());
    }
    out.push(')');
    out.push_str("\n\n");
    out.push_str(input);
    out
}

/// One AFK episode (task 025, DC-030): the window between `:afk` (or a turn
/// started while AFK was on) and its exit (`:afk`, Esc/turn stop, or the
/// turn's natural end). Persisted with the session record for the audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfkWindow {
    /// When AFK was entered (UTC, RFC 3339).
    pub entered: String,
    /// When AFK was exited (UTC, RFC 3339); `None` while the window is open.
    pub exited: Option<String>,
}

/// The sticky AI conversation (DC-016, amended by DC-033): it survives
/// across turns *and* real shell commands for the app's lifetime — only
/// `:new` (or `:resume` replacing it) clears it. `None` in the app means no
/// conversation is active.
#[derive(Debug, Clone)]
pub struct AiSession {
    /// The append-only conversation (the model's memory).
    pub state: ConversationState,
    /// Read-only mode (DC-017) for the conversation's turns.
    pub read_only: bool,
    /// The approval policy for the conversation's turns.
    pub policy: ApprovalPolicy,
    /// When the conversation started (UTC, RFC 3339) — persisted with it
    /// (phase I).
    pub started_at: String,
    /// Session-scoped trust rules (DC-028): command prefixes the user
    /// approved with `a` at the approval prompt. Never persisted.
    pub trust: TrustRules,
    /// AFK mode (task 025, DC-030): an approval-policy overlay — read-only
    /// commands auto-run, mutating ones still ask. Never changes the
    /// conversation's semantics (DC-021) and never overrides read-only mode.
    pub afk: bool,
    /// The AFK episodes of this conversation (entered/exited, RFC 3339) —
    /// persisted with the session record.
    pub afk_windows: Vec<AfkWindow>,
}

/// What an agent turn sends back to the app when it ends: the conversation
/// state (to be re-stored in the sticky session) and the sidecar info of
/// the run that just finished (so the app knows the service is up).
#[derive(Debug)]
pub struct TurnOutcome {
    pub state: ConversationState,
    pub sidecar_info: Option<SidecarInfo>,
}

/// The pending-line bookkeeping of the sticky conversation (DC-016): the
/// last line submitted to the shell, and whether its `command not found`
/// (exit 127) was seen.
#[derive(Debug, Default, Clone)]
pub struct PendingLine {
    line: Option<String>,
}

impl PendingLine {
    /// A fresh bookkeeping state with no pending line.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a newly submitted line. Returns `true` when a *previous*
    /// pending line was replaced without having produced a `command not
    /// found` — the bookkeeping signal of "a real command ran". Since
    /// DC-033 the app does not clear the conversation on it (`:new` is the
    /// reset); the value is kept for the seam's tests.
    pub fn submit(&mut self, line: &str) -> bool {
        let expired = self.line.is_some();
        self.line = Some(line.to_owned());
        expired
    }

    /// Consume the pending line when the detected `command not found` is
    /// for it (its first word is `command`); returns the full line so the
    /// arguments survive into the AI input. A non-matching pending line is
    /// kept (the 127 was for something else).
    pub fn matched(&mut self, command: &str) -> Option<String> {
        let first_word = self.line.as_deref()?.split_whitespace().next()?;
        if first_word == command {
            self.line.take()
        } else {
            None
        }
    }

    /// A snapshot of the pending line (without consuming it).
    #[must_use]
    pub fn peek(&self) -> Option<&str> {
        self.line.as_deref()
    }

    /// Consume and return the pending line unconditionally.
    // Part of the pending-line API; the app reads via `peek`/`matched`.
    #[allow(dead_code)]
    pub fn take(&mut self) -> Option<String> {
        self.line.take()
    }
}

/// The AI input for a seam detection: the full pending line when the 127 is
/// for it (arguments survive), otherwise the bare detected command name.
#[must_use]
pub fn input_for_seam(pending: &Option<String>, detected_command: &str) -> String {
    match pending {
        Some(line) if line.split_whitespace().next() == Some(detected_command) => line.clone(),
        _ => detected_command.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LlmConfig;

    fn config_with(mode: LlmMode) -> Config {
        Config {
            llm: LlmConfig {
                mode,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn availability_from_config_for_all_modes() {
        assert_eq!(
            AiAvailability::from_config(&config_with(LlmMode::OpenAiCompatible)),
            AiAvailability::Enabled
        );
        assert_eq!(
            AiAvailability::from_config(&config_with(LlmMode::Native)),
            AiAvailability::Enabled
        );
        assert_eq!(
            AiAvailability::from_config(&config_with(LlmMode::Disabled)),
            AiAvailability::Disabled
        );
        assert!(AiAvailability::Enabled.is_enabled());
        assert!(!AiAvailability::Disabled.is_enabled());
    }

    #[test]
    fn first_submit_has_no_expired_line() {
        let mut pending = PendingLine::new();
        assert!(!pending.submit("ls"));
        assert_eq!(pending.peek(), Some("ls"));
    }

    #[test]
    fn second_submit_reports_the_previous_line_expired() {
        let mut pending = PendingLine::new();
        pending.submit("ls");
        // The next line submits without the previous one having 127'd:
        // the previous line was a real command → the "a real command ran"
        // signal (DC-033: the conversation is no longer cleared on it).
        assert!(pending.submit("git status"));
        assert_eq!(pending.peek(), Some("git status"));
    }

    #[test]
    fn matched_consumes_the_pending_line_and_returns_the_full_line() {
        let mut pending = PendingLine::new();
        pending.submit("frobnicate --verbose -n 3");
        let input = pending.matched("frobnicate");
        // The full line (arguments survive) and the line is consumed.
        assert_eq!(input, Some("frobnicate --verbose -n 3".to_owned()));
        assert_eq!(pending.peek(), None);
    }

    #[test]
    fn unmatched_127_keeps_the_pending_line() {
        let mut pending = PendingLine::new();
        pending.submit("ls");
        // A 127 for a different command: the pending line is not consumed.
        assert_eq!(pending.matched("other"), None);
        assert_eq!(pending.peek(), Some("ls"));
        // The next submission then reports the expired line.
        assert!(pending.submit("pwd"));
    }

    #[test]
    fn input_for_seam_uses_the_full_pending_line_when_it_matches() {
        let pending = Some("frobnicate --verbose".to_owned());
        assert_eq!(
            input_for_seam(&pending, "frobnicate"),
            "frobnicate --verbose"
        );
    }

    #[test]
    fn input_for_seam_falls_back_to_the_command_name() {
        let pending = Some("ls".to_owned());
        assert_eq!(input_for_seam(&pending, "frobnicate"), "frobnicate");
        let none: Option<String> = None;
        assert_eq!(input_for_seam(&none, "frobnicate"), "frobnicate");
    }

    #[test]
    fn take_consumes_unconditionally() {
        let mut pending = PendingLine::new();
        pending.submit("ls");
        assert_eq!(pending.take(), Some("ls".to_owned()));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn an_unknown_cwd_with_an_empty_log_leaves_the_input_unchanged() {
        // Only a completely empty context is byte-identical.
        assert_eq!(inject_shell_context("hello", &[], None), "hello");
    }

    /// Card 161 (BR-031): the model must know "here" on a prose ask with no
    /// shell command since the previous turn — the directory was silently
    /// dropped before, so the model invented one.
    #[test]
    fn the_cwd_is_injected_even_with_an_empty_shell_log() {
        assert_eq!(
            inject_shell_context("what is here?", &[], Some(std::path::Path::new("/tmp"))),
            "(Current shell directory: /tmp)\n\nwhat is here?"
        );
        // An unknown cwd still adds no line (never a bogus path).
        assert_eq!(inject_shell_context("hello", &[], None), "hello");
    }

    #[test]
    fn the_shell_log_is_prefixed_with_the_cwd() {
        let log = vec!["ls -la".to_owned(), "cd src".to_owned()];
        let out = inject_shell_context(
            "what is this?",
            &log,
            Some(std::path::Path::new("/home/u/src")),
        );
        assert_eq!(
            out,
            "(Since the previous turn, the user ran these shell commands:\n$ ls -la\n$ cd src\nCurrent shell directory: /home/u/src)\n\nwhat is this?"
        );
    }

    #[test]
    fn the_cwd_line_is_omitted_without_a_cwd() {
        let log = vec!["pwd".to_owned()];
        let out = inject_shell_context("next", &log, None);
        assert_eq!(
            out,
            "(Since the previous turn, the user ran these shell commands:\n$ pwd)\n\nnext"
        );
    }

    #[test]
    fn only_the_last_30_shell_lines_are_injected() {
        let log: Vec<String> = (0..50).map(|i| format!("cmd{i}")).collect();
        let out = inject_shell_context("q", &log, None);
        // The oldest 20 are dropped, the newest survive.
        assert!(!out.contains("cmd9\n"));
        assert!(!out.contains("$ cmd19\n"));
        assert!(out.contains("$ cmd20\n"));
        assert!(out.contains("$ cmd49)"));
        assert_eq!(out.matches("$ ").count(), 30);
    }
}
