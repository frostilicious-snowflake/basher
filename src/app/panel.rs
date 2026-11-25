//! The side panel and AI-mode render helpers (task 148): the AI-mode row
//! editor and its paints, the ghost preview paint, the display-cell selection
//! helpers, and the panel body composer plus `paint_panel`. The whole module
//! is `App`-free: only the view structs, the ratatui frame and the transcript
//! state types cross in.

use crossterm::event::MouseEvent;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::agent::FinishReason;
use crate::ai::session::AiSession;
use crate::theme;

use super::{
    auto_tag_style, cell_width, compose_gate_lines, compose_turn_head, error_of, head_line_to_line,
    last_raw_lines, line_display_width, strip_ansi_text, style_for, tail_line, truncated_marker,
    turn_spinner_pending, wrap_lane_line, wrapped_reasoning_lines, ActiveTurn, CompactionNote,
    DescribeState, PanelTurn, PanelView, TKind, TurnHead,
};

/// The composed AI-mode editor (DC-021, task 011): the screen row the
/// editor starts on, one styled row per visual line (the buffer word-wrapped
/// across as many rows as fit), and the caret's (row offset, column) within
/// the layout.
pub(crate) struct AiRow {
    pub(crate) row: usize,
    pub(crate) lines: Vec<Vec<Span<'static>>>,
    /// The caret's row within `lines` and its column (0-based screen
    /// column within that row).
    pub(crate) cursor: (usize, usize),
}

/// The number of extra screen rows a composed editor occupies beyond its
/// first row (0 for a single-row editor). The overlay's anchor shifts down
/// by this much so a multi-row editor never underlaps the transcript.
impl AiRow {
    pub(crate) fn extra_rows(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }
}

/// The dim-red style shared by the AI-mode prefix (editor row) and the HUD
/// badge.
pub(crate) fn ai_prefix_style() -> Style {
    Style::default()
        .fg(theme::ansi(1))
        .add_modifier(Modifier::DIM)
}

/// The reverse-video style of the AI-mode cursor cell.
pub(crate) fn ai_cursor_style() -> Style {
    Style::default().add_modifier(Modifier::REVERSED)
}

/// The dim `(AI active)` marker that opens the editor's first row.
pub(crate) fn ai_prefix() -> String {
    crate::i18n::t("app-ai-active")
}

/// The editor's wrap geometry for a prompt at `width` (DC-021): the prompt as
/// the first row paints it (ANSI stripped, trailing spaces trimmed, one space
/// after it) and the buffer's capacity on the first row and on every
/// continuation row.
pub(crate) struct AiEditorLayout {
    prompt_show: String,
    first_width: usize,
    cont_width: usize,
}

/// The geometry [`compose_ai_rows`] wraps into, or `None` when the width
/// cannot fit the prefix itself (the composer degrades to a single cursor
/// cell: the user must always see where they are typing).
///
/// One function for the composer and [`ai_editor_rows`], so the row count the
/// grid makes room for is computed with the very widths the editor paints.
#[must_use]
pub(crate) fn ai_editor_layout(prompt: &str, width: usize) -> Option<AiEditorLayout> {
    let prefix_len = ai_prefix().chars().count();
    // Normalize the mirrored prompt: uniform style, no escape bytes, no
    // trailing spaces.
    let cleaned = strip_ansi_text(prompt);
    let prompt = cleaned.trim_end();
    let prompt_len = prompt.chars().count();
    let prompt_show = if prompt_len == 0 {
        // No prompt captured yet: the prefix's own trailing space is the
        // only one.
        String::new()
    } else if prefix_len + prompt_len + 1 > width {
        // A prompt wider than the row degrades to `…` (the buffer wraps
        // below, so only the prompt itself is squeezed).
        "…".to_owned()
    } else {
        format!("{prompt} ")
    };
    if width <= prefix_len + 1 {
        return None;
    }
    // The buffer's per-row capacity: the first row loses the prefix and the
    // prompt, the continuation rows only the prefix (alignment column).
    let first_width = width
        .saturating_sub(prefix_len)
        .saturating_sub(prompt_show.chars().count())
        .max(1);
    let cont_width = width.saturating_sub(prefix_len).max(1);
    Some(AiEditorLayout {
        prompt_show,
        first_width,
        cont_width,
    })
}

/// The rows the AI editor's buffer occupies in the **full** wrap (DC-099):
/// how many rows the grid must provide below the shell prompt row before the
/// composer's window would start hiding the first lines.
#[must_use]
pub(crate) fn ai_editor_rows(prompt: &str, buffer: &str, cursor: usize, width: usize) -> usize {
    let Some(layout) = ai_editor_layout(prompt, width) else {
        return 1;
    };
    // `usize::MAX` = no window: only the row count is wanted here.
    crate::input::editor::wrap_buffer(
        buffer,
        cursor,
        layout.first_width,
        layout.cont_width,
        usize::MAX,
    )
    .total_rows
    .max(1)
}

/// How many rows to scroll the grid up so an editor needing `needed` rows fits
/// below the shell cursor at `row` in a grid `height` rows tall (DC-099).
///
/// Zero when the rows already fit. The scroll is capped at `row - 1` so the
/// prompt keeps one row of context above it — the same bound as the streaming
/// transcript (task 043).
#[must_use]
pub(crate) fn editor_scroll_deficit(needed: usize, row: usize, height: u16) -> usize {
    let available = usize::from(height).saturating_sub(row).max(1);
    needed.saturating_sub(available).min(row.saturating_sub(1))
}

/// Compose the AI-mode editor (DC-021, task 011): the dim-red `(AI active)`
/// prefix and the captured shell prompt on the first row, and the editor
/// buffer word-wrapped across as many rows as fit (`max_rows`, bounded by
/// the terminal bottom). The cursor cell is in reverse video; a trailing
/// caret (cursor at the buffer's end) adds a reverse space after the last
/// char.
///
/// The first row starts with the prefix + prompt + one space; the wrapped
/// continuation rows are aligned under the editor's start column (the prefix
/// width — never column 0).
///
/// The prompt is normalized before display: ANSI/SGR/OSC escape bytes are
/// stripped (the rows render in one uniform default foreground — never the
/// PS1's own styling) and trailing spaces are trimmed, with exactly one
/// space re-added between the prompt and the input.
///
/// Degenerate widths: when the prefix itself does not fit, the editor degrades
/// to a single row carrying only the cursor cell (the user must always see
/// where they are typing).
#[must_use]
pub(crate) fn compose_ai_rows(
    prompt: &str,
    buffer: &str,
    cursor: usize,
    width: usize,
    max_rows: usize,
) -> (Vec<Vec<Span<'static>>>, (usize, usize)) {
    let buf: Vec<char> = buffer.chars().collect();
    let cursor = cursor.min(buf.len());
    // The trailing cursor cell (a reverse space) exists only when the
    // cursor is at the end of the buffer.
    let trailing = cursor == buf.len();

    // Degenerate widths: never lose the cursor cell.
    let Some(layout) = ai_editor_layout(prompt, width) else {
        return (vec![vec![Span::styled(" ", ai_cursor_style())]], (0, 0));
    };
    let AiEditorLayout {
        prompt_show,
        first_width,
        cont_width,
    } = layout;
    let prompt_show_len = prompt_show.chars().count();
    let prefix_len = ai_prefix().chars().count();

    let wrapped =
        crate::input::editor::wrap_buffer(buffer, cursor, first_width, cont_width, max_rows.max(1));

    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    for (i, &(start, end)) in wrapped.rows.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = if i == 0 && wrapped.window_start == 0 {
            let mut s = Vec::new();
            s.push(Span::styled(ai_prefix(), ai_prefix_style()));
            if !prompt_show.is_empty() {
                s.push(Span::raw(prompt_show.clone()));
            }
            s
        } else {
            // Continuation rows align under the editor's start column.
            vec![Span::raw(" ".repeat(prefix_len))]
        };
        for (j, ch) in buf[start..end].iter().enumerate() {
            let is_caret = !trailing && i == wrapped.cursor_row && j == cursor - start;
            let style = if is_caret {
                ai_cursor_style()
            } else {
                Style::default()
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        if trailing && i == wrapped.cursor_row {
            spans.push(Span::styled(" ", ai_cursor_style()));
        }
        lines.push(spans);
    }
    // An empty buffer is one (prefix + prompt) row with the trailing caret.
    if lines.is_empty() {
        let mut spans = vec![Span::styled(ai_prefix(), ai_prefix_style())];
        if !prompt_show.is_empty() {
            spans.push(Span::raw(prompt_show));
        }
        spans.push(Span::styled(" ", ai_cursor_style()));
        lines.push(spans);
    }

    // The caret's screen column: the buffer content starts after the prefix
    // (and, on the true first row, after the prompt).
    let first_content_row = wrapped.window_start == 0 && wrapped.cursor_row == 0;
    let base = if first_content_row {
        prefix_len + prompt_show_len
    } else {
        prefix_len
    };
    let cursor_col = base + wrapped.cursor_col;

    (lines, (wrapped.cursor_row, cursor_col))
}

/// Paint the AI-mode editor over the grid's cursor row and the rows below it
/// (DC-021, task 011: a word-wrapped multi-row editor), clearing the rest of
/// each painted row (leftover shell text).
pub(crate) fn paint_ai_row(f: &mut ratatui::Frame, row: &AiRow, term_area: Rect) {
    paint_ai_row_buf(f.buffer_mut(), row, term_area);
}

/// The buffer-level core of [`paint_ai_row`] (separated so the out-of-range
/// clamp is unit-testable without a live terminal, task 010). Rows past the
/// area's bottom are simply not painted (a grid/state desync must never
/// panic the main thread).
pub(crate) fn paint_ai_row_buf(buf: &mut Buffer, row: &AiRow, term_area: Rect) {
    for (i, spans) in row.lines.iter().enumerate() {
        let y = term_area.y + row.row as u16 + i as u16;
        if y >= term_area.y + term_area.height {
            break;
        }
        let mut x = 0u16;
        for span in spans {
            for ch in span.content.chars() {
                if x >= term_area.width {
                    break;
                }
                buf[(term_area.x + x, y)].set_char(ch).set_style(span.style);
                x += 1;
            }
        }
        while x < term_area.width {
            buf[(term_area.x + x, y)]
                .set_char(' ')
                .set_style(Style::default().bg(theme::bg()));
            x += 1;
        }
    }
}

/// The ghost-text suggestion to paint (task 018): the dim text starts at the
/// shell cursor's cell, or — while a translation is in flight — a single
/// spinner glyph sits at the row's end.
pub(crate) struct GhostView {
    /// The cursor's viewport row (the shell prompt row).
    pub(crate) row: usize,
    /// The cursor's viewport column (the text starts after it).
    pub(crate) col: usize,
    /// The dim suggestion text (empty while a spinner is shown).
    pub(crate) text: String,
    /// The in-flight spinner glyph (row end); `None` when a suggestion text
    /// is shown.
    pub(crate) spinner: Option<String>,
}

/// Paint the ghost-text suggestion (task 018): the dim text starts at the
/// shell cursor's cell and is clipped at the row's edge (no wrap); while a
/// suggestion is in flight a single spinner glyph sits at the row's end.
/// Display-only — the PTY never receives ghost bytes.
pub(crate) fn paint_ghost_buf(buf: &mut Buffer, view: &GhostView, term_area: Rect) {
    let y = term_area.y + view.row as u16;
    if y >= term_area.y + term_area.height {
        return;
    }
    let style = Style::default()
        .fg(theme::ansi(8))
        .add_modifier(Modifier::DIM);
    if let Some(glyph) = &view.spinner {
        let x = term_area.x + term_area.width.saturating_sub(1);
        buf[(x, y)]
            .set_char(glyph.chars().next().unwrap_or(' '))
            .set_style(style);
        return;
    }
    for (x, ch) in (view.col as u16..).zip(view.text.chars()) {
        if x >= term_area.width {
            break;
        }
        buf[(term_area.x + x, y)].set_char(ch).set_style(style);
    }
}

/// The style of the panel's user prompt line (`▸ …`): the topbar accent in
/// bold, so the conversation's turns are easy to scan.
pub(crate) fn panel_prompt_style() -> Style {
    Style::default()
        .fg(theme::ansi(6))
        .add_modifier(Modifier::BOLD)
}

/// Append one finished panel turn to the transcript (task 058): the user's
/// prompt, the head (reasoning marker, tool steps, notices), the answer as
/// Markdown (the inline path's renderer), the error line, and a blank spacer.
/// A text selection inside a Basher-drawn transcript (task 090, DC-077).
///
/// Coordinates are *body* lines and a character column within them — the lines
/// a composer produced, not screen cells — so the selection survives the
/// panel's scrolling and its streaming window, and the copied text is exactly
/// what those lines contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineSelection {
    /// Where the drag started.
    anchor: (usize, usize),
    /// Where the pointer is now.
    head: (usize, usize),
}

impl LineSelection {
    /// A fresh one-cell selection.
    pub(crate) fn new(line: usize, column: usize) -> Self {
        Self {
            anchor: (line, column),
            head: (line, column),
        }
    }

    /// Move the moving end of the drag.
    pub(crate) fn drag_to(&mut self, line: usize, column: usize) {
        self.head = (line, column);
    }

    /// The selection in reading order, both ends inclusive.
    pub(crate) fn range(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The selected characters of `line` as `[from, to)`, or `None` when the
    /// line is not part of the selection. `len` is the line's character count.
    pub(crate) fn columns_on(&self, line: usize, len: usize) -> Option<(usize, usize)> {
        let (start, end) = self.range();
        if line < start.0 || line > end.0 {
            return None;
        }
        let from = if line == start.0 { start.1 } else { 0 };
        let to = if line == end.0 {
            end.1.saturating_add(1)
        } else {
            len
        };
        let from = from.min(len);
        let to = to.min(len);
        (from < to).then_some((from, to))
    }
}

/// Every character of a transcript line (its spans, in order).
pub(crate) fn line_chars<'a>(line: &'a Line<'a>) -> impl Iterator<Item = char> + 'a {
    line.spans.iter().flat_map(|span| span.content.chars())
}

/// The character range a display-cell range `[from, to)` covers (defect I,
/// DC-091): a character is covered when its cells overlap the range, so a drag
/// over a wide character selects the whole character and a click inside one
/// selects it rather than nothing.
#[must_use]
pub(crate) fn cell_range_to_chars(line: &Line<'_>, from: usize, to: usize) -> (usize, usize) {
    let mut acc = 0usize;
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    for (index, ch) in line_chars(line).enumerate() {
        let start = acc;
        let end = acc + cell_width(ch);
        acc = end;
        if end <= from || start >= to {
            continue;
        }
        if first.is_none() {
            first = Some(index);
        }
        last = index + 1;
    }
    match first {
        Some(f) => (f, last),
        None => (0, 0),
    }
}

/// The text a line selection covers (task 090, DC-077), or `None` when it is
/// empty (or only whitespace). Trailing blanks are trimmed — they are the
/// renderer's padding, not something the user selected. The selection's
/// columns are display cells (defect I, DC-091), so a drag over CJK/emoji
/// maps to the right characters.
#[must_use]
pub(crate) fn line_selection_text(lines: &[Line<'_>], selection: LineSelection) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some((from, to)) = selection.columns_on(index, line_display_width(line)) else {
            continue;
        };
        let (from_char, to_char) = cell_range_to_chars(line, from, to);
        let piece: String = line_chars(line)
            .skip(from_char)
            .take(to_char.saturating_sub(from_char))
            .collect();
        parts.push(piece.trim_end().to_owned());
    }
    let text = parts.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// `line` with the display-cell range `[from, to)` in reverse video (task
/// 090): the range is mapped to characters (defect I) and the spans are split
/// at those boundaries, so the highlight covers exactly the selected
/// characters whatever spans the renderer produced.
#[must_use]
pub(crate) fn selected_line(line: &Line<'static>, from: usize, to: usize) -> Line<'static> {
    let (from, to) = cell_range_to_chars(line, from, to);
    if from >= to {
        return line.clone();
    }
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 2);
    let mut index = 0usize;
    for span in &line.spans {
        let content: &str = span.content.as_ref();
        let chars = content.chars().count();
        let span_start = index;
        let span_end = index + chars;
        index = span_end;
        if span_end <= from || span_start >= to {
            spans.push(span.clone());
            continue;
        }
        let local = |column: usize| column.saturating_sub(span_start).min(chars);
        let (local_from, local_to) = (local(from), local(to));
        let slice = |a: usize, b: usize| -> String {
            content.chars().skip(a).take(b.saturating_sub(a)).collect()
        };
        if local_from > 0 {
            spans.push(Span::styled(slice(0, local_from), span.style));
        }
        spans.push(Span::styled(
            slice(local_from, local_to),
            span.style.add_modifier(Modifier::REVERSED),
        ));
        if local_to < chars {
            spans.push(Span::styled(slice(local_to, chars), span.style));
        }
    }
    let mut selected = Line::from(spans);
    selected.style = line.style;
    selected
}

/// The visible window of the panel's body (task 090): `(start, count)` into the
/// body lines for a viewport of `body_height` rows and a scroll offset
/// (`scroll`, 0 = the newest lines). One function so the composer, the mouse
/// and the selection agree on which body line a screen row holds.
///
/// `base` is the body length when the offset was anchored (`None` = follow the
/// newest lines): while the user is scrolled back the window counts from that
/// stable bottom, so output arriving below never drags the viewport (defect G).
#[must_use]
pub(crate) fn panel_body_window(
    lines_len: usize,
    body_height: usize,
    scroll: usize,
    base: Option<usize>,
) -> (usize, usize) {
    if body_height == 0 || lines_len == 0 {
        return (lines_len, 0);
    }
    let max_start = lines_len.saturating_sub(body_height);
    let count = body_height.min(lines_len);
    let Some(base) = base else {
        return (max_start, count);
    };
    if scroll == 0 {
        return (max_start, count);
    }
    let anchor = base.saturating_sub(body_height).saturating_sub(scroll);
    (anchor.min(max_start), count)
}

/// The body `(line, column)` a pointer position inside the panel points at
/// (task 090), or `None` when it is outside the body rows. The frame's
/// border and the header row keep the body clear of the panel's top edge:
/// one column in from the left, two rows down from the top.
#[must_use]
pub(crate) fn panel_body_point(
    area: Rect,
    mouse: &MouseEvent,
    window: (usize, usize),
) -> Option<(usize, usize)> {
    let (start, count) = window;
    let body_x = area.x.saturating_add(1);
    let body_y = area.y.saturating_add(2);
    if mouse.row < body_y || mouse.column < body_x {
        return None;
    }
    let row = usize::from(mouse.row - body_y);
    if row >= count {
        return None;
    }
    Some((start + row, usize::from(mouse.column - body_x)))
}

/// One committed panel turn (task 058, DC-045): the shared head composer, the
/// answer, and the error/stopped tail — all fitted to `width`.
pub(crate) fn push_panel_turn(lines: &mut Vec<Line<'static>>, turn: &PanelTurn, width: usize) {
    // A committed panel turn: no spinner frame (the turn is over).
    let head = TurnHead::static_head(&turn.input, turn.reasoning, &turn.activity, &turn.notes);
    lines.extend(compose_turn_head(width, &head).0);
    if turn.truncated {
        // The 4 000-character cap dropped the head of this answer: say so
        // instead of letting the tail read as the whole answer (defect F).
        lines.extend(truncated_line(width));
    }
    push_panel_answer(lines, &turn.answer, width);
    if let Some(tail) = tail_line(turn.error.as_deref()) {
        lines.extend(wrap_lane_line(head_line_to_line(&tail), tail.kind, width));
    } else if turn.stopped {
        // Task 086 (DC-073): a stopped panel turn says so, like the inline one.
        lines.extend(wrap_lane_line(
            Line::styled(
                format!(
                    "{} {}",
                    TKind::Notice.glyph(),
                    crate::i18n::t("app-stopped-2")
                ),
                style_for(TKind::Notice),
            ),
            TKind::Notice,
            width,
        ));
    }
    lines.push(Line::default());
}

/// The visible truncation marker line (defect F), dim like a notice.
#[must_use]
pub(crate) fn truncated_line(width: usize) -> Vec<Line<'static>> {
    wrap_lane_line(
        Line::styled(truncated_marker(), auto_tag_style()),
        TKind::Notice,
        width,
    )
}

/// The render-relevant slice of a *live* turn, fed to
/// [`push_live_panel_turn`] — a plain struct so the live-turn layout (the
/// compaction note's placement above all, defect B) is unit-testable without
/// an `App` (which needs a terminal and a PTY).
pub(crate) struct LivePanelTurn<'a> {
    pub(crate) head: TurnHead<'a>,
    /// The streamed answer's bounded window, with the block context its cut
    /// removed (task 125) — the panel and the inline overlay share it, so the
    /// panel cannot keep the defect.
    pub(crate) answer: crate::ai::markdown::OverlayWindow,
    /// Whether that bound clipped the answer (defect F).
    pub(crate) answer_truncated: bool,
    pub(crate) error: Option<&'a str>,
    pub(crate) stopped: bool,
    /// The compaction that ran before this turn started.
    pub(crate) compaction: Option<&'a CompactionNote>,
    /// The pending approval command, when a gate is up.
    pub(crate) approval: Option<&'a str>,
    pub(crate) describe: &'a DescribeState,
    /// Whether that gate is deferred (task 108, DC-093): a program or a
    /// full-screen app owns the tty, so the prompt is queued and must not
    /// advertise its answer keys.
    pub(crate) deferred: bool,
}

impl<'a> LivePanelTurn<'a> {
    /// The panel's view of a running turn: the answer is cut to its last 80
    /// lines (`PANEL_TURN_MAX_CHARS`-style cost bound) and the reasoning to
    /// the last 60 raw lines, exactly as the pre-composer code did. The cut
    /// carries the block/inline context it removed (task 125).
    pub(crate) fn from_active(
        turn: &'a ActiveTurn,
        deferred: bool,
        lane: &'a str,
        queued: &'a [String],
    ) -> Self {
        let answer = turn.answer_context.overlay_window(&turn.answer, 80);
        let answer_truncated = answer.clipped;
        let reasoning_stream = if turn.reasoning_expanded {
            last_raw_lines(&turn.reasoning_text, 60)
        } else {
            ""
        };
        Self {
            head: TurnHead {
                prompt: &turn.prompt,
                reasoning: turn.reasoning,
                activity: &turn.activity,
                notes: &turn.notes,
                frame: Some(turn.spinner_frame),
                spinner_pending: turn_spinner_pending(turn),
                reasoning_stream,
                running: &turn.running,
                lane,
                queued,
                go: turn.go,
            },
            answer,
            answer_truncated,
            error: error_of(turn.reason.as_ref()),
            stopped: matches!(turn.reason, Some(FinishReason::Stopped)),
            compaction: turn.compaction.as_ref(),
            approval: turn
                .approval_pending
                .as_ref()
                .map(|(_, command)| command.as_str()),
            describe: &turn.describe,
            deferred,
        }
    }
}

/// The compaction note's rows at `width` (task 022): the one-line marker plus
/// the wrapped summary when expanded. A separate function so the *placement*
/// rule (defect B) is visible: the note goes at the top of its own turn's
/// body, never above all history.
#[must_use]
pub(crate) fn compaction_note_lines(note: &CompactionNote, width: usize) -> Vec<Line<'static>> {
    let mut out = wrap_lane_line(
        Line::styled(note.line(), auto_tag_style()),
        TKind::Notice,
        width,
    );
    if note.expanded {
        for piece in wrapped_reasoning_lines(&note.summary, width) {
            out.push(Line::styled(piece, auto_tag_style()));
        }
    }
    out
}

/// Append a live turn's body to the panel's lines (task 058) and return the
/// row of its `⏺ Reasoning…` marker within the *whole* body (DC-060). The
/// compaction note is inserted at the top of **this turn's** body — after the
/// committed history, before the head — matching `commit_transcript`'s
/// `body.insert(0, …)` placement rather than splicing above all history
/// (defect B). The marker arithmetic (`head_start + pos + note_count`) is
/// preserved: the note still shifts the head down by exactly `note_count`.
pub(crate) fn push_live_panel_turn(
    lines: &mut Vec<Line<'static>>,
    turn: &LivePanelTurn<'_>,
    width: usize,
) -> Option<usize> {
    let head_start = lines.len();
    let (head_lines, head_marker) = compose_turn_head(width, &turn.head);
    lines.extend(head_lines);
    let note_count = turn
        .compaction
        .map_or(0, |note| compaction_note_lines(note, width).len());
    if let Some(note) = turn.compaction {
        lines.splice(head_start..head_start, compaction_note_lines(note, width));
    }
    let marker = head_marker.map(|pos| head_start + pos + note_count);
    if turn.answer_truncated {
        lines.extend(truncated_line(width));
    }
    push_panel_window(lines, &turn.answer, width);
    if let Some(tail) = tail_line(turn.error) {
        lines.extend(wrap_lane_line(head_line_to_line(&tail), tail.kind, width));
    } else if turn.stopped {
        lines.extend(wrap_lane_line(
            Line::styled(
                format!(
                    "{} {}",
                    TKind::Notice.glyph(),
                    crate::i18n::t("app-stopped-3")
                ),
                style_for(TKind::Notice),
            ),
            TKind::Notice,
            width,
        ));
    }
    if let Some(command) = turn.approval {
        lines.extend(compose_gate_lines(
            width,
            command,
            turn.describe,
            turn.deferred,
        ));
    }
    lines.push(Line::default());
    marker
}

/// Append an answer's Markdown, indented like the inline transcript (task
/// 011/052): the same walker, the same width agreement, so a table or a list
/// lays out identically in the panel and in the scrollback.
pub(crate) fn push_panel_answer(lines: &mut Vec<Line<'static>>, answer: &str, width: usize) {
    let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
    let render_width = width.saturating_sub(indent);
    // Task 125: the panel's own per-frame answer work, measured like the
    // overlay's (the panel keeps its own 80-line window).
    let answer_at = std::time::Instant::now();
    let md = crate::ai::markdown::parse_with_width(answer, render_width);
    lines.extend(crate::ai::markdown::indent_ratatui_lines(
        crate::ai::markdown::to_ratatui_lines(&md, render_width),
    ));
    crate::trace::micros("panel answer", answer_at.elapsed());
}

/// Append a *live* turn's answer window to the panel (task 125): the same
/// parse as [`push_panel_answer`], but the window carries the block context
/// its cut removed — so a fence or a table that opened above the cut keeps
/// its styling in the panel too, and the preamble's own rows are dropped.
pub(crate) fn push_panel_window(
    lines: &mut Vec<Line<'static>>,
    window: &crate::ai::markdown::OverlayWindow,
    width: usize,
) {
    let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
    let render_width = width.saturating_sub(indent);
    let answer_at = std::time::Instant::now();
    let md = crate::ai::markdown::parse_windowed(
        &window.text,
        render_width,
        (!window.table_maxima.is_empty()).then_some(window.table_maxima.as_slice()),
    );
    let mut answer_lines = crate::ai::markdown::to_ratatui_lines(&md, render_width);
    answer_lines.drain(..window.preamble_lines.min(answer_lines.len()));
    lines.extend(crate::ai::markdown::indent_ratatui_lines(answer_lines));
    crate::trace::micros("panel answer", answer_at.elapsed());
}

/// The panel's prompt rows (task 058, defect D): a `▌ ` prefix, the editor
/// buffer word-wrapped and windowed around the caret, and a reverse-video
/// caret cell. Up to `max_rows` rows (`PANEL_PROMPT_MAX_ROWS` = 3) so a long
/// prompt is readable while it is typed; the caret's row is reported so the
/// paint can place the hardware cursor. Returns the rows and the caret's
/// `(column, row)` within them.
pub(crate) fn panel_input_line(
    buffer: &str,
    cursor: usize,
    width: usize,
    focused: bool,
    max_rows: usize,
) -> (Vec<Line<'static>>, (u16, u16)) {
    // The input's gutter is the user lane's bar (DC-111): the panel's input
    // is the same lane the inline overlay paints.
    let prompt = format!("{} ", TKind::Lane.glyph());
    let prefix_len = prompt.chars().count();
    if width <= prefix_len {
        return (
            vec![Line::from(vec![Span::styled(" ", ai_cursor_style())])],
            (0, 0),
        );
    }
    let prompt_style = if focused {
        ai_prefix_style()
    } else {
        auto_tag_style()
    };
    let buf: Vec<char> = buffer.chars().collect();
    let cursor = cursor.min(buf.len());
    let trailing = cursor == buf.len();
    let wrapped = crate::input::editor::wrap_buffer(
        buffer,
        cursor,
        width - prefix_len,
        width - prefix_len,
        max_rows,
    );
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (row_index, &(start, end)) in wrapped.rows.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        // The marker leads the first row; continuations get a hanging indent
        // so the typed text aligns under itself (defect D).
        if row_index == 0 {
            spans.push(Span::styled(prompt.clone(), prompt_style));
        } else {
            spans.push(Span::raw(" ".repeat(prefix_len)));
        }
        for (j, ch) in buf[start..end].iter().enumerate() {
            let is_caret = !trailing && row_index == wrapped.cursor_row && j == cursor - start;
            spans.push(Span::styled(
                ch.to_string(),
                if is_caret {
                    ai_cursor_style()
                } else {
                    Style::default()
                },
            ));
        }
        if trailing && row_index == wrapped.cursor_row {
            spans.push(Span::styled(" ", ai_cursor_style()));
        }
        rows.push(Line::from(spans));
    }
    if rows.is_empty() {
        // An empty buffer: one row, the marker and the caret cell.
        rows.push(Line::from(vec![
            Span::styled(prompt, prompt_style),
            Span::styled(" ", ai_cursor_style()),
        ]));
    }
    let caret_row = wrapped.cursor_row.min(rows.len().saturating_sub(1));
    let column = (prefix_len + wrapped.cursor_col) as u16;
    (rows, (column, caret_row as u16))
}

/// Paint the side panel (task 058): a Basher-owned surface in the chrome
/// background (DC-046), a header row, the transcript, and the prompt rows.
/// The panel wears the pickers' frame — a `bar_bg` fill behind an all-sides
/// border — so the app pane's content can never bleed through its gaps; the
/// header, body and prompt lay out in the block's inner rect, and while the
/// panel has focus the hardware cursor sits on its caret.
///
/// The rows are partitioned explicitly inside that rect — header (row one),
/// body, prompt (the bottom rows) — so a degenerate height can never paint a
/// body row over the prompt row or the prompt over the header (defect H):
/// the prompt takes at most `total - 1` rows and the body gets exactly what
/// is left.
pub(crate) fn paint_panel(f: &mut ratatui::Frame, area: Rect, view: PanelView, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let surface = Style::default().bg(theme::bar_bg()).fg(theme::fg());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::ansi(8)).bg(theme::bar_bg()))
        .style(surface);
    let inner = block.inner(area);
    f.buffer_mut().set_style(area, surface);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let total = usize::from(inner.height);
    let prompt_rows = view.input.len().min(total.saturating_sub(1));
    let body_rows = view.body.len().min(total.saturating_sub(1 + prompt_rows));
    f.render_widget(
        Paragraph::new(view.header).style(surface),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if body_rows > 0 {
        let body: Vec<Line<'static>> = view.body.into_iter().take(body_rows).collect();
        f.render_widget(
            Paragraph::new(body).style(surface),
            Rect::new(
                inner.x,
                inner.y.saturating_add(1),
                inner.width,
                body_rows as u16,
            ),
        );
    }
    if prompt_rows > 0 {
        let input: Vec<Line<'static>> = view.input.into_iter().take(prompt_rows).collect();
        f.render_widget(
            Paragraph::new(input).style(surface),
            Rect::new(
                inner.x,
                inner
                    .y
                    .saturating_add(inner.height.saturating_sub(prompt_rows as u16)),
                inner.width,
                prompt_rows as u16,
            ),
        );
    }
    if focused {
        let x = inner
            .x
            .saturating_add(view.cursor.0)
            .min(inner.x + inner.width.saturating_sub(1));
        let y = inner
            .y
            .saturating_add(view.cursor.1)
            .min(inner.y + inner.height.saturating_sub(1));
        f.set_cursor_position(ratatui::layout::Position { x, y });
    }
}

/// The context ring's `(used, total)` for a conversation: the last assembled
/// view's token count against the conversation's context size. `None` when no
/// context size is configured (0 = unset) — the strip then renders no gauge
/// at all (the ring lives only in the strip, owner decision).
pub(crate) fn context_usage(session: &AiSession) -> Option<(usize, usize)> {
    let total = session.state.context_size as usize;
    (total > 0).then_some((session.state.last_view_tokens, total))
}

/// Recompute a conversation's context meter from its own state (BR-026).
///
/// `last_view_tokens` is only written by [`crate::agent::assemble`] — inside a
/// turn. A state restored from disk carries `0` (nothing has been assembled),
/// so the meter would read `0%` — or, under a managed local model where the
/// config size is unset, render *no gauge at all* — until the next turn.
/// Setting the effective size and assembling once fixes both, so the gauge
/// shows the real usage the moment the conversation is loaded or its size
/// changes. Pure over a session, so the contract is unit-testable without an
/// `App`.
pub(crate) fn refresh_meter(session: &mut AiSession, context_size: u64) {
    session.state.context_size = context_size;
    session.state.last_view_tokens = crate::agent::assemble(&mut session.state).tokens;
}
