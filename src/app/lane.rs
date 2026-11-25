//! The human lane (task 110 / DC-095, extracted in task 144): the
//! Basher-owned line editor painted under the prompt while a turn runs,
//! its FIFO queue, and the lane's pure key policy. The whole module is
//! `App`-free: only the AI editor, the builtins, the intent router and
//! the lane's `TLine`s cross in.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{TKind, TLine, GO_MARKER};
use crate::input::{self, builtins, editor::AiEditor};

/// The human lane's head lines (task 110, DC-095): the live line the user is
/// typing (`▌ you: …`) and the queued assistant prompts (`│ queued: …`), in
/// that order — the queue is what happens *next*, so it reads below the line
/// being typed.
///
/// The text is the user's own: the shared composer wraps it (never elides —
/// requirement 9), and the commit path never calls this (an empty lane is
/// byte-neutral).
#[must_use]
pub(crate) fn lane_head_lines(lane: &str, queued: &[String], go: bool) -> Vec<TLine> {
    // The lane's gutter is the lane's glyph (DC-111): the user's own bar for
    // the line being typed, the thin rail for the lines waiting behind it.
    // AUTO (task 109, DC-096) rides after the bar, for the same reason the
    // prompt line's does — the wrapper splits the marker by character count.
    let you_prefix = if go {
        format!("{} {GO_MARKER} ", TKind::Lane.glyph())
    } else {
        format!("{} ", TKind::Lane.glyph())
    };
    let queued_prefix = format!("{} ", TKind::Queue.glyph());
    let mut lines = Vec::new();
    if !lane.is_empty() {
        lines.push(TLine {
            text: crate::i18n::ta(
                "app-prefix-you-lane",
                &[("prefix", you_prefix), ("lane", format!("{lane}"))],
            ),
            kind: TKind::Lane,
        });
    }
    for line in queued {
        lines.push(TLine {
            text: crate::i18n::ta(
                "app-prefix-queued-line",
                &[
                    ("prefix", queued_prefix.clone()),
                    ("line", format!("{line}")),
                ],
            ),
            kind: TKind::Queue,
        });
    }
    lines
}

/// The offer line for a queue that was kept back (task 110, DC-095): a stop,
/// a denial or an error leaves the queued prompts in the user's hands —
/// `2 queued — Enter runs the next, Esc drops`.
#[must_use]
pub(crate) fn queue_offer_line(queued: usize) -> String {
    crate::i18n::ta(
        "app-queued-queued-enter-runs-the-next-esc",
        &[
            ("queued", format!("{queued}")),
            (
                "arg1",
                format!("{}", if queued == 1 { "it" } else { "them" }),
            ),
        ],
    )
}

/// How many assistant lines the human lane's queue holds (task 110, DC-095):
/// a cap, not a setting — the queue exists to hold what the user typed while
/// the agent worked, and five lines is already more than one turn's worth of
/// follow-ups. Beyond it the lane says so rather than dropping text silently.
pub(crate) const QUEUE_MAX: usize = 5;

/// How long the lane waits before giving up on a prompt-return signal that
/// never comes (task 110, DC-095): a shell *builtin* (`cd`, `export`,
/// `echo`) never yields the tty, so `sync_foreground` never sees a job — the
/// bounded wait is its fallback, and the agent's own bounded wait is the
/// second one.
pub(crate) const HUMAN_LEASE_FALLBACK: Duration = Duration::from_secs(2);

/// The human lane (task 110, DC-095): a Basher-owned line editor painted
/// under the prompt while a turn runs, plus the FIFO queue of assistant
/// lines typed there.
///
/// The lane is *Basher's* buffer, never raw keystrokes into bash: bash's
/// line discipline and the turn's commit paint cannot share one row safely
/// (the commit erases the rows below the cursor and then sends a newline).
/// The lane owns the text, so the shell's line stays empty and the commit is
/// exactly as safe as it was before the lane existed.
#[derive(Debug, Default)]
pub(crate) struct HumanLane {
    /// The line being typed (`▌ you: …`).
    pub(crate) editor: AiEditor,
    /// The assistant lines typed in the lane, in the order they arrived.
    pub(crate) queue: std::collections::VecDeque<String>,
}

impl HumanLane {
    /// Whether the lane holds anything at all — the text being typed or a
    /// queued prompt. An empty lane is invisible and byte-neutral.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        !self.editor.is_empty() || !self.queue.is_empty()
    }

    /// Queue one assistant line, capped at [`QUEUE_MAX`] (task 110, DC-095).
    /// Returns `false` when the queue is full: the caller says so — the lane
    /// never drops the user's text silently.
    pub(crate) fn push(&mut self, line: String) -> bool {
        if self.queue.len() >= QUEUE_MAX {
            return false;
        }
        self.queue.push_back(line);
        true
    }

    /// The next queued line, in arrival order (FIFO).
    pub(crate) fn pop(&mut self) -> Option<String> {
        self.queue.pop_front()
    }
}

/// Whether a finished turn hands the next queued prompt over (task 110,
/// DC-095): a clean end does. A stop, a denial or an error does not — the
/// queue is kept and offered (`N queued — Enter runs the next, Esc drops`),
/// so the user decides whether the next prompt is still worth a turn. A turn
/// already running is never pre-empted, and a quitting app drains nothing.
#[must_use]
pub(crate) fn should_drain_queue(
    failed: bool,
    queued: usize,
    quit: bool,
    turn_running: bool,
) -> bool {
    !failed && !quit && !turn_running && queued > 0
}

/// Where one submitted lane line goes (task 112, amending DC-095's `:`
/// fall-through): a built-in `:`-command is the lane's own dispatch, because
/// [`input::intent::route`] assumes that dispatch already happened (its `:`
/// arm returns `Shell`); everything else keeps the shared router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaneSubmit {
    /// A `:`-command (a known one, or `Unknown`): run it, never the shell and
    /// never the model.
    Builtin(builtins::Builtin),
    /// The assistant's line: queued, or a turn when none is running.
    Ai,
    /// The shell's line: run it now. `ask` keeps the trace honest — an ask
    /// gate's default is the shell, so it is not a separate destination.
    Shell { ask: bool },
}

/// Decide where a lane line goes **before** it can touch the PTY (task 112,
/// BR-009). The built-in check comes first: `intent::route`'s `:` arm is a
/// documented no-op ("the built-in dispatch runs before this"), and without
/// it the lane sent `:settings` to bash, whose `command not found` the 127
/// seam answered with an assistant turn — whose model then opened the
/// settings panel as a `basher` action, after the reply.
#[must_use]
pub(crate) fn lane_submit(
    line: &str,
    is_command: &dyn Fn(&str) -> bool,
    ctx: input::intent::Context,
) -> LaneSubmit {
    if let Some(builtin) = builtins::parse_line(line) {
        return LaneSubmit::Builtin(builtin);
    }
    match input::intent::route(line, is_command, ctx) {
        input::intent::Route::Ai => LaneSubmit::Ai,
        input::intent::Route::Shell => LaneSubmit::Shell { ask: false },
        input::intent::Route::Ask(_) => LaneSubmit::Shell { ask: true },
    }
}

/// The lease a human shell command holds (task 110, DC-095): set when the
/// lane submits a shell line, cleared when the shell is back at its prompt.
/// `run_command` reads the shared flag; this side keeps the bookkeeping that
/// decides when the flag is honest.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HumanLease {
    /// When the line was submitted (the fallback timer's origin).
    pub(crate) since: Instant,
    /// The shell has lost the foreground at least once since — the command
    /// really started. A builtin never does, and the fallback covers it.
    pub(crate) seen_job: bool,
}

/// What one key press does in the human lane (task 110, DC-095) — one pure
/// policy, so the precedence (the gate's keys, then Enter, then Tab, then
/// the line editor) is a unit test rather than a chain of `if`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneKey {
    /// The lane's editor consumes the key (printable, Backspace, arrows …).
    Edit,
    /// `Enter`: submit the lane. It never answers a pending approval.
    Submit,
    /// `Tab` on an empty lane: toggle the reasoning (or the compaction note).
    Toggle,
    /// Not the lane's key.
    Pass,
}

/// The lane's key policy (task 110, DC-095).
///
/// - `Enter` always belongs to the lane and **never** resolves a pending
///   approval (requirement 5): the gate is answered with `y`/`n`/`d`/`a` (or
///   `Esc`), and the strip says so.
/// - A pending approval keeps its own answer keys — `y`/`n`/`d`/`a` and `Esc`
///   — so those are never lane text while it is up.
/// - `Tab` toggles the reasoning while the lane is empty (requirement 6); a
///   non-empty lane keeps it, so the user's text is never truncated by it.
/// - Everything else that can edit a line edits the lane (requirement 1):
///   no keystroke reaches the PTY while the lane is being edited.
#[must_use]
pub(crate) fn lane_key_action(key: &KeyEvent, approval_pending: bool, lane_empty: bool) -> LaneKey {
    if key.code == KeyCode::Enter {
        return LaneKey::Submit;
    }
    if approval_pending && is_approval_answer_key(key) {
        return LaneKey::Pass;
    }
    if key.code == KeyCode::Tab {
        return if lane_empty {
            LaneKey::Toggle
        } else {
            LaneKey::Pass
        };
    }
    if is_lane_edit_key(key) {
        LaneKey::Edit
    } else {
        LaneKey::Pass
    }
}

/// The approval's own answer keys (task 110, DC-095): the set
/// [`classify_approval_key`] reads, minus `Enter` — which the lane owns, so
/// a pending approval can never be declined by submitting the lane.
#[must_use]
pub(crate) fn is_approval_answer_key(key: &KeyEvent) -> bool {
    key.code == KeyCode::Esc
        || matches!(
            key.code,
            KeyCode::Char(c) if matches!(c.to_ascii_lowercase(), 'y' | 'n' | 'd' | 'a')
        )
}

/// Whether a key edits a single-line buffer (task 110, DC-095). `Ctrl`/`Alt`
/// chords are never lane text: they belong to Basher's own bindings
/// (`Ctrl+C`'s stop, `Ctrl+Q`, the topbar hotkeys) or to readline.
///
/// The two exceptions are readline's own line-editing chords (BR-001,
/// 0.19.0): `Ctrl+A` (home) and `Ctrl+E` (end) are handled by
/// [`App::edit_lane`], so they must reach it — otherwise the arms exist but
/// nothing can ever call them.
#[must_use]
pub(crate) fn is_lane_edit_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('a') | KeyCode::Char('e')
            if key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            true
        }
        KeyCode::Char(_) => !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
        KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Home
        | KeyCode::End => true,
        _ => false,
    }
}

/// What a lane key does to the line editor (task 110, DC-095). Pure, so the
/// BR-001 chords are testable without an App.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaneEdit {
    Home,
    End,
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
}

/// Classify a key as a lane edit (task 110, DC-095). `None` means the key is
/// not the lane's.
///
/// The readline chords `Ctrl+A` (home) and `Ctrl+E` (end) are the two
/// `Ctrl`+character exceptions (BR-001): they are line editing, not a
/// Basher binding, and without them the arms below are unreachable.
#[must_use]
pub(crate) fn lane_edit(key: &KeyEvent) -> Option<LaneEdit> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('a') if ctrl => Some(LaneEdit::Home),
        KeyCode::Char('e') if ctrl => Some(LaneEdit::End),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(LaneEdit::Insert(c))
        }
        KeyCode::Backspace => Some(LaneEdit::Backspace),
        KeyCode::Delete => Some(LaneEdit::Delete),
        KeyCode::Left => Some(LaneEdit::Left),
        KeyCode::Right => Some(LaneEdit::Right),
        KeyCode::Home => Some(LaneEdit::Home),
        KeyCode::End => Some(LaneEdit::End),
        _ => None,
    }
}

/// The lane's display text with the cursor mark inserted (task 110): the
/// composer draws `▌ you: {…▌…}`, and the mark is where the user's cursor is
/// — the lane is a real editor, so the mark must be honest.
#[must_use]
pub(crate) fn lane_display(buffer: &str, cursor: usize) -> String {
    if buffer.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (index, ch) in buffer.chars().enumerate() {
        if index == cursor {
            out.push(LANE_CURSOR);
        }
        out.push(ch);
    }
    if cursor >= buffer.chars().count() {
        out.push(LANE_CURSOR);
    }
    out
}

/// The lane's cursor mark (U+258C, the half block every terminal has): the
/// same glyph the AI-mode editor's prompt uses for the same purpose.
pub(crate) const LANE_CURSOR: char = '▌';
