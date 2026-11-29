//! Grid → typed-line recovery (DC-064, DC-083, DC-092).
//!
//! When the shell line mirror is `Stale`, Basher reconstructs the typed line
//! from the rendered grid.

use std::time::Instant;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;

use crate::input::editor::char_width;
use crate::terminal::state::TerminalState;

/// The prompt-capture stability gate.
///
/// The shell prompt is captured from the grid's cursor row on every draw, in
/// **every** mode (task 159, DC-112) — it is the anchor a later `Stale` Enter
/// reads the typed line back with, not just the AI-mode row's prefix.
/// Around a turn commit the shell redraws its prompt, and on a slow link a
/// draw can land mid-redraw: the captured row then carries an erased cell
/// (`khas hayar@host:~ $`). Two rules keep that out of the settled prompt:
/// a capture is plausible only when the grid cursor sits at the trimmed
/// row's end (a partially redrawn row has old text beyond the cursor), and
/// only an identical capture at the same cursor column on two consecutive
/// draws is promoted. The caller also freezes the capture for a short window
/// right after a commit, when the redraw is known to be in flight.
#[derive(Debug, Default)]
pub(crate) struct PromptCapture {
    /// The trusted prompt text.
    pub(crate) settled: String,
    /// The last observed capture `(text, cursor column)`, awaiting a second
    /// identical observation.
    candidate: Option<(String, usize)>,
    /// When the current candidate was first observed (the settle deadline
    /// clock); `None` while settled or paused.
    pub(crate) since: Option<Instant>,
}

impl PromptCapture {
    /// Observe one draw's capture; returns `true` while another draw is
    /// needed to settle (the caller keeps redrawing).
    ///
    /// `text` is the trimmed prompt row, `column` the grid cursor's column.
    /// A frozen observation (the post-commit redraw window) and an empty
    /// capture never change the settled prompt.
    pub(crate) fn observe(&mut self, text: &str, column: usize, frozen: bool) -> bool {
        if frozen {
            self.pause();
            return false;
        }
        if text.is_empty() {
            return self.settling();
        }
        let capture = (text.to_owned(), column);
        let plausible = prompt_capture_plausible(text, column);
        let repeated = self.candidate.as_ref() == Some(&capture);
        let expired = self
            .since
            .is_some_and(|since| since.elapsed() >= super::PROMPT_SETTLE_LIMIT);
        if (repeated && plausible) || expired {
            self.settled = text.to_owned();
            self.candidate = Some(capture);
            self.since = None;
            return false;
        }
        if !repeated {
            self.since = Some(Instant::now());
        }
        self.candidate = Some(capture);
        true
    }

    /// Whether a candidate is waiting for its confirming draw.
    pub(crate) fn settling(&self) -> bool {
        self.since.is_some()
    }

    /// Drop an unconfirmed candidate (the row is not being painted, or the
    /// capture is frozen). The last settled prompt is kept.
    pub(crate) fn pause(&mut self) {
        self.candidate = None;
        self.since = None;
    }
}

/// The stale-line settle gate (card 155, BR-020): [`PromptCapture`]'s shape,
/// applied to the line read back at a `Stale` Enter whose first grid read came
/// back empty.
///
/// A burst of input (a lagging link, scripted keys, a fast typeahead) can
/// outrun the shell's echo: Basher forwards the whole line and its Enter before
/// the shell has painted the echo, so the grid read is empty even though the
/// owner typed a line. Rather than ask at once (the spurious confirmation
/// BR-020 reports), the caller re-reads the grid over a short, bounded window
/// and routes the line once a non-empty read **repeats** — a repeat means the
/// echo has finished, so a half-painted line is never taken for the whole.
/// Past the window the caller raises the `Unsure` gate (card 128), which shows
/// `mirrored`, the best-known text.
#[derive(Debug)]
pub(crate) struct PendingStale {
    /// The mirror's best-known text — what the `Unsure` gate shows if the
    /// settle fails.
    pub(crate) mirrored: String,
    /// The withheld Enter, handed to the shell on decline (or written when the
    /// settled line turns out to be a command).
    pub(crate) enter: Vec<u8>,
    /// The previous non-empty read, awaiting a confirming one.
    candidate: Option<String>,
    /// When the wait began (the settle deadline clock).
    since: Instant,
}

impl PendingStale {
    /// Begin settling a stale line whose first grid read was empty.
    pub(crate) fn new(mirrored: String, enter: Vec<u8>) -> Self {
        Self {
            mirrored,
            enter,
            candidate: None,
            since: Instant::now(),
        }
    }

    /// Observe one grid read; returns `Some(settled)` the first time a
    /// non-empty read repeats (the echo has finished). An empty read never
    /// settles.
    pub(crate) fn observe(&mut self, text: &str) -> Option<String> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if self.candidate.as_deref() == Some(text) {
            return Some(text.to_owned());
        }
        self.candidate = Some(text.to_owned());
        None
    }

    /// Whether the settle window has expired (the `Unsure` gate fires).
    pub(crate) fn expired(&self) -> bool {
        self.since.elapsed() >= super::STALE_SETTLE_LIMIT
    }
}

/// Whether a captured prompt row lines up with the grid cursor: the cursor
/// sits at or after the prompt's **display** end.
///
/// Display width (not char count) is the comparison that matters: a wide glyph
/// is two cells, so a char count would report a prompt as ending left of the
/// cursor. And a prompt may end in any number of trailing spaces, which
/// `trim_end` removed from `text` but which still sit before the cursor — so
/// the test is `column >= width`, not an exact match. A partial redraw with
/// old text *beyond* the cursor still fails (the cursor is left of the trimmed
/// end), which is the case this guard exists for.
pub(crate) fn prompt_capture_plausible(text: &str, column: usize) -> bool {
    let width: usize = text.chars().map(char_width).sum();
    column >= width
}

/// Whether a draw should observe the shell's prompt row (task 159, DC-112):
/// the capture is due exactly when the shell is at its prompt with nothing
/// typed — the line mirror is armed and its line is empty. Everywhere else
/// the capture is paused (the last settled prompt is kept), so a row showing a
/// half-typed line, a running command or a full-screen app never becomes the
/// anchor.
///
/// Kept pure (no terminal, no `App`) so the rule is testable on its own.
#[must_use]
pub(crate) fn prompt_capture_due(armed: bool, line_is_empty: bool) -> bool {
    armed && line_is_empty
}

/// A line read back off the terminal grid at a stale Enter (task 107,
/// DC-092).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveredLine {
    /// The recovered line: the grid rows from the prompt anchor to the cursor,
    /// prompt prefix stripped, wrapped rows joined. Empty when nothing could
    /// be recovered.
    pub(crate) text: String,
    /// Whether a prompt anchor was found at all.
    pub(crate) anchor_found: bool,
    /// Whether the anchor came from the settled prompt text (`true`) or from
    /// the shell-prompt-character fallback (`false`).
    pub(crate) settled_anchor: bool,
}

/// Read the line the shell is about to run off the terminal grid (task 107,
/// DC-092).
///
/// The grid is the ground truth at a `Stale` Enter: the shell echoed the typed
/// line there, so the rows from the prompt anchor down to the cursor — joined
/// in wrap order, prompt prefix stripped, taken up to the cursor — are the
/// line bash is about to execute. The anchor is the settled prompt captured in
/// every mode (task 159, DC-112) when it is known, otherwise the nearest row at
/// or above the cursor that both carries a shell-prompt marker (`$`, `%`, `>`,
/// `#`) and begins the logical line (task 129) — a wrapped continuation row is
/// never a prompt row.
///
/// Nothing here is authoritative when the anchor cannot be found: the caller
/// must ask rather than forward (`anchor_found == false`, or an empty `text`).
pub(crate) fn recover_line_from_grid(
    state: &mut TerminalState,
    settled_prompt: &str,
) -> RecoveredLine {
    let term = state.term();
    let offset = term.grid().display_offset();
    let term_width = term.grid().columns();
    // `input_needs_wrap` is readline's wrap-pending bit: with it set the
    // cursor sits *on* the last printed cell of the row (the next char wraps),
    // so that cell is part of the line.
    let wrap_pending = term.grid().cursor.input_needs_wrap;
    let content = term.renderable_content();
    let cursor_point = content.cursor.point;
    let cursor_row = alacritty_terminal::term::point_to_viewport(offset, cursor_point)
        .map(|viewport| viewport.line)
        .unwrap_or(0);
    let cursor_col = cursor_point.column.0;
    // Build every viewport row as `(cell column, char)` pairs, skipping
    // wide-char spacer cells (a spacer would shift the column mapping).
    let mut rows: Vec<Vec<(usize, char)>> = Vec::new();
    for indexed in content.display_iter {
        if indexed.cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        if let Some(viewport) = alacritty_terminal::term::point_to_viewport(offset, indexed.point) {
            while rows.len() <= viewport.line {
                rows.push(Vec::new());
            }
            rows[viewport.line].push((indexed.point.column.0, indexed.cell.c));
        }
    }
    if rows.is_empty() {
        return RecoveredLine {
            text: String::new(),
            anchor_found: false,
            settled_anchor: false,
        };
    }
    let cursor_row = cursor_row.min(rows.len() - 1);
    let row_text = |row: &[(usize, char)]| -> String { row.iter().map(|(_, c)| *c).collect() };
    // Primary anchor: the settled prompt text, at the start of some row.
    let settled = settled_prompt.trim_end();
    let mut anchor: Option<(usize, usize, bool)> = None;
    if !settled.is_empty() {
        for r in (0..=cursor_row).rev() {
            let row = row_text(&rows[r]);
            let trimmed = row.trim_start();
            let indent = row.chars().count() - trimmed.chars().count();
            if trimmed.starts_with(settled) {
                anchor = Some((r, indent + settled.chars().count(), true));
                break;
            }
        }
    }
    // Fallback anchor: the nearest row at or above the cursor that carries a
    // shell prompt marker, provided that row *begins* the logical line (task
    // 129): a wrapped continuation row whose typed text contains a `$ `/`% `/
    // `> `/`# ` sequence must not mis-anchor and drop the head of the line.
    if anchor.is_none() {
        for r in (0..=cursor_row).rev() {
            let prev = r.checked_sub(1).map(|p| row_text(&rows[p]));
            if let Some(prefix) =
                prompt_anchor_prefix(&row_text(&rows[r]), prev.as_deref(), term_width)
            {
                anchor = Some((r, prefix, false));
                break;
            }
        }
    }
    let Some((anchor_row, prefix_chars, settled_anchor)) = anchor else {
        return RecoveredLine {
            text: String::new(),
            anchor_found: false,
            settled_anchor: false,
        };
    };
    // Join the rows from the anchor to the cursor, stopping at the cursor's
    // own cell on the last row.
    let mut joined: Vec<char> = Vec::new();
    for r in anchor_row..=cursor_row {
        for (col, c) in &rows[r] {
            if r == cursor_row && (*col > cursor_col || (*col == cursor_col && !wrap_pending)) {
                break;
            }
            joined.push(*c);
        }
    }
    let text: String = joined.into_iter().skip(prefix_chars).collect();
    RecoveredLine {
        text: text.trim().to_owned(),
        anchor_found: true,
        settled_anchor,
    }
}

/// The char index just past the shell prompt's marker in `row`, when `row`
/// carries a prompt (task 107): the first `$`, `%`, `>` or `#` that ends the
/// trimmed row or is followed by a space. `None` when there is no such marker
/// (the row is not a prompt row).
pub(crate) fn prompt_prefix_len(row: &str) -> Option<usize> {
    let chars: Vec<char> = row.chars().collect();
    let trimmed_len = row.trim_end().chars().count();
    for (i, c) in chars.iter().enumerate() {
        if !matches!(c, '$' | '%' | '>' | '#') {
            continue;
        }
        let at_end = i + 1 == trimmed_len;
        let followed_by_space = chars.get(i + 1).is_some_and(|next| *next == ' ');
        if at_end || followed_by_space {
            return Some(i + 1);
        }
    }
    None
}

/// Whether a grid row's visible content reaches the terminal's last column: the
/// terminal only auto-wraps a row once it is full, so a row that fills the
/// width is continued on the next one.
fn row_fills_width(row: &str, width: usize) -> bool {
    row.trim_end().chars().map(char_width).sum::<usize>() >= width
}

/// The char index just past a shell-prompt marker on `row`, when `row`
/// plausibly **begins** a fresh prompt line (task 129, DC-092).
///
/// The nearest row above the cursor that merely *contains* a `$ `/`% `/`> `/`# `
/// sequence is not necessarily the prompt: a wrapped continuation row can hold
/// one inside typed text (the report's `echo "$ x"`), and anchoring there drops
/// the head of the line. A continuation row is one whose row above filled the
/// terminal width (`prev_row`, `width`); such a row is skipped, and the caller
/// keeps scanning upward for the row that does begin the logical line.
///
/// `None` when the row is a wrapped continuation, or carries no prompt marker.
pub(crate) fn prompt_anchor_prefix(
    row: &str,
    prev_row: Option<&str>,
    width: usize,
) -> Option<usize> {
    if let Some(prev) = prev_row {
        if row_fills_width(prev, width) {
            return None;
        }
    }
    prompt_prefix_len(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Card 155 (BR-020): the settle only accepts the line once the echo has
    /// finished — an empty read never settles, and a non-empty read must
    /// repeat, so a half-painted line is never routed as if it were whole.
    #[test]
    fn the_stale_settle_accepts_only_a_stable_non_empty_read() {
        let mut pending = PendingStale::new("echo hi".to_owned(), b"\r".to_vec());
        // An empty read (the burst outran the echo) never settles.
        assert_eq!(pending.observe(""), None);
        assert_eq!(pending.observe("   "), None);
        // The first non-empty read is only a candidate: the echo may still be
        // painting the rest of the line.
        assert_eq!(pending.observe("echo h"), None);
        assert_eq!(pending.observe("echo hi"), None);
        // The second identical read is the settled line.
        assert_eq!(pending.observe("echo hi").as_deref(), Some("echo hi"));
    }

    /// The settle is bounded: past [`STALE_SETTLE_LIMIT`] the caller asks
    /// (card 128's `Unsure` gate) instead of waiting forever.
    #[test]
    fn the_stale_settle_expires_after_the_window() {
        let mut pending = PendingStale::new("ls".to_owned(), b"\r".to_vec());
        assert!(!pending.expired());
        pending.since = Instant::now() - crate::app::STALE_SETTLE_LIMIT - Duration::from_millis(1);
        assert!(pending.expired());
    }
}
