//! AI session state and the sticky-conversation decision helpers (DC-016).
//!
//! Pure logic only: the app owns the state machine and calls into these.
//! The seam's `command not found` detection starts an AI turn; consecutive
//! unrecognized inputs continue the same conversation; a *real* command
//! (one the shell accepted) exits AI mode and clears the context.

use crate::agent::{ApprovalPolicy, ConversationState};
use crate::config::{Config, LlmMode};
use crate::sidecar::SidecarInfo;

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
        if config.llm.mode == LlmMode::OpenAiCompatible {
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

/// The sticky AI conversation (DC-016): it survives across turns until a
/// real command is submitted (which clears it) — `None` in the app means no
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
    /// pending line expired (it was submitted and never produced a
    /// `command not found`) — in that case the caller clears the AI
    /// conversation: a real command exits AI mode.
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
            AiAvailability::Disabled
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
        // the previous line was a real command → clear signal.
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
}
