//! The transcript state types (task 154, extracted from `app.rs`): the
//! turn/transcript models the renderers and the `App` read and mutate — the
//! transcript lines, the activity steps, the describe/compaction state, the
//! running command, and the running turn. Pure state: no `App` reference.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Instant;

use crate::agent::{AgentThread, AppAction, ApprovalPolicy, FinishReason};
use crate::ai::session::TurnOutcome;
use crate::ai::trust::TrustRules;
use crate::sidecar::SidecarInfo;

use super::CancelState;

/// One tool step in the transcript (DC-019): the human summary and the final
/// status. `call_id` pairs a `ToolStarted` with its `ToolFinished`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityEntry {
    pub(crate) call_id: String,
    /// A short human summary (e.g. `ran: ls -la`, `reading src/main.rs`).
    pub(crate) display: String,
    /// `None` while the tool is running; `Some` once it finished.
    pub(crate) ok: Option<bool>,
    /// `true` when the step was auto-approved by a session trust rule
    /// (task 021) — rendered with a dim `⚙ auto-approved` tag.
    pub(crate) auto: bool,
    /// `true` when the step was a read-only command auto-run by AFK mode
    /// (task 025) — rendered with a dim `⚙ auto:` tag.
    pub(crate) afk_auto: bool,
}

/// The state of the describe call (`d` at the approval prompt, task 021):
/// a small model call running in the background (the ghost pattern).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum DescribeState {
    #[default]
    Idle,
    /// The call is in flight.
    Pending,
    /// The sanitized description, ready to render inline.
    Ready(String),
}

/// The visual role of a transcript line (drives the overlay's styling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TKind {
    /// The user's submitted prompt line, first in the transcript
    /// (accent-styled so it can never be mistaken for the shell prompt).
    Prompt,
    /// The `⏺ Reasoning…` marker (dim).
    Reasoning,
    /// A tool step that succeeded (green `✓`).
    ToolOk,
    /// A tool step that failed (red `✗`).
    ToolFail,
    /// A tool step still running (dim `…`).
    ToolRun,
    /// An inline loop notice (dim).
    Notice,
    /// The user's own live line in the human lane (`▌ you: …`, task 110,
    /// DC-095): loud bold red, because it is the user's words and the one row
    /// that must not be glanced over while the agent works.
    Lane,
    /// A queued assistant line (`│ queued: …`, task 110): the user's words
    /// too, dim because they are waiting their turn.
    Queue,
    /// A failed turn's final line (red).
    Error,
    /// The inline approval prompt (reverse video).
    Approval,
}

impl TKind {
    /// The lane's glyph in the transcript's two-cell gutter (DC-111): the
    /// first cell of a lane's row, replaced by [`Self::continuation`] on the
    /// wrapped rows that follow it.
    ///
    /// Every glyph here is one display cell and widely covered by monospace
    /// fonts (`▌`, `│` and `·` are already shipped by the transcript and the
    /// settings panel) — a lane marker that renders as a tofu box would be
    /// worse than no marker at all.
    #[must_use]
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            // The user's own words are the bar *they* own — the loudest cell
            // on screen (the style does the rest).
            TKind::Prompt | TKind::Lane => "▌",
            // The queue is the user's words too, but waiting: a thin rail.
            TKind::Queue => "│",
            TKind::Reasoning => "⏺",
            // A tool step: a command while it runs, its result once it lands.
            TKind::ToolRun => "▸",
            TKind::ToolOk => "✓",
            TKind::ToolFail => "✗",
            TKind::Notice => "·",
            TKind::Error => "✗",
            TKind::Approval => "?",
        }
    }

    /// The glyph a *wrapped* row of this lane carries after its first row
    /// (DC-111): a continuous rail, so a lane that spans rows reads as one
    /// column instead of a ragged block. The user's own lanes keep their bar;
    /// every other lane uses the thin rail.
    #[must_use]
    pub(crate) fn continuation(self) -> &'static str {
        match self {
            TKind::Prompt | TKind::Lane => "▌",
            _ => "│",
        }
    }
}

/// One transcript line: its text plus the visual role that styles it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TLine {
    pub(crate) text: String,
    pub(crate) kind: TKind,
}

/// A completed compaction, rendered in the turn transcript (task 022,
/// DC-029): the one-line `┆ context compacted …` marker, with the full
/// summary expandable (Tab — the same interaction as the reasoning
/// collapse).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactionNote {
    /// The token total before the compaction.
    pub(crate) before: usize,
    /// The token total after the compaction.
    pub(crate) after: usize,
    /// The full summary (its first non-empty line is the gist).
    pub(crate) summary: String,
    /// Whether the full summary is currently shown (Tab toggles).
    pub(crate) expanded: bool,
}

impl CompactionNote {
    /// The one-line transcript form (task 022 requirement 2).
    #[must_use]
    pub(crate) fn line(&self) -> String {
        crate::agent::compaction::compact_line_text(self.before, self.after, &self.summary)
    }
}

/// A command the turn started that is still running (task 111, DC-094).
///
/// Published by the tool's `CommandStarted` event the moment the process id
/// exists; dropped when the tool finishes (whichever comes first). While a
/// command is here, `Esc`/`Ctrl+C` cancels it — the UI thread sends the
/// `kill_process` (the agent thread is blocked in a status poll and cannot).
#[derive(Debug, Clone)]
pub(crate) struct RunningCommand {
    /// The `run_command` call that started it (pairs with the activity step).
    pub(crate) call_id: String,
    /// The service's process id (`2026…-e2cdfd`) — the `kill_process` target.
    pub(crate) process_id: String,
    /// The command text (the `▸ ran: …` line's, for notices).
    pub(crate) command: String,
    /// When the `CommandStarted` event landed (the head's elapsed time).
    pub(crate) started_at: Instant,
}

/// A running agent turn: the thread, its stop flag, and everything the
/// panel renders from the events received so far.
pub(crate) struct ActiveTurn {
    /// The line the user submitted, before shell-context injection
    /// (DC-060): shown as the first transcript line so the user's own words
    /// stay visible for the whole turn and in the committed scrollback.
    /// For side-panel turns this equals the panel prompt.
    pub(crate) prompt: String,
    /// The background thread running [`Agent::run`].
    pub(crate) thread: AgentThread,
    /// The stop flag the UI sets on Esc (the loop checks it between rounds
    /// and before each tool).
    pub(crate) stop: Arc<AtomicBool>,
    /// The conversation state (and sidecar info) come back on this channel
    /// when the turn ends.
    pub(crate) state_rx: Receiver<TurnOutcome>,
    /// Accumulated visible answer text (ContentDeltas).
    pub(crate) answer: String,
    /// The answer's block/inline context (task 125), advanced on every
    /// `ContentDelta` — never on the frame. It is what lets the live overlay's
    /// bounded window (DC-069) keep the styling of a construct that opened
    /// above its cut, without scanning the answer in `draw`.
    pub(crate) answer_context: crate::ai::markdown::BlockContext,
    /// Whether the `⏺ Reasoning…` marker line shows. Initialized to `true` at
    /// turn start (immediate visible feedback below the command) and stays
    /// true once a reasoning delta arrives.
    pub(crate) reasoning: bool,
    /// Accumulated streamed reasoning text (ReasoningDeltas), shown when the
    /// marker is uncollapsed.
    pub(crate) reasoning_text: String,
    /// Whether the streamed reasoning text is currently shown (Tab toggles).
    pub(crate) reasoning_expanded: bool,
    /// The current spinner frame index (modulo [`SPINNER_FRAMES`]).
    pub(crate) spinner_frame: usize,
    /// The tool steps, in event order (capped at [`MAX_ACTIVITY`]).
    pub(crate) activity: Vec<ActivityEntry>,
    /// The inline loop notices, in event order (e.g. `(compressing: …)`).
    pub(crate) notes: Vec<String>,
    /// An unanswered approval prompt: (id, command).
    pub(crate) approval_pending: Option<(u64, String)>,
    /// The terminal reason, once the `Finished` event arrives.
    pub(crate) reason: Option<FinishReason>,
    /// The conversation's read-only mode and policy at turn start (stored
    /// back into the sticky session when the turn ends).
    pub(crate) read_only: bool,
    pub(crate) policy: ApprovalPolicy,
    /// When the conversation started (UTC, RFC 3339) — stored back into
    /// the sticky session and persisted with it.
    pub(crate) started_at: String,
    /// The session's trust rules for this turn (task 021, DC-028): checked
    /// on the UI side when an approval request arrives, and stored back
    /// into the sticky session when the turn ends.
    pub(crate) trust: TrustRules,
    /// The display strings of the steps auto-approved this turn (task 021),
    /// most recent last — tagged in the transcript with `⚙ auto-approved`.
    pub(crate) auto_approved: Vec<String>,
    /// Generation counter of the describe call (`d` at the approval prompt):
    /// results for a stale generation are dropped.
    pub(crate) describe_gen: u64,
    /// The in-flight/ready description of the pending approval (task 021).
    pub(crate) describe: DescribeState,
    /// The compaction that ran before this turn started (task 022);
    /// `None` when the turn started without a compaction.
    pub(crate) compaction: Option<CompactionNote>,
    /// AFK mode (task 025, DC-030) at turn start: read-only commands
    /// auto-run (tagged in the transcript), mutating ones still ask.
    /// Always `false` when the turn ends (a turn's end exits AFK).
    pub(crate) afk: bool,
    /// AUTO (task 109, DC-096) at turn start: the assistant runs its commands
    /// with no prompt at all. Session-scoped — unlike AFK, a turn's end does
    /// *not* clear it (`:go off`, `:new`, `:resume` and the process do).
    pub(crate) go: bool,
    /// How many commands this turn ran on its own under AUTO (task 109,
    /// DC-096): the turn-end announcement's number, and the evidence that the
    /// mode actually did something.
    pub(crate) auto_ran: usize,
    /// The AFK episodes of this conversation (task 025), carried through the
    /// turn and stored back into the sticky session when it ends.
    pub(crate) afk_windows: Vec<crate::ai::session::AfkWindow>,
    /// The in-flight `run_command` commands by call_id (task 028, req 2):
    /// a finish with a known non-zero exit marks the remembered pair
    /// failed (`memory.record_failure`).
    pub(crate) running_commands: std::collections::HashMap<String, String>,
    /// A UI action the assistant's `basher` tool asked for (task 084), applied
    /// once the turn has finished: `end_turn` reads it and quits, opens the
    /// settings, or opens the command list. Never applied mid-turn.
    pub(crate) pending_app_action: Option<AppAction>,
    /// The commands this turn started that are still running (task 111,
    /// DC-094): the head shows them (`(pid …, …s)`), and a stop cancels them.
    /// Empty at turn end — every command has finished, been killed, or been
    /// reported (`end_turn` enforces: no orphans).
    pub(crate) running: Vec<RunningCommand>,
    /// The cancel bookkeeping, once a stop has cancelled a running command
    /// (task 111); `None` while no cancel is in flight.
    pub(crate) cancel: Option<CancelState>,
    /// The sidecar info, handed over from the agent thread the moment the
    /// service is up (task 111, DC-094): a mid-turn cancel builds the service
    /// client from it. Drained into `App::sidecar_info` on every loop tick.
    pub(crate) sidecar_info_rx: Option<Receiver<SidecarInfo>>,
    /// The session id, captured at turn start (task 111, DC-094): the agent
    /// thread owns `App::ai` for the whole turn, so a mid-turn cancel reads
    /// the id from here, not from `App::ai`.
    pub(crate) session_id: String,
    /// The user declined an approval during this turn (task 110, DC-095):
    /// the queued assistant lines are *kept* and offered rather than drained
    /// — the user said no to something, so the next prompt is their call.
    pub(crate) denied: bool,
}
