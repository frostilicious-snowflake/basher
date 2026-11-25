//! The turn-transcript renderers (task 149): the agent-event to transcript
//! reducer, the transcript head and its width-aware composer, the ANSI/width
//! helpers, the approval/gate lines and the panel head. The whole module is
//! `App`-free; only the transcript state types cross in.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::agent::{AgentEvent, FinishReason};
use crate::theme;

use super::{
    lane_head_lines, line_chars, panel_prompt_style, ActiveTurn, ActivityEntry, CompactionNote,
    DescribeState, RunningCommand, TKind, TLine, APPROVAL_INDENT, HEAD_INDENT, MAX_ACTIVITY,
    SPINNER_FRAMES,
};

/// The visible marker a clipped tail carries, so a silent truncation can
/// never read as the whole answer (defect F).
pub(crate) fn truncated_marker() -> String {
    crate::i18n::t("app-truncated")
}

/// Drop the oldest tool steps so the transcript holds at most
/// [`MAX_ACTIVITY`] of them.
pub(crate) fn trim_activity(activity: &mut Vec<ActivityEntry>) {
    while activity.len() > MAX_ACTIVITY {
        activity.remove(0);
    }
}

/// Apply one agent event to the running turn's transcript state (the pure
/// core of the inline overlay and the end-of-turn commit).
///
/// A reasoning delta marks the turn as having reasoned (the `⏺ Reasoning…`
/// marker) and accumulates the streamed text (shown when the marker is
/// uncollapsed with Tab); a tool start pushes an activity entry; a tool
/// finish completes it (status); a notice is appended; content deltas extend
/// the answer — and the answer's block context (task 125), which is what lets
/// the live overlay's bounded window keep the styling of a construct that
/// opened above its cut. The context is fed here, on the delta, so the frame
/// never scans the answer (the performance budget is a hard constraint).
/// A compaction event (task 022) sets the compaction note. Approval and
/// `Finished` events are handled on the turn itself, not here.
// The turn's fields are passed separately so this pure core is unit-testable
// without an `App` (and without a PTY); the context is one more of them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_event_to_turn(
    answer: &mut String,
    context: &mut crate::ai::markdown::BlockContext,
    reasoning: &mut bool,
    reasoning_text: &mut String,
    activity: &mut Vec<ActivityEntry>,
    notes: &mut Vec<String>,
    compaction: &mut Option<CompactionNote>,
    event: AgentEvent,
) {
    match event {
        AgentEvent::ReasoningDelta(text) => {
            *reasoning = true;
            reasoning_text.push_str(&text);
        }
        AgentEvent::ContentDelta(text) => {
            context.feed(&text);
            answer.push_str(&text);
        }
        AgentEvent::ToolStarted {
            call_id, display, ..
        } => {
            activity.push(ActivityEntry {
                call_id,
                display,
                ok: None,
                auto: false,
                afk_auto: false,
            });
            trim_activity(activity);
        }
        AgentEvent::ToolFinished { call_id, ok, .. } => {
            // The most recent step with this call id (tool ids are run-unique,
            // so the first match would do too).
            if let Some(pos) = activity.iter().rposition(|e| e.call_id == call_id) {
                activity[pos].ok = Some(ok);
            }
        }
        AgentEvent::Notice(text) => {
            notes.push(text);
        }
        AgentEvent::Compacted {
            before,
            after,
            summary,
        } => {
            *compaction = Some(CompactionNote {
                before,
                after,
                summary,
                expanded: false,
            });
        }
        AgentEvent::ApprovalRequested { .. } | AgentEvent::Finished { .. } => {}
        // The UI action (task 084) is the turn's, not the transcript's: it is
        // recorded in `apply_turn_event` and applied in `end_turn`.
        AgentEvent::AppActionRequested { .. } => {}
        // A running command (task 111) is the turn's, not the transcript's:
        // it is recorded on the turn in `apply_turn_event`.
        AgentEvent::CommandStarted { .. } => {}
    }
}

/// The transcript's head lines, in display order: the user's prompt (if
/// non-empty), the reasoning marker (if any), one line per tool step, one
/// line per notice. When the step list is at its cap ([`MAX_ACTIVITY`]) a dim
/// `… (truncated)` marker leads the steps, so a shortened list is never
/// silent (task 106, defect F). The model's answer is rendered separately as
/// markdown (see [`crate::ai::markdown`]) and the error line comes after it
/// (see [`tail_line`]).
///
/// The lines are plain text at their natural width; the shared, width-aware
/// composer [`compose_turn_head`] is what wraps them to a surface's width
/// (DC-091).
///
/// `frame` is the turn's current spinner frame (task 105): while a step is
/// running, the *last* running step's leading glyph shows
/// `SPINNER_FRAMES[frame % 10]` instead of the static `>`, and the trailing
/// `…` mark stays — the glyph is the animation, the mark is the state.
/// `None` renders every glyph static: the commit path and the committed
/// panel turns pass it, so the scrollback never carries a stray spinner
/// frame (a step stopped mid-flight commits as `▸ …`, deterministic).
///
/// `running` (task 111, DC-094): the commands the turn started that are
/// still running. A step with a matching running command shows its process
/// id and elapsed time — `▸ ran: sleep 45 (pid 2026…-e2cdfd, 12s)` — so the
/// user sees what a stop will cancel.
#[must_use]
pub(crate) fn head_lines(
    prompt: &str,
    reasoning: bool,
    activity: &[ActivityEntry],
    notes: &[String],
    frame: Option<usize>,
    running: &[RunningCommand],
) -> Vec<TLine> {
    let mut lines = Vec::new();
    if !prompt.is_empty() {
        lines.push(TLine {
            text: format!("{} {prompt}", TKind::Prompt.glyph()),
            kind: TKind::Prompt,
        });
    }
    if reasoning {
        lines.push(TLine {
            text: format!(
                "{} {}",
                TKind::Reasoning.glyph(),
                crate::i18n::t("app-reasoning")
            ),
            kind: TKind::Reasoning,
        });
    }
    // Only the last running step animates (task 105): the head is
    // chronological, so two spinners would read as two running commands. An
    // earlier `ok: None` left behind by a bug still reads as running — its
    // static `>` glyph keeps the `…` mark — just without the spin.
    if activity.len() >= MAX_ACTIVITY {
        // The step list was capped ([`MAX_ACTIVITY`]): older steps were
        // dropped, so say so rather than showing a silently shortened list
        // (defect F).
        lines.push(TLine {
            text: format!("· {}", truncated_marker()),
            kind: TKind::Notice,
        });
    }
    let spinning = frame.and_then(|frame| {
        activity
            .iter()
            .rposition(|step| step.ok.is_none())
            .map(|idx| (idx, frame % SPINNER_FRAMES.len()))
    });
    for (idx, step) in activity.iter().enumerate() {
        let (mark, kind) = match step.ok {
            Some(true) => ("✓", TKind::ToolOk),
            Some(false) => ("✗", TKind::ToolFail),
            None => ("▸", TKind::ToolRun),
        };
        // One tag at most: the trust auto-approval wins the display slot
        // (it is the rarer, more noteworthy case).
        let auto_tag = if step.auto {
            auto_tag()
        } else if step.afk_auto {
            afk_tag()
        } else {
            String::new()
        };
        // The lane glyph leads the row (DC-111): the status once the step has
        // landed, the shared spinner frame while it is still in flight.
        let glyph = match spinning {
            Some((spin_idx, f)) if spin_idx == idx => SPINNER_FRAMES[f],
            _ => mark,
        };
        // A step with a running command shows its id and elapsed time
        // (task 111): the cancel target, in the line the user reads.
        let running_tag = running
            .iter()
            .find(|command| command.call_id == step.call_id)
            .map(|command| {
                format!(
                    " (pid {}, {}s)",
                    command.process_id,
                    command.started_at.elapsed().as_secs()
                )
            })
            .unwrap_or_default();
        lines.push(TLine {
            text: format!("{glyph} {}{auto_tag}{running_tag}", step.display),
            kind,
        });
    }
    for note in notes {
        lines.push(TLine {
            text: format!("· {note}"),
            kind: TKind::Notice,
        });
    }
    lines
}

/// Whether the turn's reasoning line should animate the spinner: true while
/// the turn has produced nothing visible yet — no streamed answer, no tool
/// step (running or finished), no pending approval, and not finished. The
/// moment any of those appears it has its own indicator, so the spinner stops.
#[must_use]
pub(crate) fn turn_spinner_pending(turn: &ActiveTurn) -> bool {
    turn.reason.is_none()
        && turn.answer.is_empty()
        && turn.approval_pending.is_none()
        && !turn.activity.iter().any(|step| step.ok.is_none())
}

/// Whether the turn is waiting on a running command (task 105): true while
/// at least one tool step is still in flight (`ok == None`). The two
/// spinner states are disjoint — `turn_spinner_pending` is *waiting on the
/// model* (nothing visible yet), this is *waiting on a command* (a step has
/// started and reads as alive). An unanswered approval is not "running"
/// (it waits for the user), so it counts as neither.
#[must_use]
pub(crate) fn turn_step_pending(turn: &ActiveTurn) -> bool {
    turn.approval_pending.is_none() && turn.activity.iter().any(|step| step.ok.is_none())
}

/// Whether the shared spinner clock should run for this turn (task 105):
/// while the reasoning line is animating *or* a command step is running.
/// One clock ([`SPINNER_TICK`]), two states — the mid-loop tick advances
/// `spinner_frame` and repaints while this holds, and the loop returns to
/// `POLL_TIMEOUT` (idle stays idle) the moment both are false.
#[must_use]
pub(crate) fn turn_spinner_running(turn: &ActiveTurn) -> bool {
    turn_spinner_pending(turn) || turn_step_pending(turn)
}

/// The animated reasoning marker line: `⏺ Reasoning <spinner frame>`. The
/// frame index cycles modulo [`SPINNER_FRAMES`].
#[must_use]
pub(crate) fn reasoning_head_line(frame: usize) -> TLine {
    TLine {
        text: format!(
            "{} {}",
            TKind::Reasoning.glyph(),
            crate::i18n::ta(
                "app-reasoning-2",
                &[(
                    "arg1",
                    format!("{}", SPINNER_FRAMES[frame % SPINNER_FRAMES.len()]),
                )],
            )
        ),
        kind: TKind::Reasoning,
    }
}

/// Greedy word-wrap `text` into lines of at most `width` display characters,
/// honoring explicit line breaks. Used for the uncollapsed reasoning stream
/// (Tab during a turn).
pub(crate) fn wrapped_reasoning_lines(text: &str, width: usize) -> Vec<String> {
    let max = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        let mut current_len = 0usize;
        for word in paragraph.split_whitespace() {
            let word_len = word.chars().count();
            if current_len > 0 && current_len + 1 + word_len > max {
                out.push(std::mem::take(&mut current));
                current_len = 0;
            }
            if current_len > 0 {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(word);
            current_len += word_len;
        }
        out.push(current);
    }
    out
}

/// Word-wrap one possibly ANSI-styled line into lines of at most `width`
/// visible characters, breaking at spaces. Escape sequences count as zero
/// width and are kept in place; a line that already fits is returned
/// unchanged (byte-exact). A word longer than the width overflows alone
/// (the VT hard-wraps it — nothing is lost).
pub(crate) fn wrap_ansi_line(line: &str, width: usize) -> Vec<String> {
    let max = width.max(1);
    if display_len(line) <= max {
        return vec![line.to_owned()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    let mut word = String::new();
    let mut word_len = 0usize;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            // An escape sequence is zero-width and never a word break: keep
            // it attached to the current word so its styling survives the
            // wrap. Only SGR/CSI and OSC-shaped sequences are produced by
            // the markdown renderer; anything else degrades to ESC + one
            // char, which is harmless in the VT stream.
            word.push(c);
            if let Some(seq) = consume_escape(&mut it) {
                word.push_str(&seq);
            }
            continue;
        }
        if c == ' ' || c == '\t' {
            flush_wrapped_word(
                &mut word,
                &mut word_len,
                &mut current,
                &mut current_len,
                &mut out,
                max,
            );
        } else {
            word.push(c);
            word_len += 1;
        }
    }
    flush_wrapped_word(
        &mut word,
        &mut word_len,
        &mut current,
        &mut current_len,
        &mut out,
        max,
    );
    out.push(current);
    out
}

/// Remove ANSI escape sequences while preserving non-ASCII text (the
/// `seam::strip_ansi` helper keeps ASCII bytes only, which would drop
/// non-ASCII prompt characters).
pub(crate) fn strip_ansi_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let _ = consume_escape(&mut it);
        } else {
            out.push(c);
        }
    }
    out
}

/// The visible character count of a line (ANSI escapes are zero-width,
/// non-ASCII characters count once — unlike `seam::strip_ansi`, which keeps
/// only ASCII bytes).
pub(crate) fn display_len(line: &str) -> usize {
    let mut n = 0usize;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let _ = consume_escape(&mut it);
        } else {
            n += 1;
        }
    }
    n
}

/// Consume one escape sequence (the leading ESC already consumed) and
/// return its text, or `None` at the end of the line. Handles CSI (`ESC [`,
/// up to a final byte `@`..=`~`), OSC (`ESC ]`, up to BEL or ST) and any
/// other one-character escape.
pub(crate) fn consume_escape(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut seq = String::new();
    match it.next()? {
        '[' => {
            seq.push('[');
            for f in it.by_ref() {
                seq.push(f);
                if ('@'..='~').contains(&f) {
                    break;
                }
            }
        }
        ']' => {
            seq.push(']');
            while let Some(f) = it.next() {
                seq.push(f);
                if f == '\x07' {
                    break;
                }
                if f == '\x1b' && it.peek() == Some(&'\\') {
                    seq.push('\\');
                    it.next();
                    break;
                }
            }
        }
        f => seq.push(f),
    }
    Some(seq)
}

/// Append the pending word to the current wrapped row, starting a new row
/// when it no longer fits (a single space joins words on a row).
pub(crate) fn flush_wrapped_word(
    word: &mut String,
    word_len: &mut usize,
    current: &mut String,
    current_len: &mut usize,
    out: &mut Vec<String>,
    max: usize,
) {
    if word.is_empty() {
        return;
    }
    if *current_len > 0 && *current_len + 1 + *word_len > max {
        out.push(std::mem::take(current));
        *current_len = 0;
    }
    if *current_len > 0 {
        current.push(' ');
        *current_len += 1;
    }
    current.push_str(word);
    *current_len += *word_len;
    word.clear();
    *word_len = 0;
}

/// The human-readable error message of a failed turn, if the reason is
/// [`FinishReason::Error`]. The pure derivation shared by the overlay and the
/// committed transcript, so both always agree on what the error line is.
#[must_use]
pub(crate) fn error_of(reason: Option<&FinishReason>) -> Option<&str> {
    match reason {
        Some(FinishReason::Error(message)) => Some(message.as_str()),
        _ => None,
    }
}

/// The last `n` raw lines of `text` (cut at a newline). Wrapping plain text
/// is line-independent, so the tail of the wrap equals the wrap of the tail —
/// bounding the per-frame cost of the uncollapsed reasoning view while the
/// streamed text grows.
#[must_use]
pub(crate) fn last_raw_lines(text: &str, n: usize) -> &str {
    let count = text.bytes().filter(|&b| b == b'\n').count();
    if count < n {
        return text;
    }
    // Skip past the first `count - n + 1` newlines: `n` lines remain.
    let skip = count - n + 1;
    let mut seen = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen == skip {
                return &text[i + 1..];
            }
        }
    }
    text
}

/// The transcript's tail line: the `✗ error: …` line of a failed turn (shown
/// after the model's answer), if any.
#[must_use]
pub(crate) fn tail_line(error: Option<&str>) -> Option<TLine> {
    error.map(|err| TLine {
        text: format!(
            "{} {}",
            TKind::Error.glyph(),
            crate::i18n::ta("app-error-err", &[("err", format!("{err}"))])
        ),
        kind: TKind::Error,
    })
}

/// The transcript's closing line for a user stop (task 086, DC-073): dim, so a
/// stopped answer is never mistaken for a finished one. Before this, a stop
/// left no trace at all — the owner read that as "the AI was aborted".
#[must_use]
pub(crate) fn stopped_line(reason: Option<&FinishReason>) -> Option<TLine> {
    matches!(reason, Some(FinishReason::Stopped)).then(|| TLine {
        text: format!(
            "{} {}",
            TKind::Notice.glyph(),
            crate::i18n::t("app-stopped")
        ),
        kind: TKind::Notice,
    })
}

/// The dim tag appended to a step that was auto-approved by a session trust
/// rule (task 021); the overlay renders it as its own dim span.
pub(crate) fn auto_tag() -> String {
    crate::i18n::t("app-auto-approved")
}

/// The dim tag appended to a read-only command auto-run by AFK mode
/// (task 025, DC-030); rendered like [`AUTO_TAG`].
pub(crate) fn afk_tag() -> String {
    crate::i18n::t("app-auto")
}

/// The prompt marker's AUTO prefix (task 109, DC-096): the `>` of the prompt
/// and lane lines is preceded by this, so a turn that runs without prompts is
/// unmistakable in the transcript itself. Deliberately the same glyph family
/// as [`AUTO_TAG`]'s `⚙` and the strip's `⚠`.
pub(crate) const GO_MARKER: &str = "⚡";

/// The dim style of the auto-approval tag (and the describe line).
#[must_use]
pub(crate) fn auto_tag_style() -> Style {
    Style::default()
        .fg(theme::ansi(8))
        .add_modifier(Modifier::DIM)
}

/// Render one transcript head line as an overlay line. A trailing
/// [`AUTO_TAG`] or [`AFK_TAG`] becomes its own dim span; everything else
/// keeps the line's base style.
#[must_use]
pub(crate) fn head_line_to_line(t: &TLine) -> Line<'static> {
    // A line carries at most one tag; the trust tag is checked first (it is
    // the longer of the two, so it can never be a suffix of the AFK one).
    let tag = t
        .text
        .rfind(&auto_tag())
        .map(|_| auto_tag())
        .or_else(|| t.text.rfind(&afk_tag()).map(|_| afk_tag()));
    let Some(tag) = tag else {
        return Line::styled(t.text.clone(), style_for(t.kind));
    };
    let pos = t.text.len() - tag.len();
    let (head, _) = t.text.split_at(pos);
    Line::from(vec![
        Span::styled(head.to_owned(), style_for(t.kind)),
        Span::styled(tag.to_owned(), auto_tag_style()),
    ])
}

/// The approval line's marker while the gate is answerable (DC-028).
pub(crate) fn approval_marker() -> String {
    crate::i18n::t("app-allow-y-n-d-a")
}

/// The approval line's marker while the gate is *deferred* (task 108,
/// DC-093): a program or a full-screen app owns the tty, so the prompt is
/// queued — the key set is never advertised where it cannot reach the gate.
pub(crate) fn approval_deferred_marker() -> String {
    crate::i18n::t("app-approval-waits-for-the-program-to-exit")
}

/// The inline approval prompt as styled spans (task 021): the reverse-video
/// base with the command's dangerous tokens (the [`crate::agent::is_destructive`]
/// set) in red.
///
/// `deferred` (task 108, DC-093) swaps the answerable marker for the queued
/// one and drops the reverse video: a prompt that cannot be answered must not
/// look like one that can.
#[must_use]
pub(crate) fn approval_line(command: &str, deferred: bool) -> Line<'static> {
    let base = if deferred {
        Style::default()
            .fg(theme::ansi(3))
            .add_modifier(Modifier::DIM)
    } else {
        Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED)
    };
    let danger = if deferred {
        base.bold()
    } else {
        Style::default()
            .fg(theme::ansi(1))
            .add_modifier(Modifier::REVERSED)
            .bold()
    };
    let dangers = crate::agent::danger_tokens(command);
    let marker = if deferred {
        approval_deferred_marker()
    } else {
        approval_marker()
    };
    let mut spans = vec![Span::styled(marker.to_owned(), base)];
    let mut rest = command;
    while !rest.is_empty() {
        let Some(token) = rest.split_whitespace().next() else {
            break;
        };
        let style = if dangers.iter().any(|d| d == token) {
            danger
        } else {
            base
        };
        spans.push(Span::styled(token.to_owned(), style));
        let after = &rest[token.len()..];
        let ws_len = after.chars().take_while(|c| c.is_whitespace()).count();
        if ws_len > 0 {
            spans.push(Span::styled(
                after.chars().take(ws_len).collect::<String>(),
                base,
            ));
            rest = &after[ws_len..];
        } else {
            rest = after;
        }
    }
    Line::from(spans)
}

// ---------------------------------------------------------------------------
// The shared, width-aware head composer (task 106, DC-091)
//
// One invariant holds the panel's rendering together: **every composed line
// fits its target width**. Before this, only the answer body was width-aware —
// every head line (`▌ {prompt}`, `▸ ran: {command}`, `· {note}`) and the
// approval line were emitted at natural width and painted by a `Paragraph`
// without `.wrap()`, so anything wider than the panel was silently clipped at
// the right edge. The worst case was the approval prompt: the command you were
// being asked to approve lost its tail.
//
// The fix is structural, not a call site at a time: `compose_turn_head` (the
// prompt, the reasoning marker, the steps, the notices) and
// `compose_gate_lines` (the describe row and the approval line) are the *one*
// composer the inline overlay, the side panel and the commit path share, and
// they wrap every line with a hanging indent under its marker. Head content is
// never elided — the owner's decision was wrapping, not ellipsis — so the
// approval command is fully readable however long it is. A `debug_assert!` in
// the compose path checks the invariant for every line.
// ---------------------------------------------------------------------------

/// The display-cell width of one character (East-Asian wide characters and
/// emoji take two cells, combining marks zero) — the unit every width check
/// and the panel's selection use (DC-091).
#[must_use]
pub(crate) fn cell_width(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// The display-cell width of a plain string.
#[must_use]
pub(crate) fn str_cells(text: &str) -> usize {
    text.chars().map(cell_width).sum()
}

/// The display-cell width of a transcript line (all its spans, in order).
#[must_use]
pub(crate) fn line_display_width(line: &Line<'_>) -> usize {
    line_chars(line).map(cell_width).sum()
}

/// A composed line's plain text (all its spans, in order) — the commit path's
/// view of a head line.
#[must_use]
pub(crate) fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// Render one composed line to the SGR bytes the VT understands (DC-111) —
/// the commit path's copy of the overlay's styling, so the scrollback carries
/// the same lanes the live transcript drew.
///
/// Each span opens its own SGR and the line's spans each close with a reset,
/// so a lane's colour can never leak into the next one.
#[must_use]
pub(crate) fn line_to_ansi(line: &Line<'_>) -> String {
    let mut out = String::new();
    for span in &line.spans {
        out.push_str(&sgr_for_style(span.style));
        out.push_str(&span.content);
        out.push_str("\x1b[0m");
    }
    out
}

/// The SGR sequence a ratatui `Style` opens with, or `""` for a default style.
/// Theme colours are emitted as truecolor: the grid maps the same palette back,
/// so the committed line and the overlay agree exactly.
fn sgr_for_style(style: Style) -> String {
    let mut codes: Vec<String> = Vec::new();
    match style.fg {
        Some(ratatui::style::Color::Rgb(r, g, b)) => codes.push(format!("38;2;{r};{g};{b}")),
        Some(ratatui::style::Color::Indexed(index)) => {
            let (r, g, b) = theme::ansi_rgb(usize::from(index));
            codes.push(format!("38;2;{r};{g};{b}"));
        }
        _ => {}
    }
    if style.add_modifier.contains(Modifier::BOLD) {
        codes.push("1".to_owned());
    }
    if style.add_modifier.contains(Modifier::DIM) {
        codes.push("2".to_owned());
    }
    if style.add_modifier.contains(Modifier::ITALIC) {
        codes.push("3".to_owned());
    }
    if style.add_modifier.contains(Modifier::UNDERLINED) {
        codes.push("4".to_owned());
    }
    if style.add_modifier.contains(Modifier::REVERSED) {
        codes.push("7".to_owned());
    }
    if codes.is_empty() {
        String::new()
    } else {
        format!("\x1b[{}m", codes.join(";"))
    }
}

/// Group per-cell `(char, style)` runs into spans, merging neighbours with an
/// equal style so a wrap does not fragment a styled run per character.
#[must_use]
pub(crate) fn cells_to_spans(cells: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in cells {
        match spans.last_mut() {
            Some(last) if last.style == *style => last.content.to_mut().push(*ch),
            _ => spans.push(Span::styled(ch.to_string(), *style)),
        }
    }
    spans
}

/// Wrap one composed head/gate line to `width` display cells with a hanging
/// indent (DC-091): the line's first `indent` cells (its marker) stay on the
/// first row and every continuation row is prefixed with `indent` spaces, so
/// the text aligns under the marker and **no cell is ever elided**. Words
/// break at spaces; a word longer than a row is hard-broken. The marker cells
/// keep their own style, so the approval line keeps its reverse-video base and
/// its red danger tokens.
#[must_use]
pub(crate) fn wrap_head_line(
    line: Line<'static>,
    indent: usize,
    width: usize,
) -> Vec<Line<'static>> {
    let width = width.max(1);
    // Reserve at least two cells for the body on every row: a hanging indent
    // wider than that leaves no room for a two-cell glyph, which cannot be
    // split across rows.
    let indent = indent.min(width.saturating_sub(2));
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|span| {
            let style = span.style;
            span.content.chars().map(move |ch| (ch, style))
        })
        .collect();
    let split = indent.min(cells.len());
    let (marker, body) = cells.split_at(split);
    let body_width = width - indent;
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut row: Vec<(char, Style)> = Vec::new();
    let mut row_width = 0usize;
    let mut index = 0usize;
    while index < body.len() {
        let mut spaces = 0usize;
        while index < body.len() && body[index].0 == ' ' {
            spaces += 1;
            index += 1;
        }
        let start = index;
        while index < body.len() && body[index].0 != ' ' {
            index += 1;
        }
        let word = &body[start..index];
        if word.is_empty() {
            // A trailing run of spaces: layout, not content — dropped.
            break;
        }
        let word_width: usize = word.iter().map(|(ch, _)| cell_width(*ch)).sum();
        if row_width > 0 && row_width + spaces + word_width > body_width {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        if row_width > 0 {
            for _ in 0..spaces {
                if row_width >= body_width {
                    break;
                }
                row.push((' ', Style::default()));
                row_width += 1;
            }
        }
        for (ch, style) in word {
            let w = cell_width(*ch);
            if row_width > 0 && row_width + w > body_width {
                rows.push(std::mem::take(&mut row));
                row_width = 0;
            }
            row.push((*ch, *style));
            row_width += w;
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, cells)| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if i == 0 {
                spans.extend(cells_to_spans(marker));
            } else if indent > 0 {
                spans.push(Span::raw(" ".repeat(indent)));
            }
            spans.extend(cells_to_spans(&cells));
            Line::from(spans)
        })
        .collect()
}

/// The dim style of a lane's rail (DC-111): the gutter of every row that is
/// not a lane's own first row. Defined by the theme, shared with the answer's
/// rail so the two agree.
#[must_use]
pub(crate) fn rail_style() -> Style {
    theme::rail_style()
}

/// The rail `HEAD_INDENT` cells wide that opens a lane's continuation row or
/// an already-wrapped stream line (DC-111).
#[must_use]
pub(crate) fn rail_prefix(kind: TKind) -> String {
    let mut text = String::from(kind.continuation());
    for _ in 1..HEAD_INDENT {
        text.push(' ');
    }
    text
}

/// One plain line behind a lane's rail (DC-111) — a stream whose marker was
/// already printed on the row above it.
#[must_use]
pub(crate) fn rail_line(text: String, kind: TKind) -> Line<'static> {
    Line::from(vec![
        Span::styled(rail_prefix(kind), rail_style()),
        Span::styled(text, style_for(kind)),
    ])
}

/// Give a wrapped lane line's continuation rows the lane rail (DC-111): the
/// rows after the first drop their leading spaces for the lane's continuation
/// glyph, so a lane that spans rows reads as one column instead of a ragged
/// block. The first row keeps the marker `wrap_head_line` produced (the lane's
/// own glyph, in the lane's own style).
#[must_use]
pub(crate) fn rail_rows(mut rows: Vec<Line<'static>>, kind: TKind) -> Vec<Line<'static>> {
    for row in rows.iter_mut().skip(1) {
        let Some(first) = row.spans.first_mut() else {
            continue;
        };
        // `wrap_head_line` opens every continuation row with its indent as a
        // single run of spaces; anything else is content and stays untouched.
        let width = first.content.chars().count();
        if width == 0 || !first.content.chars().all(|c| c == ' ') {
            continue;
        }
        first.content = rail_prefix(kind).into();
        first.style = rail_style();
    }
    rows
}

/// Wrap one head line at the shared indent and rail its continuation rows
/// (DC-111) — the shape every transcript line in the overlay, the panel and
/// the commit path shares.
#[must_use]
pub(crate) fn wrap_lane_line(line: Line<'static>, kind: TKind, width: usize) -> Vec<Line<'static>> {
    rail_rows(wrap_head_line(line, HEAD_INDENT, width), kind)
}

/// The render-relevant head of a live or committed turn, fed to the one
/// shared composer (DC-091) so the inline overlay, the side panel and the
/// commit path cannot drift (DC-045/DC-019).
pub(crate) struct TurnHead<'a> {
    /// The user's prompt (`""` when there is none).
    pub(crate) prompt: &'a str,
    /// Whether the turn produced reasoning (the `⏺ Reasoning…` marker).
    pub(crate) reasoning: bool,
    /// The tool steps, in event order.
    pub(crate) activity: &'a [ActivityEntry],
    /// The inline loop notices.
    pub(crate) notes: &'a [String],
    /// The live turn's spinner frame (task 105); `None` renders every glyph
    /// static (the commit path and the committed panel turns).
    pub(crate) frame: Option<usize>,
    /// Whether the marker shows its spinner (the turn has produced nothing
    /// visible yet).
    pub(crate) spinner_pending: bool,
    /// The streamed reasoning to show, already cut to the caller's tail bound
    /// (`""` when the marker is collapsed).
    pub(crate) reasoning_stream: &'a str,
    /// The commands the turn started that are still running (task 111,
    /// DC-094): their steps show `(pid …, …s)`. Empty on the commit path —
    /// by then every command has finished, been killed, or been reported.
    pub(crate) running: &'a [RunningCommand],
    /// The human lane's live line, already display-composed (the cursor mark
    /// included), or `""` when the lane is empty (task 110, DC-095). It is
    /// painted directly under the prompt — the user's own words, wrapping
    /// rather than eliding (requirement 9).
    pub(crate) lane: &'a str,
    /// The queued assistant lines, in order (task 110): one `│ queued: …`
    /// row each, directly under the lane.
    pub(crate) queued: &'a [String],
    /// AUTO is on (task 109, DC-096): the prompt's `>` marker and the lane's
    /// `you:` marker become the loud `⚡` form, so a turn that is running
    /// without prompts is unmistakable in the transcript itself.
    pub(crate) go: bool,
}

impl<'a> TurnHead<'a> {
    /// A static head with no reasoning stream — the commit path and the
    /// committed panel turns (deterministic, no spinner frame).
    pub(crate) fn static_head(
        prompt: &'a str,
        reasoning: bool,
        activity: &'a [ActivityEntry],
        notes: &'a [String],
    ) -> Self {
        Self {
            prompt,
            reasoning,
            activity,
            notes,
            frame: None,
            spinner_pending: false,
            reasoning_stream: "",
            running: &[],
            // The commit path never carries the lane (task 110, DC-095): the
            // lane's text stays in the lane, and the committed transcript is
            // exactly what it was before the lane existed (requirement 7).
            lane: "",
            queued: &[],
            // The commit path never carries AUTO (task 109, DC-096): the
            // committed transcript is exactly what it was before the mode
            // existed, byte for byte.
            go: false,
        }
    }
}

/// The one width-aware head composer (DC-091): the turn's head lines — the
/// prompt, the reasoning marker (with its uncollapsed stream), the tool steps
/// and the notices — wrapped to `width` with a hanging indent under each
/// marker. Returns the lines and the row of the live `⏺ Reasoning…` marker
/// within them (the click target, DC-060).
#[must_use]
pub(crate) fn compose_turn_head(
    width: usize,
    head: &TurnHead<'_>,
) -> (Vec<Line<'static>>, Option<usize>) {
    let mut tl = head_lines(
        head.prompt,
        head.reasoning,
        head.activity,
        head.notes,
        head.frame,
        head.running,
    );
    // The human lane (task 110, DC-095): the user's own live line and the
    // queued prompts ride directly under the prompt, so the transcript reads
    // `▌ you: git status▌` where the user is typing. Spliced *before* the
    // marker arithmetic below, so the reasoning row stays correct.
    if !head.lane.is_empty() || !head.queued.is_empty() {
        let at = usize::from(tl.first().is_some_and(|line| line.kind == TKind::Prompt));
        tl.splice(at..at, lane_head_lines(head.lane, head.queued, head.go));
    }
    // AUTO (task 109, DC-096): the prompt marker changes while the mode is
    // on, so a turn running with no prompts says so on its own first line —
    // in the live overlay, in the side panel, and in the transcript the user
    // scrolls back through. The glyph rides *after* the two-character `▌ `
    // marker, because the wrapper splits the marker off by character count
    // (a wide glyph in the marker itself would break the fit invariant).
    if head.go {
        if let Some(line) = tl.first_mut() {
            if line.kind == TKind::Prompt {
                let lead = format!("{} ", TKind::Prompt.glyph());
                if let Some(rest) = line.text.strip_prefix(&lead) {
                    line.text = format!("{lead}{GO_MARKER} {rest}");
                }
            }
        }
    }
    let marker_pos = tl.iter().position(|l| l.kind == TKind::Reasoning);
    if let Some(marker) = tl.iter_mut().find(|l| l.kind == TKind::Reasoning) {
        if head.spinner_pending {
            *marker = reasoning_head_line(head.frame.unwrap_or(0));
        }
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut marker_row: Option<usize> = None;
    for (i, t) in tl.iter().enumerate() {
        if Some(i) == marker_pos {
            marker_row = Some(out.len());
        }
        out.extend(wrap_lane_line(head_line_to_line(t), t.kind, width));
    }
    // The uncollapsed reasoning stream rides directly below its marker, behind
    // the same rail (DC-111).
    if let Some(row) = marker_row {
        if !head.reasoning_stream.is_empty() {
            let wrapped: Vec<Line<'static>> =
                wrapped_reasoning_lines(head.reasoning_stream, width.saturating_sub(HEAD_INDENT))
                    .into_iter()
                    .map(|text| rail_line(text, TKind::Reasoning))
                    .collect();
            out.splice(row + 1..row + 1, wrapped);
        }
    }
    debug_assert_fit(width, "head", &out);
    (out, marker_row)
}

/// The shared approval-gate rows (DC-091): the describe row (`┆ describing…`
/// or the ready text) and the `allow? [y/N/d/a] {command}` line, both wrapped
/// with the hanging indent so the command being approved is fully readable —
/// the card's acceptance case. One composer for the overlay and the panel.
#[must_use]
pub(crate) fn compose_gate_lines(
    width: usize,
    approval: &str,
    describe: &DescribeState,
    deferred: bool,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    match describe {
        DescribeState::Pending => out.extend(wrap_head_line(
            Line::styled(
                crate::i18n::t("app-describing").to_owned(),
                auto_tag_style(),
            ),
            HEAD_INDENT,
            width,
        )),
        DescribeState::Ready(text) => out.extend(wrap_head_line(
            Line::styled(format!("┆ {text}"), auto_tag_style()),
            HEAD_INDENT,
            width,
        )),
        DescribeState::Idle => {}
    }
    out.extend(wrap_head_line(
        approval_line(approval, deferred),
        APPROVAL_INDENT,
        width,
    ));
    debug_assert_fit(width, "gate", &out);
    out
}

/// The debug-only guard of the render invariant (DC-091): every composed line
/// fits its target width, so `paint_panel`'s `Paragraph` (which never wraps)
/// can never clip. Compiled out of release builds.
pub(crate) fn debug_assert_fit(width: usize, what: &str, lines: &[Line<'_>]) {
    // A content width below two cells cannot hold a two-cell glyph at all
    // (and cannot be split), so the check has nothing to say there.
    if width < 2 {
        return;
    }
    debug_assert!(
        lines.iter().all(|line| line_display_width(line) <= width),
        "{what} line exceeds {width} cells: {:?}",
        lines.iter().map(line_text).find(|t| str_cells(t) > width)
    );
}

/// `text` shortened to at most `width` display cells, ending in a visible `…`
/// when anything was dropped — a truncation is never silent (defect C).
#[must_use]
pub(crate) fn truncate_with_marker(text: &str, width: usize) -> String {
    if str_cells(text) <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = cell_width(ch);
        if used + w + 1 > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// A count abbreviated for a narrow header (`1234` → `1.2k`), so the context
/// label keeps its meaning instead of being clipped (defect C).
#[must_use]
pub(crate) fn compact_count(n: usize) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 10_000 {
        let tenths = n / 100;
        return format!("{}.{}k", tenths / 10, tenths % 10);
    }
    format!("{}k", (n + 500) / 1_000)
}

/// The panel's context label (`screen: N lines`) shortened to fit `budget`
/// cells: the full form, then without `lines`, then with an abbreviated count
/// (`screen: 1.2k`), then a truncated form with a visible `…`. An empty string
/// means there was no room for a label at all (defect C).
#[must_use]
pub(crate) fn context_label_for(screen_lines: usize, budget: usize) -> String {
    if screen_lines == 0 {
        return truncate_with_marker(&crate::i18n::t("app-no-screen"), budget);
    }
    let candidates = [
        crate::i18n::ta(
            "app-screen-screen-lines-lines",
            &[("screen_lines", format!("{screen_lines}"))],
        ),
        crate::i18n::ta(
            "app-screen-screen-lines",
            &[("screen_lines", format!("{screen_lines}"))],
        ),
        crate::i18n::ta(
            "app-screen",
            &[("arg1", format!("{}", compact_count(screen_lines)))],
        ),
    ];
    for candidate in &candidates {
        if str_cells(candidate) <= budget {
            return candidate.clone();
        }
    }
    truncate_with_marker(&candidates[2], budget)
}

/// The panel's header row at `width` (defect C, DC-091): the title is never
/// dropped — the context label is shortened to fit, and dropped when there is
/// no room — so the header never wraps and the title never loses meaning. When
/// the transcript has grown below a scrolled-back viewport, a `↓ new`
/// affordance is appended (defect G) and the label yields the cells to it.
#[must_use]
pub(crate) fn compose_panel_header(
    width: usize,
    app_mode: bool,
    screen_lines: usize,
    new_below: bool,
    title_style: Style,
    label_style: Style,
) -> Line<'static> {
    let title = if app_mode {
        crate::i18n::t("app-ai-app-mode")
    } else {
        crate::i18n::t("app-ai-side-panel")
    };
    let title_cells = str_cells(&title);
    if width <= title_cells {
        return Line::styled(truncate_with_marker(&title, width), title_style);
    }
    // Two cells separate the title from whatever follows.
    let mut rest = width.saturating_sub(title_cells).saturating_sub(2);
    let tail = new_below && rest >= 7;
    if tail {
        rest -= 7; // "  ↓ new"
    }
    let label = context_label_for(screen_lines, rest);
    let mut spans: Vec<Span<'static>> = vec![Span::styled(title.to_owned(), title_style)];
    if !label.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(label, label_style));
    }
    if tail {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(crate::i18n::t("app-new"), label_style));
    }
    Line::from(spans)
}

/// The panel's empty-state hints (defect I): the three things a fresh panel
/// cannot teach by itself — `Esc` returns to the app, the wheel or the arrows
/// scroll the transcript, and the panel's own chord closes it. The chord text
/// comes from the platform policy (DC-078), never a hardcoded key.
#[must_use]
pub(crate) fn empty_state_lines() -> [String; 3] {
    [
        crate::i18n::t("app-ask-about-what-is-on-screen").to_owned(),
        crate::i18n::t("app-esc-returns-to-the-app-wheel-or").to_owned(),
        crate::i18n::ta(
            "app-shift-wheel-over-an-app-scrolls-too",
            &[("arg1", format!("{}", crate::input::Chord::Panel.label()))],
        ),
    ]
}

/// The overlay style for a transcript line (theme colors, no background
/// blocks).
#[must_use]
pub(crate) fn style_for(kind: TKind) -> Style {
    match kind {
        // The prompt line shares the panel's prompt style, so the inline and
        // panel transcripts render the user's words identically (DC-045).
        TKind::Prompt => panel_prompt_style(),
        TKind::Reasoning => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::ToolOk => Style::default().fg(theme::ansi(2)),
        TKind::ToolFail => Style::default().fg(theme::ansi(1)),
        TKind::ToolRun => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::Notice => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        // The lane is the user's live line (`▌ you: …`): loud bold red, so it
        // can never be glanced over while the agent is still working — it is
        // the one row the user has to see to know their words landed. The
        // color is the theme's alert red (tuned per palette for contrast),
        // never a raw ANSI red that could vanish into a dark background.
        TKind::Lane => Style::default()
            .fg(theme::alert())
            .add_modifier(Modifier::BOLD),
        // A queued line is the user's words waiting their turn: dim, so the
        // live lane stays the brightest of the two.
        TKind::Queue => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::Error => Style::default().fg(theme::ansi(1)),
        TKind::Approval => Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED),
    }
}

/// The terminal reason to synthesize when the agent thread died without
/// delivering a `Finished` event, or `None` when the thread is still alive
/// (or the turn already has a reason). A dead thread would otherwise wedge
/// the turn forever: the panel keeps owning the keyboard with no way out
/// (task 010).
#[must_use]
pub(crate) fn death_reason(thread_finished: bool, has_reason: bool) -> Option<FinishReason> {
    (thread_finished && !has_reason).then(|| {
        FinishReason::Error(
            crate::i18n::t("app-the-agent-thread-died-before-finishing-the").to_owned(),
        )
    })
}
