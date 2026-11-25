//! Markdown rendering for the model's answers (DC-019, task 052).
//!
//! The model's answer is rendered in two places that must always agree: the
//! live inline overlay (ratatui `Line`/`Span`, drawn while the turn runs) and
//! the committed transcript (ANSI/SGR bytes fed into the alacritty state
//! machine at turn end, which stay in the scrollback). Both render the *same*
//! parse, so the answer never "morphs" when the turn commits.
//!
//! Parsing is done by `pulldown-cmark` (a pure-Rust CommonMark parser); this
//! module walks its event stream into a small intermediate form
//! ([`MdLine`]/[`MdSpan`]) and renders that form to the two targets.
//!
//! What the form carries beyond styled text, because the layout needs it:
//!
//! - **block spacing**: a blank line separates paragraphs, headings, lists,
//!   quotes, code blocks and tables — model answers were arriving as one wall
//!   of text;
//! - **hanging indents** ([`MdLine::hang`]): a wrapped list item, code line or
//!   quote continues under its own text rather than at column 0;
//! - **structure markers**: `#`-level heading markers, real list numbers,
//!   nested-list indentation, `[ ]`/`[x]` task boxes, a `| ` code-block bar and
//!   a `> ` quote marker — drawn dim so the text stays the star;
//! - **soft breaks reflow**: CommonMark joins a wrapped source line with a
//!   space, so the model's own line breaks no longer chop the prose;
//! - **tables**: GFM tables become aligned, two-space-separated columns with a
//!   dashed header rule.

use std::borrow::Cow;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme;

/// The number of *screen columns* `text` occupies. Not `chars().count()`: a
/// CJK glyph or an emoji is two cells wide and a variation selector (the
/// `\u{fe0f}` in `⚠️`) is none — measuring by chars is what garbled a table in
/// the owner's screenshot.
#[must_use]
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// The byte index of the longest prefix of `text` that fits `room` columns
/// (always at least one character, so a too-narrow column still shows one).
fn cut_index(text: &str, room: usize) -> usize {
    let mut width = 0usize;
    let mut cut = 0usize;
    for (index, ch) in text.char_indices() {
        let glyph = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + glyph > room {
            break;
        }
        width += glyph;
        cut = index + ch.len_utf8();
    }
    if cut == 0 {
        text.chars().next().map_or(0, char::len_utf8)
    } else {
        cut
    }
}

/// The block/role that colours a span. Inline emphasis (bold, italic, …) is
/// tracked separately and layered on top of this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdColor {
    /// Normal body text (the theme's default foreground).
    Default,
    /// A level-1 heading (bright, bold, with a `#` marker).
    Heading1,
    /// A level-2 heading (magenta, bold, `##`).
    Heading2,
    /// A level-3-or-deeper heading (yellow, bold, `###`…).
    Heading3,
    /// Inline code (cyan) — a code token inside a sentence.
    Code,
    /// A fenced code block's text: the default foreground behind a dim bar,
    /// deliberately *not* the same colour as inline code so the two read
    /// differently.
    CodeBlock,
    /// A link (blue, underlined).
    Link,
    /// A structural marker: bullets, numbers, task boxes, the code bar, the
    /// quote prefix (dim).
    Marker,
    /// A blockquote's text (italic, behind the `> ` marker).
    Quote,
}

/// One styled run of text within a line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MdSpan {
    text: String,
    color: MdColor,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// One rendered line of the parsed markdown (its styled spans, in order).
/// Public only as the handle both renderers share; its spans stay private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdLine {
    spans: Vec<MdSpan>,
    /// The indent (columns) of this line's *first* row: a nested list item's
    /// nesting depth, `0` for everything else. It cannot live in the spans:
    /// the wrapper drops incidental leading whitespace, and structural
    /// indentation must survive it.
    indent: usize,
    /// The indent (columns) continuation rows get when this line wraps: the
    /// first row's indent plus its marker's width. `0` for prose.
    hang: usize,
    /// Whether the line is already laid out to its final columns (a table row
    /// or its dashed rule): the renderers must **not** re-wrap it. A table is
    /// measured against the terminal width, so a fixed line may be wider than
    /// the prose wrap width — re-wrapping it would shatter the alignment
    /// (task 156, DC-045's amendment).
    fixed: bool,
}

/// A line with no hanging indent (prose, headings' text is handled by the
/// builder).
impl MdLine {
    /// A line of `spans` with no indent of its own.
    fn flat(spans: Vec<MdSpan>) -> Self {
        Self {
            spans,
            indent: 0,
            hang: 0,
            fixed: false,
        }
    }

    /// A line of `spans` already laid out to its final columns (a table row):
    /// the renderers emit it verbatim, never re-wrapping it.
    fn preformatted(spans: Vec<MdSpan>) -> Self {
        Self {
            spans,
            indent: 0,
            hang: 0,
            fixed: true,
        }
    }

    /// A line of `spans` whose first row indents by `indent` and whose
    /// continuation rows by `hang`.
    fn hanging(spans: Vec<MdSpan>, indent: usize, hang: usize) -> Self {
        Self {
            spans,
            indent,
            hang,
            fixed: false,
        }
    }

    /// Whether the line carries no text (a paragraph spacer).
    fn is_blank(&self) -> bool {
        self.spans.iter().all(|span| span.text.is_empty())
    }
}

/// Parse `markdown` into the intermediate line/span form shared by both
/// renderers. CommonMark plus GFM strikethrough, task lists and tables — the
/// three extensions model output uses constantly.
///
/// Tables are laid out to their natural width; use [`parse_with_width`] when
/// the rendering width is known (a table wider than the terminal would
/// otherwise be wrapped by the renderer and lose its alignment).
#[cfg(test)]
#[must_use]
pub fn parse(markdown: &str) -> Vec<MdLine> {
    parse_with_width(markdown, 0)
}

/// Parse `markdown`, laying tables out to fit `width` columns (`0` = no
/// constraint).
///
/// `width` is the **table** width — the columns are fitted to it — and it is
/// independent of the width the lines are later wrapped to ([`to_ratatui_lines`]
/// / [`to_ansi_lines_wrapped`]): task 156 lays a table out to the terminal
/// width while prose keeps the narrower `ui.text_width`, and emits the rows as
/// [`MdLine::preformatted`] so the renderer never re-wraps them.
#[must_use]
pub fn parse_with_width(markdown: &str, width: usize) -> Vec<MdLine> {
    parse_windowed(markdown, width, None)
}

/// Parse `markdown` with the live overlay's windowed context (task 125): the
/// open table's per-column maxima, which the window may have lost above the
/// cut.
///
/// A column is never *narrowed* by them — they are the widest cell the whole
/// table has shown — so a table whose widest cell scrolled off the top of the
/// live window keeps the width the committed parse will give it, instead of
/// re-flowing every row. The commit path passes `None` and measures the rows
/// it parses, which is the same number: the live widths converge *to* the
/// committed ones and never overshoot (DC-045).
#[must_use]
pub fn parse_windowed(markdown: &str, width: usize, table_maxima: Option<&[usize]>) -> Vec<MdLine> {
    let options = Options::empty()
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_TABLES;
    let parser = Parser::new_ext(markdown, options);
    let mut builder = Builder::new();
    builder.width = width;
    builder.table_maxima = table_maxima;
    for event in parser {
        builder.handle(event);
    }
    builder.finish()
}

/// The suffix of `text` the live overlay should parse for its tail rendering:
/// at most `min_lines` raw lines, starting from a blank-line (block) boundary
/// when one exists inside the window — parsing from such a boundary renders
/// the tail identically to a full parse, so the per-frame cost stays bounded
/// while the answer grows (a full re-parse of a long answer per draw is what
/// made streaming painting lag grow with the answer size).
///
/// Returns the whole text when it has at most `min_lines` lines. When the
/// window has no blank-line boundary (a single giant block such as a dense
/// list or one long code fence), returns the bounded window itself — never
/// the whole text: that fallback made the streaming cost grow with the answer.
///
/// The scan runs **backwards** and stops after `min_lines` newlines, so its
/// cost is bounded by the window, not by the answer's total length. Scanning
/// forward from the start (the previous implementation) was O(answer) on every
/// frame — the per-frame cost that this function exists to bound.
#[must_use]
pub fn overlay_tail(text: &str, min_lines: usize) -> &str {
    if min_lines == 0 {
        return text;
    }
    // The last `min_lines` lines start just after the `min_lines`-th newline
    // counted from the end (there are exactly `min_lines - 1` newlines after
    // it). Fewer than that many newlines means the whole text fits.
    let bytes = text.as_bytes();
    let mut seen = 0usize;
    let mut start = None;
    for i in (0..bytes.len()).rev() {
        if bytes[i] == b'\n' {
            seen += 1;
            if seen == min_lines {
                start = Some(i + 1);
                break;
            }
        }
    }
    let Some(start) = start else {
        return text;
    };
    // Advance to the next blank-line boundary at/after `start`; the suffix
    // begins on the line after the blank one. When the window has no blank
    // line (a dense paragraph/list/code block), still return the bounded
    // window: returning the whole answer here made every streaming frame
    // re-parse the entire text, so frame time grew with the answer (measured
    // 40–54 ms per frame at ~24k chars). The cut is on a line boundary; a
    // markdown construct that opened before it renders as plain text in the
    // *live* overlay for a moment, and the committed transcript (which parses
    // the full answer) is always correct.
    match text[start..].find("\n\n") {
        Some(p) => &text[start + p + 2..],
        None => &text[start..],
    }
}

// --- task 125: the live window's block/inline context -----------------------

/// The inline delimiters open at a point in the answer (task 125).
///
/// A windowed parse that starts *inside* a construct sees the closer without
/// its opener (`… more**`), so it renders the delimiters literally. This is
/// what the context preamble re-opens, and what the trailing-delimiter polish
/// is seeded with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Inline {
    strong: bool,
    emphasis: bool,
    code: bool,
    link: bool,
}

/// The inline construct a delimiter run belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delim {
    Strong,
    Emphasis,
    Code,
    Link,
}

impl Inline {
    /// Whether nothing is open.
    fn is_empty(self) -> bool {
        !self.strong && !self.emphasis && !self.code && !self.link
    }

    /// The opener text that re-establishes this state (`**`, `*`, `` ` ``,
    /// `[`), outermost first.
    fn opener(self) -> String {
        let mut out = String::new();
        if self.strong {
            out.push_str("**");
        }
        if self.emphasis {
            out.push('*');
        }
        if self.code {
            out.push('`');
        }
        if self.link {
            out.push('[');
        }
        out
    }

    /// Scan one raw line's inline delimiters into the state.
    fn scan(&mut self, line: &str) {
        let _ = walk_inline(line, self);
    }
}

/// Set one construct's open flag.
fn set_open(state: &mut Inline, kind: Delim, open: bool) {
    match kind {
        Delim::Strong => state.strong = open,
        Delim::Emphasis => state.emphasis = open,
        Delim::Code => state.code = open,
        Delim::Link => state.link = open,
    }
}

/// Forget the opening run a closer just closed.
fn forget(opened: &mut Vec<((usize, usize), Delim)>, kind: Delim) {
    if let Some(at) = opened.iter().rposition(|(_, other)| *other == kind) {
        opened.remove(at);
    }
}

/// Walk one line's inline delimiters from `state`, returning the byte ranges
/// of the runs that *opened* and never closed — the incomplete markers.
///
/// The flanking test is a deliberately light reading of CommonMark's rules: a
/// run of `*`/`_`/`` ` `` opens when a non-space follows it and a space (or
/// the line's start) precedes it, and closes when a non-space precedes it;
/// anything else (`2 * 3`) is left alone. Tracking the real delimiter stack is
/// not worth it here — a miss costs one moment of a literal `**` in the *live*
/// view, and the committed parse is always exact.
fn walk_inline(line: &str, state: &mut Inline) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut opened: Vec<((usize, usize), Delim)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                if !state.link {
                    state.link = true;
                    opened.push(((i, i + 1), Delim::Link));
                }
                i += 1;
            }
            b']' if bytes.get(i + 1) == Some(&b'(') => {
                if state.link {
                    state.link = false;
                    forget(&mut opened, Delim::Link);
                }
                i += 1;
            }
            b'*' | b'_' | b'`' => {
                let ch = bytes[i];
                let start = i;
                while i < bytes.len() && bytes[i] == ch {
                    i += 1;
                }
                let run = i - start;
                let before_space = start == 0 || bytes[start - 1].is_ascii_whitespace();
                let after_space = i >= bytes.len() || bytes[i].is_ascii_whitespace();
                let kind = if ch == b'`' {
                    Delim::Code
                } else if run >= 2 {
                    Delim::Strong
                } else {
                    Delim::Emphasis
                };
                let open = match kind {
                    Delim::Strong => state.strong,
                    Delim::Emphasis => state.emphasis,
                    Delim::Code => state.code,
                    Delim::Link => state.link,
                };
                if open {
                    if !before_space {
                        set_open(state, kind, false);
                        forget(&mut opened, kind);
                    }
                } else if before_space && !after_space {
                    set_open(state, kind, true);
                    opened.push(((start, i), kind));
                }
            }
            _ => i += 1,
        }
    }
    opened.into_iter().map(|(range, _)| range).collect()
}

/// [`polish_last_line`] applied to a window's own last line, so the bytes
/// before it are never touched (and never re-allocated when nothing is
/// dropped).
fn polish_window(window: &str, seed: Inline) -> Cow<'_, str> {
    let start = window.rfind('\n').map_or(0, |at| at + 1);
    let line = &window[start..];
    // A fence delimiter is never an inline code span.
    if fence_open(line).is_some() {
        return Cow::Borrowed(window);
    }
    match polish_last_line(line, seed) {
        Cow::Borrowed(_) => Cow::Borrowed(window),
        Cow::Owned(fixed) => Cow::Owned(format!("{}{fixed}", &window[..start])),
    }
}

/// Drop the *incomplete* inline markers at the end of the live text (task 125
/// step 4): the runs of `*`, `_` or `` ` `` that opened inside the last line
/// and never closed — the literal `**bold`, `*italic` or `` `code `` the user
/// watches while the model is still writing the closer.
///
/// The live path only, and only the window's own last line (never a preamble
/// line), so the committed transcript keeps the real bytes. Safe by
/// construction: a *complete* construct (`**bold**`, `` `code` ``) closes its
/// opener, so nothing is dropped and the styled text is what shows, while an
/// incomplete one is exactly the marker that was showing literally. An
/// unmatched `[` is a link opener and is left to the preamble.
fn polish_last_line(line: &str, seed: Inline) -> Cow<'_, str> {
    let mut state = seed;
    let mut ranges = walk_inline(line, &mut state);
    ranges.retain(|(start, _)| line.as_bytes()[*start] != b'[');
    if ranges.is_empty() {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut at = 0usize;
    for (start, end) in ranges {
        out.push_str(&line[at..start]);
        at = end;
    }
    out.push_str(&line[at..]);
    Cow::Owned(out)
}

/// The block/inline context of the answer at a line boundary (task 125).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BlockState {
    /// The open fenced code block: its delimiter character and info string.
    fence: Option<(char, String)>,
    /// The open table's raw header cells — the row the cut removed.
    table: Option<Vec<String>>,
    /// The open blockquote depth.
    quote: usize,
    /// The open list item: its marker's indentation (columns) and the marker.
    list: Option<(usize, String)>,
    /// Whether an indented code block is open.
    indented: bool,
    /// Whether a paragraph is open (an indented line cannot interrupt one).
    paragraph: bool,
    /// The inline delimiters open at the end of the line.
    inline: Inline,
}

/// The live overlay's parse input (task 125): a bounded raw window of the
/// answer with the block/inline context the cut removed restored as a
/// synthetic preamble.
pub struct OverlayWindow {
    /// The text to parse: the preamble followed by the (polished) raw window.
    pub text: String,
    /// The rendered lines the preamble contributes at the front of the parse.
    /// The live renderer drops exactly these — the preamble is context, never
    /// answer, so the visible rows stay row-for-row the committed ones.
    pub preamble_lines: usize,
    /// The open table's per-column maxima (in display columns), so a cell that
    /// scrolled off the window's top cannot narrow the live table.
    pub table_maxima: Vec<usize>,
    /// Whether the window is a strict suffix of the answer.
    pub clipped: bool,
}

/// An incremental scanner over the answer's block/inline context (task 125).
///
/// The live overlay renders a bounded window of the answer's last raw lines
/// (DC-069: the cut is what keeps the frame time flat), and a window parsed on
/// its own loses every construct that opened above the cut — the visible tail
/// then reads as plain reflowed text until the turn commits. This context is
/// fed the **deltas** as they arrive (the answer only ever grows), so by the
/// time a frame is composed the state at the cut is a lookup: the frame does
/// no scanning of the answer at all. The performance budget is a hard
/// constraint — see the card; nothing here runs in `draw` beyond the O(window)
/// window itself.
#[derive(Debug, Clone)]
pub struct BlockContext {
    /// The state at the end of the fed text.
    state: BlockState,
    /// The state at the start of every line where it changed, in order. The
    /// first entry is line 0, so a lookup is always defined.
    marks: Vec<(usize, BlockState)>,
    /// The number of complete (newline-terminated) lines fed.
    lines: usize,
    /// The current, not-yet-terminated line.
    pending: String,
    /// The previous line's cells, when it looked like a table row: a row only
    /// *becomes* a table once its delimiter row arrives.
    pending_row: Option<Vec<String>>,
    /// The open table's per-column maxima, kept for the whole table: a cell
    /// that scrolled off the live window must never narrow a column (step 5).
    table_maxima: Vec<usize>,
}

impl Default for BlockContext {
    /// The empty context. The line-0 mark is what makes `state_at_line` total,
    /// so it is set here rather than left to a derived (empty) `Vec`.
    fn default() -> Self {
        Self {
            state: BlockState::default(),
            marks: vec![(0, BlockState::default())],
            lines: 0,
            pending: String::new(),
            pending_row: None,
            table_maxima: Vec::new(),
        }
    }
}

impl BlockContext {
    /// An empty context: the start of a turn's answer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one answer delta. O(delta), and called where the answer already
    /// accumulates (`AgentEvent::ContentDelta`) — never from the frame.
    pub fn feed(&mut self, delta: &str) {
        let mut rest = delta;
        while let Some(at) = rest.find('\n') {
            self.pending.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            let line = std::mem::take(&mut self.pending);
            self.push_line(&line);
        }
        self.pending.push_str(rest);
    }

    /// The live overlay's parse input for `text`, the answer this context was
    /// fed: the bounded window plus the context the cut removed.
    #[must_use]
    pub fn overlay_window(&self, text: &str, min_lines: usize) -> OverlayWindow {
        let window = overlay_tail(text, min_lines);
        let clipped = window.len() != text.len();
        let last_state = self.state_at_line(self.last_line_index());
        // The trailing-delimiter polish (step 4) runs on the window's own last
        // line, and only where that line is prose: inside a fence or a table
        // cell a `*` is literal text (`let v = *p;`) and must survive.
        let polished = if last_state.fence.is_none() && last_state.table.is_none() {
            polish_window(window, last_state.inline)
        } else {
            Cow::Borrowed(window)
        };
        if !clipped {
            // Nothing was cut, so nothing is missing: the window parses on its
            // own exactly as the full answer does for those rows.
            return OverlayWindow {
                text: polished.into_owned(),
                preamble_lines: 0,
                table_maxima: Vec::new(),
                clipped,
            };
        }
        // The window starts after the `min_lines`-th newline counted from the
        // end, so its first line is `lines - newlines` (this context counts
        // every newline the answer has, in order).
        let newlines = window.bytes().filter(|byte| *byte == b'\n').count();
        let first_line = self.lines.saturating_sub(newlines);
        let state = self.state_at_line(first_line);
        let (preamble, preamble_lines) = preamble_for(state);
        // A preamble that ends in a newline is a set of whole lines; the
        // count must match what it renders. An inline opener (no newline) is
        // *prepended to the window's first line* and renders no line of its
        // own.
        debug_assert!(
            !preamble.ends_with('\n') || parse_with_width(&preamble, 0).len() == preamble_lines,
            "the preamble must contribute exactly its declared lines: {preamble:?}"
        );
        let table_maxima = if state.table.is_some() {
            self.table_maxima.clone()
        } else {
            Vec::new()
        };
        OverlayWindow {
            text: format!("{preamble}{polished}"),
            preamble_lines,
            table_maxima,
            clipped,
        }
    }

    /// The state at the start of line `line`. The marks are sparse (one per
    /// change), so this is a binary search, not a walk.
    #[must_use]
    fn state_at_line(&self, line: usize) -> &BlockState {
        let mut low = 0usize;
        let mut high = self.marks.len();
        while low + 1 < high {
            let mid = (low + high) / 2;
            if self.marks[mid].0 <= line {
                low = mid;
            } else {
                high = mid;
            }
        }
        &self.marks[low].1
    }

    /// The index of the answer's last line: the pending one when the answer
    /// does not end in a newline.
    #[must_use]
    fn last_line_index(&self) -> usize {
        if self.pending.is_empty() {
            self.lines.saturating_sub(1)
        } else {
            self.lines
        }
    }

    /// Advance over one complete raw line, recording a mark where the state
    /// changed.
    fn push_line(&mut self, line: &str) {
        let before = self.state.clone();
        self.step(line);
        if self.state != before {
            self.marks.push((self.lines + 1, self.state.clone()));
        }
        self.lines += 1;
    }

    /// Grow the open table's per-column maxima from one row.
    fn record_row(&mut self, cells: &[String]) {
        if self.table_maxima.len() < cells.len() {
            self.table_maxima.resize(cells.len(), 0);
        }
        for (index, cell) in cells.iter().enumerate() {
            let width = cell_width(cell);
            self.table_maxima[index] = self.table_maxima[index].max(width);
        }
    }

    /// Advance the state over one complete raw line.
    fn step(&mut self, line: &str) {
        // Inside a fence everything is literal until its own closing
        // delimiter — a blank line included, which is exactly how
        // `overlay_tail`'s blank-line search can cut *inside* a code block.
        if let Some((ch, _)) = self.state.fence {
            if fence_close(line, ch) {
                self.state.fence = None;
            }
            return;
        }
        // A table runs while its own rows do.
        if self.state.table.is_some() {
            if let Some(cells) = table_cells(line) {
                self.record_row(&cells);
                return;
            }
            self.state.table = None;
        }
        let (quote, body) = split_quote(line);
        if body.trim().is_empty() {
            // A blank line ends the blockquote, the list item and the
            // indented code block (the blockquote's own empty line is not a
            // continuation in the answer's raw text).
            self.state.quote = 0;
            self.state.list = None;
            self.state.indented = false;
            self.state.paragraph = false;
            self.state.inline = Inline::default();
            self.pending_row = None;
            return;
        }
        // A container's own prefix, or the previous depth for a lazy
        // continuation (a line that belongs to the open blockquote without
        // repeating its marker).
        if quote > 0 {
            self.state.quote = quote;
        }
        // A fence opener.
        if let Some((ch, info)) = fence_open(body) {
            self.state.fence = Some((ch, info));
            self.state.indented = false;
            self.state.paragraph = false;
            self.state.inline = Inline::default();
            self.pending_row = None;
            return;
        }
        // A table's delimiter row is what turns the remembered header row
        // into a table.
        let cells = table_cells(body);
        if let Some(cells) = &cells {
            if is_delimiter_row(cells) {
                if let Some(header) = self.pending_row.take() {
                    // The maxima cover the *body* rows: the header is always
                    // above the cut, so the preamble re-emits it and the
                    // parse measures it exactly.
                    self.table_maxima = Vec::new();
                    self.state.table = Some(header);
                    self.state.indented = false;
                    self.state.paragraph = false;
                    self.state.inline = Inline::default();
                    return;
                }
            }
        }
        self.pending_row = cells;
        // An indented code block cannot interrupt a paragraph.
        if !self.state.paragraph && is_indented(body) {
            self.state.indented = true;
            self.state.list = None;
            self.state.inline = Inline::default();
            return;
        }
        self.state.indented = false;
        // A list item opens one; an indented line continues it.
        if let Some(marker) = list_marker(body) {
            self.state.list = Some(marker);
        } else if !body.starts_with(' ') {
            self.state.list = None;
        }
        self.state.paragraph = true;
        self.state.inline.scan(body);
    }
}

/// The synthetic opener lines the cut removed (task 125 step 2), and how many
/// rendered lines they contribute at the front of the parse.
///
/// The count is structural — a fence's `· lang` label exists only for a
/// non-empty info string, a table's header and its dashed rule are two rows,
/// and a re-opened container's own empty line renders nothing — and a debug
/// build checks it against what the parse actually produced.
fn preamble_for(state: &BlockState) -> (String, usize) {
    let container = "> ".repeat(state.quote);
    let mut out = String::new();
    let mut lines = 0usize;
    if let Some((ch, info)) = &state.fence {
        out.push_str(&container);
        out.push_str(&ch.to_string().repeat(3));
        out.push_str(info);
        out.push('\n');
        lines += usize::from(!info.is_empty());
    } else if let Some(header) = &state.table {
        if !header.is_empty() {
            out.push_str(&container);
            out.push_str(&format!("| {} |\n", header.join(" | ")));
            out.push_str(&container);
            out.push_str(&format!("| {} |\n", vec!["---"; header.len()].join(" | ")));
            lines += 2;
        }
    } else if state.quote > 0 || state.list.is_some() {
        // A lazy continuation: the window's first line belongs to a container
        // it no longer names. The marker sits at column 0 (a deeper indent
        // would read as an indented code block), and an empty container line
        // renders nothing, so re-opening it costs no visible row.
        out.push_str(&container);
        if let Some((_, marker)) = &state.list {
            out.push_str(marker);
        }
        out.push('\n');
    }
    // An inline construct that opened above the cut: its opener goes on the
    // window's first line. Only when no block opener was emitted — inside a
    // container the opener would have to be spliced past the container's own
    // prefix, which is left as a residual (the committed parse is exact).
    if out.is_empty() && !state.indented && !state.inline.is_empty() {
        out.push_str(&state.inline.opener());
    }
    (out, lines)
}

/// Split a line's blockquote prefix off: the depth and the rest.
fn split_quote(line: &str) -> (usize, &str) {
    let mut rest = line;
    let mut depth = 0usize;
    loop {
        let trimmed = rest.trim_start_matches(' ');
        if rest.len() - trimmed.len() > 3 || !trimmed.starts_with('>') {
            break;
        }
        let after = &trimmed[1..];
        if !after.is_empty() && !after.starts_with(' ') {
            break;
        }
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    (depth, rest)
}

/// The opening fence of a line, if it has one: the delimiter character and the
/// info string.
fn fence_open(body: &str) -> Option<(char, String)> {
    let trimmed = body.trim_start_matches(' ');
    if body.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = trimmed.chars().take_while(|c| *c == ch).count();
    if run < 3 {
        return None;
    }
    let info = trimmed
        .chars()
        .skip(run)
        .collect::<String>()
        .trim()
        .to_owned();
    // A backtick fence's info string may not contain a backtick.
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, info))
}

/// Whether a line closes a fence opened with `ch`.
fn fence_close(line: &str, ch: char) -> bool {
    let trimmed = line.trim();
    let run = trimmed.chars().take_while(|c| *c == ch).count();
    run >= 3 && trimmed.chars().skip(run).all(|c| c == ' ' || c == '\t')
}

/// A line's table cells, when it looks like a table row (a leading pipe — the
/// form every model answer uses).
fn table_cells(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    let body = trimmed.strip_prefix('|')?;
    let body = body.strip_suffix('|').unwrap_or(body);
    Some(body.split('|').map(|cell| cell.trim().to_owned()).collect())
}

/// Whether a row of cells is a GFM delimiter row (`---`, `:--:`, …).
fn is_delimiter_row(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let core = cell.trim_matches(':');
            !core.is_empty() && core.chars().all(|c| c == '-')
        })
}

/// Whether a line is indented four columns (an indented code block).
fn is_indented(body: &str) -> bool {
    body.starts_with("    ") || body.starts_with('\t')
}

/// A list item's marker: its indentation (columns) and the marker text.
fn list_marker(body: &str) -> Option<(usize, String)> {
    let indent = body.chars().take_while(|c| *c == ' ').count();
    let rest = &body[indent..];
    let first = rest.chars().next()?;
    if first == '-' || first == '+' || first == '*' {
        if rest.starts_with("- ") || rest.starts_with("+ ") || rest.starts_with("* ") {
            return Some((indent, rest[..2].to_owned()));
        }
        return None;
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let after = rest.chars().nth(digits)?;
    if (after == '.' || after == ')') && rest.chars().nth(digits + 1) == Some(' ') {
        return Some((indent, format!("{}. ", &rest[..digits])));
    }
    None
}

/// A table cell's rendered width. The inline markers the parser *removes* are
/// taken out first, so a `**bold**` cell measures like the committed parse
/// measures it: the maxima may undershoot a cell with unusual literal markers
/// (the live column is then narrower and the commit widens it), but they never
/// overshoot and narrow a column the commit keeps. An intraword `_` is part of
/// the word (`a_very_long_name` is one cell), not emphasis.
fn cell_width(cell: &str) -> usize {
    let mut text = String::with_capacity(cell.len());
    let mut last: Option<char> = None;
    let mut chars = cell.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' | '`' | '~' => {}
            '_' => {
                let before_word = last.is_some_and(|c| c.is_alphanumeric());
                let after_word = chars.peek().is_some_and(|c| c.is_alphanumeric());
                if before_word && after_word {
                    text.push('_');
                    last = Some('_');
                }
            }
            // A link's text is what renders; its target is not.
            '[' => {
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                    text.push(inner);
                }
                if chars.peek() == Some(&'(') {
                    for inner in chars.by_ref() {
                        if inner == ')' {
                            break;
                        }
                    }
                }
                last = text.chars().last();
            }
            _ => {
                text.push(ch);
                last = Some(ch);
            }
        }
    }
    display_width(&text)
}

/// Wrap a table cell's plain text to `width` columns (task 156, C), reusing the
/// renderer's word-wrap rules: break at spaces, hard-break a word longer than
/// the column, and never pad. Returns at least one row, so an empty cell still
/// occupies its line beside its neighbours.
fn wrap_cell(cell: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if cell.is_empty() {
        return vec![String::new()];
    }
    let style = MdSpan {
        text: cell.to_owned(),
        color: MdColor::Default,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    };
    let rows = wrap_line(&MdLine::flat(vec![style]), width);
    if rows.is_empty() {
        return vec![String::new()];
    }
    rows.into_iter()
        .map(|row| row.iter().map(|span| span.text.as_str()).collect())
        .collect()
}

/// Whether two spans carry the same style (so they can merge).
fn same_style(a: &MdSpan, b: &MdSpan) -> bool {
    a.color == b.color
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.strike == b.strike
}

/// Append `text` to a row, merging into the previous span when the style
/// matches.
fn push_run(row: &mut Vec<MdSpan>, text: &str, style: &MdSpan) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = row.last_mut() {
        if same_style(last, style) {
            last.text.push_str(text);
            return;
        }
    }
    row.push(MdSpan {
        text: text.to_owned(),
        ..style.clone()
    });
}

/// Start a continuation row: the hanging indent, then `len` points past it.
fn push_indent(row: &mut Vec<MdSpan>, len: &mut usize, hang: usize) {
    *len = 0;
    if hang == 0 {
        return;
    }
    let style = MdSpan {
        text: String::new(),
        color: MdColor::Default,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    };
    push_run(row, &" ".repeat(hang), &style);
    *len = hang;
}

/// One span's text, split into `(spaces, word)` pairs: a word and the run of
/// spaces that precedes it. Space runs are *preserved* — unlike a naive
/// `split(' ')` — because they carry structure: a table's column padding and
/// a code line's indentation.
fn word_tokens(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut spaces = 0usize;
    let mut word_start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if ch == ' ' {
            if let Some(start) = word_start.take() {
                out.push((spaces, &text[start..index]));
                spaces = 0;
            }
            spaces += 1;
        } else if word_start.is_none() {
            word_start = Some(index);
        }
    }
    if let Some(start) = word_start {
        out.push((spaces, &text[start..]));
    }
    out
}

/// Wrap one parsed line to `width` columns, breaking at spaces (and
/// hard-breaking a word longer than the width). A row starts with its indent
/// — the first row with the line's own, continuations with the hanging one —
/// and never with a leading space.
fn wrap_line(mline: &MdLine, width: usize) -> Vec<Vec<MdSpan>> {
    let width = width.max(1);
    let indent = mline.indent.min(width.saturating_sub(1));
    let hang = mline.hang.min(width.saturating_sub(1));
    let mut rows: Vec<Vec<MdSpan>> = Vec::new();
    let mut row: Vec<MdSpan> = Vec::new();
    let mut len: usize = 0;
    let mut at_row_start = true;
    if indent > 0 {
        push_indent(&mut row, &mut len, indent);
    }
    // A separator space never inherits a colour or an underline from the word
    // it precedes.
    let plain = MdSpan {
        text: String::new(),
        color: MdColor::Default,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
    };
    // The trailing run of one span belongs to the first word of the next (a
    // marker span is written `"• "`: its space separates it from the text).
    let mut carry = 0usize;
    for span in &mline.spans {
        let mut first = true;
        for (spaces, word) in word_tokens(&span.text) {
            let spaces = if first { spaces + carry } else { spaces };
            first = false;
            let mut rest: &str = word;
            loop {
                let rest_len = display_width(rest);
                if !at_row_start && len + spaces + rest_len > width {
                    // The word does not fit after what is on this row.
                    rows.push(std::mem::take(&mut row));
                    push_indent(&mut row, &mut len, hang);
                    at_row_start = true;
                }
                if !at_row_start && spaces > 0 {
                    let run = " ".repeat(spaces);
                    push_run(&mut row, &run, &plain);
                    len += spaces;
                }
                if rest_len <= width {
                    push_run(&mut row, rest, span);
                    len += rest_len;
                    rest = "";
                } else {
                    // Hard-break a word longer than the row (by display
                    // width: a CJK word is half the chars it looks like).
                    let room = width.saturating_sub(hang).max(1);
                    let cut_len = cut_index(rest, room);
                    let piece = &rest[..cut_len];
                    push_run(&mut row, piece, span);
                    len += display_width(piece);
                    rest = &rest[cut_len..];
                }
                at_row_start = false;
                if rest.is_empty() {
                    break;
                }
                rows.push(std::mem::take(&mut row));
                push_indent(&mut row, &mut len, hang);
                at_row_start = true;
            }
        }
        carry = span.text.chars().rev().take_while(|c| *c == ' ').count();
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

/// Render the parsed form to ratatui lines, word-wrapped to `width`. Used by
/// the live overlay. A [`MdLine::preformatted`] line (a table row) is emitted
/// verbatim — it is already laid out, and may be wider than `width`.
#[must_use]
pub fn to_ratatui_lines(md: &[MdLine], width: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    for mline in md {
        if mline.spans.is_empty() {
            out.push(Line::default());
            continue;
        }
        if mline.fixed {
            let spans: Vec<Span<'static>> = mline
                .spans
                .iter()
                .map(|span| Span::styled(span.text.clone(), style_for_span(span)))
                .collect();
            out.push(Line::from(spans));
            continue;
        }
        for row in wrap_line(mline, width) {
            let spans: Vec<Span<'static>> = row
                .into_iter()
                .map(|span| Span::styled(span.text.clone(), style_for_span(&span)))
                .collect();
            out.push(Line::from(spans));
        }
    }
    out
}

/// Render one row of spans to an ANSI/SGR string (no trailing newline, reset
/// at the end when the row opened a style).
fn ansi_row(row: &[MdSpan]) -> String {
    let mut s = String::new();
    let mut styled = false;
    for span in row {
        let codes = sgr_for_span(span);
        if !codes.is_empty() {
            s.push_str("\x1b[");
            s.push_str(&codes);
            s.push('m');
            styled = true;
        }
        s.push_str(&span.text);
    }
    if styled {
        s.push_str("\x1b[0m");
    }
    s
}

/// Render the parsed form to ANSI/SGR lines wrapped to `width`, with the same
/// hanging indents as [`to_ratatui_lines`]. The commit path uses this so the
/// scrollback copy matches the overlay exactly (a wrapped list item indents
/// the same way in both). A [`MdLine::preformatted`] line (a table row) is
/// emitted verbatim.
#[must_use]
pub fn to_ansi_lines_wrapped(md: &[MdLine], width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for mline in md {
        if mline.spans.is_empty() {
            out.push(String::new());
            continue;
        }
        if mline.fixed {
            out.push(ansi_row(&mline.spans));
            continue;
        }
        for row in wrap_line(mline, width) {
            out.push(ansi_row(&row));
        }
    }
    out
}

/// The lane rail that opens every non-blank answer line (task 011, amended by
/// DC-111): the answer is the assistant's lane, so its two-cell gutter is the
/// rail rather than two plain spaces.
///
/// Task 011 chose two plain spaces over a glyph bar (e.g. `▎`) because a bar's
/// East-Asian width is ambiguous — two cells on CJK-oriented terminals, one
/// elsewhere — which would misalign the block between the live overlay, the
/// scrollback copy and the terminal's own wrap. DC-111 supersedes that on the
/// owner's request: the rail *is* the lane, and the transcript is read by its
/// left column. `│` is the light rail every monospace font the project can
/// reach ships (Menlo, SF Mono, Courier New), and one cell wide on every
/// terminal that does not opt into ambiguous-wide — where it would leave the
/// block one cell off, not broken.
///
/// Still exactly two cells, so every width budget and the row-for-row
/// agreement between the overlay, the panel and the commit are unchanged.
pub const ANSWER_INDENT: &str = "│ ";

/// Prepend [`ANSWER_INDENT`] to every non-blank line (ratatui target).
/// Blank lines stay blank so the block's paragraph spacing is preserved.
#[must_use]
pub fn indent_ratatui_lines(lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|line| {
            if line
                .spans
                .iter()
                .all(|span| span.content.chars().next().is_none())
            {
                line
            } else {
                let mut spans = line.spans;
                spans.insert(0, Span::styled(ANSWER_INDENT, theme::rail_style()));
                Line::from(spans)
            }
        })
        .collect()
}

/// Prepend [`ANSWER_INDENT`] to every non-blank line (ANSI target). The rail
/// carries the theme's dim grey (`2;90`, the same colour `theme::rail_style`
/// gives the overlay) and is reset immediately, so a styled span's own SGR
/// still starts the line's text.
#[must_use]
pub fn indent_ansi_lines(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| {
            if line.is_empty() {
                line
            } else {
                let mut out = String::with_capacity(line.len() + ANSWER_INDENT.len() + 12);
                out.push_str("\x1b[2;90m");
                out.push_str(ANSWER_INDENT);
                out.push_str("\x1b[0m");
                out.push_str(&line);
                out
            }
        })
        .collect()
}

/// The ratatui `Style` for a span (theme colours + emphasis modifiers).
fn style_for_span(span: &MdSpan) -> Style {
    let mut style = match span.color {
        MdColor::Default => Style::default().fg(theme::ansi(7)),
        // The headings' bold comes from the span's `bold` flag (set in the
        // builder), so both renderers style them identically.
        MdColor::Heading1 => Style::default().fg(theme::ansi(15)),
        MdColor::Heading2 => Style::default().fg(theme::ansi(13)),
        MdColor::Heading3 => Style::default().fg(theme::ansi(3)),
        MdColor::Code => Style::default().fg(theme::ansi(6)),
        MdColor::CodeBlock => Style::default().fg(theme::ansi(7)),
        MdColor::Link => Style::default()
            .fg(theme::ansi(4))
            .add_modifier(Modifier::UNDERLINED),
        MdColor::Marker => Style::default().fg(theme::ansi(8)),
        MdColor::Quote => Style::default()
            .fg(theme::ansi(7))
            .add_modifier(Modifier::ITALIC),
    };
    if span.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if span.italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if span.underline {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if span.strike {
        style = style.add_modifier(Modifier::CROSSED_OUT);
    }
    style
}

/// The SGR parameter codes for a span (empty = default foreground). The
/// colours mirror [`style_for_span`] so the overlay and the commit render
/// identically (indexed 15 = bright white, 13 = bright magenta, 3 = yellow,
/// 6 = cyan, 4 = blue, 8 = bright black; 1/3/4/9 =
/// bold/italic/underline/strikethrough).
fn sgr_for_span(span: &MdSpan) -> String {
    let mut codes: Vec<&str> = Vec::new();
    match span.color {
        MdColor::Default => {}
        MdColor::Heading1 => codes.push("97"),
        MdColor::Heading2 => codes.push("95"),
        MdColor::Heading3 => codes.push("33"),
        MdColor::Code => codes.push("36"),
        MdColor::CodeBlock => codes.push("37"),
        MdColor::Link => codes.push("34"),
        MdColor::Marker => codes.push("90"),
        MdColor::Quote => {
            codes.push("37");
            codes.push("3");
        }
    }
    if span.bold {
        codes.push("1");
    }
    if span.italic {
        codes.push("3");
    }
    if span.underline {
        codes.push("4");
    }
    if span.strike {
        codes.push("9");
    }
    codes.join(";")
}

/// A table column is never shrunk below this (task 156): below the floor the
/// cells wrap, so the floor is a readability bound, not a truncation bound.
const MIN_COLUMN: usize = 6;

/// A nested list's state (its numbering and kind).
struct ListState {
    ordered: bool,
    next: u64,
}

/// A table under construction: its rows of plain cell text, and how many of
/// the leading rows are header rows.
#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
    head_rows: usize,
    current: Vec<String>,
    in_head: bool,
}

/// A small state machine that walks pulldown-cmark events into [`MdLine`]s.
struct Builder<'a> {
    lines: Vec<MdLine>,
    current: Vec<MdSpan>,
    /// First-row indent for the line being built (see [`MdLine::indent`]).
    indent: usize,
    /// Continuation indent for the line being built (see [`MdLine::hang`]).
    hang: usize,
    /// The heading level currently open (`None` when not in a heading).
    heading: Option<u8>,
    code_block: bool,
    inline_code: bool,
    bold: bool,
    italic: bool,
    strike: bool,
    link: bool,
    /// The open blockquote depth.
    quote: usize,
    /// The open lists, outermost first.
    lists: Vec<ListState>,
    /// The marker the next line starts with (a list item's bullet/number/task
    /// box, or a code block's bar), emitted lazily so it lands before the
    /// first text run of the line.
    pending: Option<(usize, String)>,
    /// Whether the current line already carries its marker.
    prefixed: bool,
    /// The table being collected, when inside one.
    table: Option<Table>,
    /// The rendering width, for laying tables out (0 = unconstrained).
    width: usize,
    /// The live overlay's per-column table maxima (task 125): the widest cell
    /// the *whole* table has shown, which the windowed parse may have lost
    /// above its cut. Consumed by the first table the parse emits.
    table_maxima: Option<&'a [usize]>,
}

impl<'a> Builder<'a> {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            current: Vec::new(),
            indent: 0,
            hang: 0,
            heading: None,
            code_block: false,
            inline_code: false,
            bold: false,
            italic: false,
            strike: false,
            link: false,
            quote: 0,
            lists: Vec::new(),
            pending: None,
            prefixed: false,
            table: None,
            width: 0,
            table_maxima: None,
        }
    }

    /// The colour of the next text run, from the innermost active role.
    fn color(&self) -> MdColor {
        if self.code_block {
            MdColor::CodeBlock
        } else if self.inline_code {
            MdColor::Code
        } else if self.link {
            MdColor::Link
        } else if self.heading.is_some() {
            match self.heading.unwrap_or(1) {
                1 => MdColor::Heading1,
                2 => MdColor::Heading2,
                _ => MdColor::Heading3,
            }
        } else if self.quote > 0 {
            MdColor::Quote
        } else {
            MdColor::Default
        }
    }

    /// A marker span (dim), used for bullets, numbers, bars and quotes.
    fn marker(text: impl Into<String>) -> MdSpan {
        MdSpan {
            text: text.into(),
            color: MdColor::Marker,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }

    /// Push one run of text, splitting on newlines (each becomes its own
    /// line) and merging a run that shares the previous run's exact style.
    fn push_text(&mut self, text: &str) {
        let mut first = true;
        for segment in text.split('\n') {
            if !first {
                self.finalize();
            }
            first = false;
            self.push_run(segment);
        }
    }

    /// Push one run (no newlines) into the current line, merging when the
    /// style is unchanged.
    fn push_run(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // Inside a table the text belongs to a cell, not a line.
        if let Some(table) = self.table.as_mut() {
            if let Some(cell) = table.current.last_mut() {
                cell.push_str(text);
            }
            return;
        }
        // A table's cell text arrives before any span machinery is wanted;
        // normal runs get their line's marker first.
        self.ensure_prefix();
        let color = self.color();
        // A heading is always bold; fold that into the span's bold flag so the
        // two renderers treat it identically.
        let bold = self.bold || self.heading.is_some();
        let style = MdSpan {
            text: String::new(),
            color,
            bold,
            italic: self.italic,
            underline: self.link,
            strike: self.strike,
        };
        push_run(&mut self.current, text, &style);
    }

    /// Emit the current line's marker (the blockquote prefix, then the pending
    /// list/code marker) once, and set the hanging indent for continuations.
    fn ensure_prefix(&mut self) {
        if self.prefixed {
            return;
        }
        self.prefixed = true;
        let mut prefix_width = 0usize;
        if self.quote > 0 {
            let prefix = "> ".repeat(self.quote);
            prefix_width += prefix.chars().count();
            self.current.push(Self::marker(prefix));
        }
        if let Some((nesting, marker)) = self.pending.take() {
            // Nesting is structural indentation, never span text: the wrapper
            // drops leading whitespace, and structure must survive it.
            self.indent = nesting;
            prefix_width += marker.chars().count();
            self.current.push(Self::marker(marker));
        }
        self.hang = self.indent + prefix_width;
    }

    /// Separate two blocks with a blank line (never leading, never doubled).
    fn blank(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        if self.lines.last().is_some_and(|line| !line.is_blank()) {
            self.lines.push(MdLine::flat(Vec::new()));
        }
    }

    /// End the current line (skipping it when it is empty), and start the next
    /// one with the marker its block requires.
    fn finalize(&mut self) {
        if self.current.iter().any(|span| !span.text.is_empty()) {
            self.lines.push(MdLine::hanging(
                std::mem::take(&mut self.current),
                self.indent,
                self.hang,
            ));
        } else {
            self.current.clear();
        }
        self.indent = 0;
        self.hang = 0;
        self.prefixed = false;
        if self.code_block {
            self.pending = Some((0, "| ".to_owned()));
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(end) => self.end(end),
            Event::Text(text) => self.push_text(&text),
            // Inline code is styled as code (cyan), not by the surrounding role.
            Event::Code(text) => {
                self.inline_code = true;
                self.push_run(&text);
                self.inline_code = false;
            }
            // A task list's box replaces the bullet the item opened with.
            Event::TaskListMarker(checked) => {
                if !self.code_block {
                    let nesting = self.pending.as_ref().map_or(0, |(depth, _)| *depth);
                    self.pending = Some((
                        nesting,
                        if checked {
                            "[x] ".to_owned()
                        } else {
                            "[ ] ".to_owned()
                        },
                    ));
                }
            }
            // A soft break is a *space* in CommonMark: the model's own line
            // wrapping must not chop the rendered prose.
            Event::SoftBreak => {
                if let Some(table) = self.table.as_mut() {
                    // A cell's own line break is a word break, not a line
                    // break: dropping it glued two words together.
                    if let Some(cell) = table.current.last_mut() {
                        cell.push(' ');
                    }
                } else {
                    self.push_run(" ");
                }
            }
            Event::HardBreak => self.finalize(),
            Event::Rule => {
                // Horizontal rule: a dim line of dashes.
                self.blank();
                self.finalize();
                self.lines
                    .push(MdLine::flat(vec![Self::marker("─".repeat(16))]));
                self.blank();
            }
            // HTML and any other events are dropped: the answer is rendered
            // from its structure, not from raw HTML.
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Heading { level, .. } => {
                self.blank();
                let depth = match level {
                    pulldown_cmark::HeadingLevel::H1 => 1u8,
                    pulldown_cmark::HeadingLevel::H2 => 2,
                    pulldown_cmark::HeadingLevel::H3 => 3,
                    pulldown_cmark::HeadingLevel::H4 => 4,
                    pulldown_cmark::HeadingLevel::H5 => 5,
                    pulldown_cmark::HeadingLevel::H6 => 6,
                };
                self.heading = Some(depth);
                // The marker makes the level legible; the colour scales with
                // it (h1 bright, h2 magenta, h3+ yellow).
                let marker = format!("{} ", "#".repeat(depth as usize));
                self.hang = marker.chars().count();
                self.prefixed = true;
                self.current.push(Self::marker(marker));
            }
            // A paragraph inside a list item is that item's own text: a blank
            // line there would split one list into many. Between top-level
            // blocks it is the spacer that makes an answer readable.
            Tag::Paragraph => {
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            Tag::BlockQuote(_) => {
                self.blank();
                self.quote += 1;
            }
            Tag::Emphasis => self.italic = true,
            Tag::Strong => self.bold = true,
            Tag::Strikethrough => self.strike = true,
            Tag::Link { .. } => self.link = true,
            Tag::CodeBlock(kind) => {
                self.blank();
                self.finalize();
                self.code_block = true;
                // A fenced block may name its language; it is shown as a dim
                // label so a reader knows what they are looking at.
                if let CodeBlockKind::Fenced(lang) = &kind {
                    let lang = lang.trim();
                    if !lang.is_empty() {
                        self.lines
                            .push(MdLine::flat(vec![Self::marker(format!("· {lang}"))]));
                    }
                }
                self.pending = Some((0, "| ".to_owned()));
            }
            Tag::List(start) => {
                // A nested list continues its parent (a blank line here would
                // split one list into two); an outer list opens a new block.
                if self.lists.is_empty() {
                    self.blank();
                }
                self.lists.push(ListState {
                    ordered: start.is_some(),
                    next: start.unwrap_or(1),
                });
            }
            Tag::Item => {
                self.finalize();
                let depth = self.lists.len().saturating_sub(1);
                let marker = match self.lists.last_mut() {
                    Some(list) if list.ordered => {
                        let number = list.next;
                        list.next += 1;
                        format!("{number}. ")
                    }
                    _ => "• ".to_owned(),
                };
                self.pending = Some((2 * depth, marker));
            }
            Tag::Table(_) => {
                self.blank();
                self.table = Some(Table::default());
            }
            Tag::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.in_head = true;
                }
            }
            Tag::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.current.clear();
                }
            }
            Tag::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.current.push(String::new());
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Heading { .. } => {
                self.finalize();
                self.heading = None;
            }
            TagEnd::Paragraph => self.finalize(),
            TagEnd::Emphasis => self.italic = false,
            TagEnd::Strong => self.bold = false,
            TagEnd::Strikethrough => self.strike = false,
            TagEnd::Link => self.link = false,
            TagEnd::CodeBlock => {
                self.finalize();
                self.code_block = false;
                self.pending = None;
            }
            TagEnd::BlockQuote(_) => {
                self.finalize();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::Item => self.finalize(),
            TagEnd::List(_) => {
                self.finalize();
                self.lists.pop();
                // Only an outermost list ends a block; a nested one continues
                // its parent (a blank line here split one list in two).
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            TagEnd::TableCell => {}
            TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    let row = std::mem::take(&mut table.current);
                    table.rows.push(row);
                    if table.in_head {
                        table.head_rows += 1;
                    }
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.in_head = false;
                    // This parser emits a table's header cells *without* a
                    // `TableRow` around them, so they are flushed here (the
                    // guard covers a future version that adds the row).
                    if table.current.iter().any(|cell| !cell.is_empty()) {
                        let row = std::mem::take(&mut table.current);
                        table.rows.push(row);
                        table.head_rows += 1;
                    }
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.emit_table(table);
                }
            }
            _ => {}
        }
    }

    /// Emit a collected table as aligned, two-space-separated columns with a
    /// dashed rule under its header rows.
    ///
    /// Everything here is measured in **screen columns**: a cell's padding
    /// uses [`display_width`] (a CJK glyph or an emoji is two). Task 156
    /// (DC-045's amendment):
    ///
    /// - **A** — a column is as wide as its widest cell needs, with no fixed
    ///   per-cell cap (the old `CELL_CAP` cut every long cell at 40 columns
    ///   even when the row had room to spare);
    /// - **B** — the table is laid out to the width it is given, which the app
    ///   passes as the **terminal** width minus the answer indent, *not* the
    ///   `ui.text_width` cap: a table is structured data, and capping it at
    ///   100 columns on a wide terminal wasted half the row;
    /// - **C** — when the columns still do not fit, the widest are shrunk
    ///   (fair, down to [`MIN_COLUMN`]) and their cells **wrap** onto
    ///   continuation rows instead of being cut with an ellipsis. Every cell is
    ///   shown in full; a table is never truncated.
    ///
    /// The rows are emitted as [`MdLine::preformatted`] so the renderer never
    /// re-wraps them (which would shatter the columns): a table may be wider
    /// than the prose block beside it.
    ///
    /// No box glyphs: `│`/`┼` are East-Asian-width ambiguous and would
    /// misalign on some terminals. Two spaces separate the columns.
    fn emit_table(&mut self, table: Table) {
        if table.rows.is_empty() {
            return;
        }
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        // A: the natural width of every column, with no per-cell cap.
        let mut widths = vec![0usize; columns];
        for row in &table.rows {
            for (index, cell) in row.iter().enumerate() {
                widths[index] = widths[index].max(display_width(cell));
            }
        }
        // The live overlay's window may have lost the widest cells above its
        // cut; the turn's own maxima (task 125) keep the column as wide as the
        // whole table is, so the live layout equals the committed one. Only
        // the first table in the parse consumes them (the preamble's table).
        if let Some(maxima) = self.table_maxima.take() {
            for (index, width) in widths.iter_mut().enumerate() {
                *width = (*width).max(maxima.get(index).copied().unwrap_or(0));
            }
        }
        // Fit the available width by shrinking the widest column, one cell at
        // a time (fair: the widest gives first). A shrunk column's cells wrap
        // (C) rather than being cut; the floor keeps it readable.
        let separators = 2 * columns.saturating_sub(1);
        let available = if self.width == 0 {
            usize::MAX
        } else {
            self.width.saturating_sub(separators)
        };
        while widths.iter().sum::<usize>() > available {
            let widest = widths
                .iter()
                .enumerate()
                .filter(|(_, width)| **width > MIN_COLUMN)
                .max_by_key(|(_, width)| **width)
                .map(|(index, _)| index);
            match widest {
                Some(index) => widths[index] -= 1,
                // Every column is at the floor: a pathological table (more
                // columns than the row can hold) cannot be made to fit. Its
                // rows are still emitted preformatted and may overrun the row.
                None => break,
            }
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            // C: wrap each cell to its column width (word-aware, hard-breaking
            // a word longer than the column), then emit as many physical rows
            // as the tallest cell needs — the shorter cells padded blank
            // beside it.
            let cells: Vec<Vec<String>> = (0..columns)
                .map(|index| {
                    let cell = row.get(index).map(String::as_str).unwrap_or("");
                    wrap_cell(cell, widths[index])
                })
                .collect();
            let height = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
            for line_index in 0..height {
                let mut spans: Vec<MdSpan> = Vec::new();
                for (index, column) in widths.iter().enumerate() {
                    let piece = cells[index]
                        .get(line_index)
                        .map(String::as_str)
                        .unwrap_or("");
                    let mut text = piece.to_owned();
                    if index + 1 < columns {
                        let pad = column.saturating_sub(display_width(piece));
                        text.push_str(&" ".repeat(pad + 2));
                    }
                    let style = MdSpan {
                        text: String::new(),
                        color: MdColor::Default,
                        bold: row_index < table.head_rows,
                        italic: false,
                        underline: false,
                        strike: false,
                    };
                    push_run(&mut spans, &text, &style);
                }
                self.lines.push(MdLine::preformatted(spans));
            }
            if row_index + 1 == table.head_rows {
                // The header rule.
                let mut rule = String::new();
                for (index, width) in widths.iter().enumerate() {
                    rule.push_str(&"─".repeat(*width));
                    if index + 1 < widths.len() {
                        rule.push_str("  ");
                    }
                }
                self.lines
                    .push(MdLine::preformatted(vec![Self::marker(rule)]));
            }
        }
        self.blank();
    }

    fn finish(self) -> Vec<MdLine> {
        let mut lines = self.lines;
        // Trim leading and trailing blank lines.
        while lines.first().is_some_and(|line| line.is_blank()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|line| line.is_blank()) {
            lines.pop();
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_one_default_span() {
        let md = parse("hello world");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0].spans.len(), 1);
        assert_eq!(md[0].spans[0].text, "hello world");
        assert_eq!(md[0].spans[0].color, MdColor::Default);
    }

    #[test]
    fn emphasis_produces_styled_spans() {
        let md = parse("a **bold** and *italic* ~~gone~~");
        assert_eq!(md.len(), 1);
        let spans = &md[0].spans;
        assert_eq!(spans[0].text, "a ");
        assert_eq!(spans[1].text, "bold");
        assert!(spans[1].bold);
        assert_eq!(spans[2].text, " and ");
        assert_eq!(spans[3].text, "italic");
        assert!(spans[3].italic);
        assert_eq!(spans[4].text, " ");
        assert_eq!(spans[5].text, "gone");
        assert!(spans[5].strike);
    }

    #[test]
    fn a_heading_keeps_its_level_marker_and_colour() {
        let md = parse("# Title");
        assert_eq!(md.len(), 1);
        // The `#` marker stays (dim), so the level is legible at a glance.
        assert_eq!(md[0].spans[0].text, "# ");
        assert_eq!(md[0].spans[0].color, MdColor::Marker);
        assert_eq!(md[0].spans[1].text, "Title");
        assert_eq!(md[0].spans[1].color, MdColor::Heading1);
        assert!(md[0].spans[1].bold);
        // Deeper levels step down in colour.
        assert_eq!(parse("## Two")[0].spans[1].color, MdColor::Heading2);
        assert_eq!(parse("### Three")[0].spans[1].color, MdColor::Heading3);
        assert_eq!(parse("### Three")[0].spans[0].text, "### ");
    }

    #[test]
    fn inline_code_is_cyan() {
        let md = parse("use `foo` here");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0].spans[0].text, "use ");
        assert_eq!(md[0].spans[1].text, "foo");
        assert_eq!(md[0].spans[1].color, MdColor::Code);
    }

    #[test]
    fn a_code_block_gets_a_bar_and_keeps_lines() {
        let md = parse("```\na\nb\n```");
        assert_eq!(md.len(), 2);
        assert_eq!(md[0].spans[0].text, "| ");
        assert_eq!(md[0].spans[0].color, MdColor::Marker);
        assert_eq!(md[0].spans[1].text, "a");
        assert_eq!(md[0].spans[1].color, MdColor::CodeBlock);
        assert_eq!(md[1].spans[0].text, "| ");
        assert_eq!(md[1].spans[1].text, "b");
    }

    #[test]
    fn a_fenced_block_names_its_language() {
        let md = parse("```rust\nlet x = 1;\n```");
        assert_eq!(md.len(), 2);
        assert_eq!(md[0].spans[0].text, "· rust");
        assert_eq!(md[0].spans[0].color, MdColor::Marker);
        assert_eq!(md[1].spans[1].text, "let x = 1;");
    }

    #[test]
    fn blocks_are_separated_by_a_blank_line() {
        let md = parse("first\n\nsecond");
        assert_eq!(md.len(), 3);
        assert!(
            md[1].is_blank(),
            "paragraphs run together without the spacer"
        );
        // A heading, its body and a list are all distinct blocks.
        let md = parse("# H\n\ntext\n\n- one\n- two");
        let blanks = md.iter().filter(|line| line.is_blank()).count();
        assert_eq!(blanks, 2, "heading/body/list spacing");
        // ...but a tight list's items stay adjacent.
        let md = parse("- one\n- two\n- three");
        assert!(md.iter().all(|line| !line.is_blank()));
    }

    #[test]
    fn an_ordered_list_keeps_its_numbers() {
        let md = parse("1. one\n2. two");
        assert_eq!(md.len(), 2);
        assert_eq!(md[0].spans[0].text, "1. ");
        assert_eq!(md[0].spans[1].text, "one");
        assert_eq!(md[1].spans[0].text, "2. ");
        // A list that starts at another number keeps the author's numbering.
        let md = parse("3. three\n4. four");
        assert_eq!(md[0].spans[0].text, "3. ");
        assert_eq!(md[1].spans[0].text, "4. ");
    }

    #[test]
    fn a_nested_list_is_indented() {
        let md = parse("- one\n  - deep\n- two");
        let texts: Vec<String> = md
            .iter()
            .map(|line| line.spans.iter().map(|s| s.text.clone()).collect())
            .collect();
        assert_eq!(texts[0], "• one");
        // The nesting lives in the line's indent, not in its text (leading
        // whitespace in a span would be dropped by the wrapper).
        assert_eq!(md[1].indent, 2);
        assert_eq!(md[1].hang, 4);
        assert_eq!(texts[1], "• deep");
        assert_eq!(texts[2], "• two");
        assert_eq!(md[2].indent, 0);
        // And it survives rendering.
        let rendered: Vec<String> = to_ratatui_lines(&md, 40)
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(rendered[1], "  • deep");
        // A deep item still wraps under its own text.
        let md = parse("- one\n  - alpha bravo charlie delta echo foxtrot");
        let lines = to_ratatui_lines(&md, 16);
        let render = |line: &ratatui::text::Line<'static>| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(render(&lines[1]), "  • alpha bravo");
        assert_eq!(render(&lines[2]), "    charlie");
    }

    #[test]
    fn a_task_list_shows_its_box() {
        let md = parse("- [x] done\n- [ ] todo");
        let texts: Vec<String> = md
            .iter()
            .map(|line| line.spans.iter().map(|s| s.text.clone()).collect())
            .collect();
        assert_eq!(texts[0], "[x] done");
        assert_eq!(texts[1], "[ ] todo");
    }

    #[test]
    fn a_soft_break_reflows_into_one_line() {
        // CommonMark joins a wrapped source line with a space: the model's own
        // line breaks must not chop the rendered prose.
        let md = parse("one two\nthree four");
        assert_eq!(md.len(), 1);
        let text: String = md[0].spans.iter().map(|s| s.text.clone()).collect();
        assert_eq!(text, "one two three four");
    }

    #[test]
    fn a_blockquote_gets_a_marker() {
        let md = parse("> quoted words");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0].spans[0].text, "> ");
        assert_eq!(md[0].spans[0].color, MdColor::Marker);
        assert_eq!(md[0].spans[1].text, "quoted words");
        assert_eq!(md[0].spans[1].color, MdColor::Quote);
    }

    #[test]
    fn a_wrapped_list_item_indents_under_its_text() {
        let md = parse("- alpha bravo charlie delta echo foxtrot");
        let lines = to_ratatui_lines(&md, 16);
        assert!(lines.len() > 1, "the item must wrap");
        let render = |line: &ratatui::text::Line<'static>| {
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(render(&lines[0]), "• alpha bravo");
        // The continuation starts under the text (two columns, the bullet's
        // width), never at column 0.
        assert_eq!(render(&lines[1]), "  charlie delta");
    }

    #[test]
    fn display_width_counts_screen_columns_not_chars() {
        // A CJK glyph is two cells; the variation selector in `⚠️` is none —
        // measuring by chars is what garbled a table.
        assert_eq!(display_width("ab"), 2);
        assert_eq!(display_width("日本"), 4);
        // A variation selector adds nothing; the sign's own width is the
        // table's business (and the library is the truth both targets share).
        // Standalone, the selector occupies nothing; after a glyph it selects
        // the *emoji* presentation, which is two cells wide (`⚠` alone is
        // one). Both facts matter for a table's padding.
        assert_eq!(display_width("\u{fe0f}"), 0);
        assert_eq!(display_width("\u{26a0}"), 1);
        assert_eq!(display_width("\u{26a0}\u{fe0f}"), 2);
        assert_eq!(display_width("\u{2705}"), 2);
    }

    #[test]
    fn a_cell_wraps_at_spaces_and_hard_breaks_a_long_word() {
        // Breaks at the space; the pieces fit the width.
        assert_eq!(wrap_cell("hello world", 6), vec!["hello", "world"]);
        // A word longer than the column is hard-broken.
        assert_eq!(wrap_cell("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        // An empty cell still occupies one row (so it lines up beside its
        // neighbours).
        assert_eq!(wrap_cell("", 6), vec![String::new()]);
        // Every piece fits the column.
        for piece in wrap_cell("a bb ccc dddd", 5) {
            assert!(display_width(&piece) <= 5, "piece too wide: {piece:?}");
        }
    }

    #[test]
    fn a_wide_glyph_table_stays_aligned() {
        let md = parse_with_width(
            "| a | b |\n| --- | --- |\n| \u{2705} | yes |\n| \u{65e5}\u{672c}\u{8a9e} | no |\n",
            40,
        );
        let text = |line: &MdLine| {
            line.spans
                .iter()
                .map(|s| s.text.clone())
                .collect::<String>()
        };
        // The second column starts at the same screen column on every row
        // (the header's first cell is padded, so measuring a prefix by
        // splitting on spaces would lie).
        let cell_start = |line: &MdLine, needle: &str| {
            let whole = text(line);
            let byte = whole.find(needle).expect("cell text");
            display_width(&whole[..byte])
        };
        let body: Vec<MdLine> = md.iter().filter(|line| !line.is_blank()).cloned().collect();
        let offsets = [
            cell_start(&body[0], "b"),
            cell_start(&body[2], "yes"),
            cell_start(&body[3], "no"),
        ];
        assert!(
            offsets.windows(2).all(|pair| pair[0] == pair[1]),
            "{offsets:?}"
        );
        // The wide-glyph row is padded by *display* width (the char count of
        // its first cell is one, its width two).
        assert!(text(&body[2]).starts_with("\u{2705} "));
        assert!(text(&body[3]).starts_with("\u{65e5}\u{672c}\u{8a9e} "));
    }

    #[test]
    fn a_table_wider_than_the_width_wraps_its_cells() {
        let long = "a note long enough that it cannot possibly fit beside the other columns";
        let md = parse_with_width(
            &format!("| one | two | three |\n| --- | --- | --- |\n| a | b | {long} |\n"),
            40,
        );
        for line in md.iter().filter(|line| !line.is_blank()) {
            let whole: String = line.spans.iter().map(|s| s.text.clone()).collect();
            assert!(
                display_width(&whole) <= 40,
                "row too wide: {whole:?} ({})",
                display_width(&whole)
            );
        }
        // Task 156: the long cell is *wrapped* onto continuation rows, never
        // cut with an ellipsis — the whole table is shown.
        let all: String = md
            .iter()
            .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
            .collect();
        assert!(!all.contains('…'), "a table is never truncated: {all:?}");
        for word in long.split(' ') {
            assert!(all.contains(word), "lost {word:?} in {all:?}");
        }
    }

    #[test]
    fn a_long_cell_is_not_cut_when_the_row_has_room() {
        // Task 156 (A): no fixed per-cell cap — a cell that fits the table's
        // width is shown in full, however long.
        let cell = "x".repeat(60);
        let md = parse_with_width(&format!("| a | b |\n| --- | --- |\n| {cell} | y |\n"), 200);
        let all: String = md
            .iter()
            .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
            .collect();
        assert!(all.contains(&cell), "the long cell was cut: {all:?}");
        assert!(!all.contains('…'), "{all:?}");
    }

    #[test]
    fn a_table_row_is_not_re_wrapped_by_the_renderer() {
        // Task 156 (B): a table is laid out to the terminal width while prose
        // keeps `ui.text_width`; the renderer must emit a table row verbatim,
        // even when it is wider than the wrap width it is given.
        let md = parse_with_width(
            "| aaaaaaaaaaaaaaaaaaaa | b |\n| --- | --- |\n| one two three | x |\n",
            60,
        );
        let ansi = to_ansi_lines_wrapped(&md, 20);
        let row = ansi
            .iter()
            .find(|line| line.contains("one two three"))
            .expect("the row");
        assert!(
            row.trim_end().ends_with('x'),
            "the row was re-wrapped: {row:?}"
        );
        let ui_row = to_ratatui_lines(&md, 20)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .find(|text| text.contains("one two three"))
            .expect("the ui row");
        assert!(
            ui_row.trim_end().ends_with('x'),
            "the ui row was re-wrapped: {ui_row:?}"
        );
    }

    #[test]
    fn a_table_renders_as_aligned_columns() {
        let md = parse("| name | status |\n| --- | --- |\n| foo | ok |\n");
        let texts: Vec<String> = md
            .iter()
            .map(|line| line.spans.iter().map(|s| s.text.clone()).collect())
            .collect();
        // The header, a dashed rule, then the row — columns padded to align.
        assert!(texts[0].starts_with("name  status"), "{texts:?}");
        assert!(texts[1].starts_with('─'), "{texts:?}");
        assert!(texts[2].starts_with("foo   ok"), "{texts:?}");
        // The header is bold; the body is not.
        let header_bold = md[0].spans.iter().any(|span| span.bold);
        assert!(header_bold);
    }

    #[test]
    fn a_link_is_blue_and_underlined() {
        let md = parse("see [site](https://x)");
        assert_eq!(md.len(), 1);
        let spans = &md[0].spans;
        assert_eq!(spans[0].text, "see ");
        assert_eq!(spans[1].text, "site");
        assert_eq!(spans[1].color, MdColor::Link);
        assert!(spans[1].underline);
    }

    #[test]
    fn a_list_item_gets_a_bullet() {
        let md = parse("- one\n- two");
        assert_eq!(md.len(), 2);
        assert_eq!(md[0].spans[0].text, "• ");
        assert_eq!(md[0].spans[0].color, MdColor::Marker);
        assert_eq!(md[0].spans[1].text, "one");
        assert_eq!(md[1].spans[1].text, "two");
    }

    #[test]
    fn leading_and_trailing_blanks_are_trimmed() {
        let md = parse("\n\nhello\n\n");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0].spans[0].text, "hello");
    }

    #[test]
    fn to_ratatui_lines_wraps_to_width() {
        let md = parse("aaaa bbbb cccc dddd");
        let lines = to_ratatui_lines(&md, 11);
        // "aaaa bbbb" (9) fits; "cccc dddd" (9) fits on the next line.
        assert_eq!(lines.len(), 2);
        let first: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        let second: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(first, "aaaa bbbb");
        assert_eq!(second, "cccc dddd");
        for line in &lines {
            let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            assert!(width <= 11, "line too wide: {width}");
        }
    }

    #[test]
    fn to_ratatui_lines_hard_breaks_long_words() {
        let md = parse(&"x".repeat(25));
        let lines = to_ratatui_lines(&md, 10);
        assert_eq!(lines.len(), 3);
        for line in &lines {
            let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            assert!(width <= 10, "line too wide: {width}");
        }
    }

    #[test]
    fn to_ansi_lines_emits_sgr_and_resets() {
        let md = parse("a **bold**");
        let lines = to_ansi_lines_wrapped(&md, 400);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("a \x1b[1m"));
        assert!(lines[0].contains("bold"));
        assert!(lines[0].ends_with("\x1b[0m"));
    }

    #[test]
    fn to_ansi_lines_colours_headings_and_code() {
        let md = parse("# H\n`c`");
        let lines = to_ansi_lines_wrapped(&md, 400);
        // Heading marker (dim, 90) then bold (1) + bright white (97) text.
        assert!(
            lines[0].starts_with("\x1b[90m# \x1b[97;1mH\x1b[0m"),
            "{:?}",
            lines[0]
        );
        // ...and a blank line separates the heading from the paragraph.
        assert!(lines[1].is_empty());
        // Inline code stays cyan (36).
        assert!(lines[2].starts_with("\x1b[36mc\x1b[0m"), "{:?}", lines[2]);
    }

    #[test]
    fn to_ansi_lines_wrapped_indents_a_wrapped_item_like_the_overlay() {
        let md = parse("- alpha bravo charlie delta echo");
        let ansi = to_ansi_lines_wrapped(&md, 16);
        assert!(ansi.len() > 1);
        assert!(strip_sgr(&ansi[0]).starts_with("• alpha bravo"));
        assert!(
            strip_sgr(&ansi[1]).starts_with("  charlie"),
            "{:?}",
            ansi[1]
        );
    }

    /// Strip every ANSI SGR sequence (`\x1b[...m`) from `s`.
    fn strip_sgr(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' && chars.peek() == Some(&'[') {
                chars.next(); // consume '['
                for c2 in chars.by_ref() {
                    if c2 == 'm' {
                        break;
                    }
                }
                continue;
            }
            out.push(c);
        }
        out
    }

    // --- overlay_tail: bounded suffix for the live overlay ---

    fn raw_lines(text: &str) -> usize {
        text.bytes().filter(|&b| b == b'\n').count() + 1
    }

    #[test]
    fn overlay_tail_short_text_is_the_whole_text() {
        let text = "one\ntwo\n\nthree";
        assert_eq!(overlay_tail(text, 10), text);
    }

    #[test]
    fn overlay_tail_starts_at_a_blank_line_boundary() {
        let mut text = String::new();
        for i in 0..100 {
            text.push_str(&format!("paragraph {i}\n\n"));
        }
        let tail = overlay_tail(&text, 10);
        // The window is at most `min_lines` raw lines long…
        assert!(raw_lines(tail) <= 10, "window too large: {tail:?}");
        // …begins on a content line (never mid-blank), and keeps the end.
        assert!(!tail.starts_with('\n'), "{tail:?}");
        assert!(
            text.ends_with(tail),
            "the tail must end with the answer end"
        );
        // The first paragraph of the window is a real one (boundary cut, not
        // a mid-paragraph cut).
        assert!(tail.starts_with("paragraph "), "{tail:?}");
    }

    #[test]
    fn overlay_tail_without_boundaries_still_bounds_the_window() {
        // A single giant block (no blank lines): no clean cut exists, but the
        // window must still be bounded — the old whole-text fallback made the
        // live overlay re-parse the entire answer on every streaming frame.
        let text = (0..100)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = overlay_tail(&text, 10);
        assert!(raw_lines(tail) <= 10, "window too large: {tail:?}");
        assert!(text.ends_with(tail), "the tail must keep the answer end");
        assert!(tail.starts_with("line90"), "{tail:?}");
    }

    #[test]
    fn overlay_tail_keeps_the_last_lines_exactly() {
        let mut text = String::new();
        for i in 0..50 {
            text.push_str(&format!("- item {i}\n\n"));
        }
        let tail = overlay_tail(&text, 5);
        // The last raw line survives byte-for-byte.
        assert!(tail.ends_with("- item 49\n\n"), "{tail:?}");
    }

    #[test]
    fn overlay_tail_suffix_parse_matches_full_parse_tail() {
        // The reason the cut is safe: parsing from the boundary renders the
        // same tail lines as a full parse (for blank-line-separated blocks).
        let mut text = String::new();
        for i in 0..80 {
            text.push_str(&format!(
                "## Heading {i}\n\nsome body text {i} with words\n\n"
            ));
        }
        let full = to_ratatui_lines(&parse(&text), 40);
        let tail = overlay_tail(&text, 60);
        let partial = to_ratatui_lines(&parse(tail), 40);
        assert!(!partial.is_empty());
        let n = partial.len();
        assert_eq!(
            &full[full.len() - n..],
            &partial,
            "the visible tail must be identical to the full-parse tail"
        );
    }

    // --- task 011: the answer block's uniform indent ---

    #[test]
    fn indent_ratatui_lines_prefixes_non_blank_lines_only() {
        let lines = vec![
            Line::from("hello"),
            Line::default(),
            Line::from(vec![Span::styled(
                "bold",
                Style::default().add_modifier(Modifier::BOLD),
            )]),
        ];
        let indented = indent_ratatui_lines(lines);
        let text = |i: usize| {
            indented[i]
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(text(0), format!("{ANSWER_INDENT}hello"));
        assert_eq!(text(1), ""); // blanks stay blank
        assert_eq!(text(2), format!("{ANSWER_INDENT}bold"));
        // The indent is plain text; the styled span's style is untouched.
        assert_eq!(indented[2].spans[1].style.add_modifier, Modifier::BOLD);
    }

    #[test]
    fn indent_ansi_lines_prefixes_non_blank_lines_only() {
        let lines = vec![
            "hello".to_owned(),
            String::new(),
            "a\x1b[1mbold\x1b[0m".to_owned(),
        ];
        let indented = indent_ansi_lines(lines);
        // The rail carries the theme's dim grey and is reset before the
        // line's own text (DC-111).
        assert_eq!(
            indented[0],
            format!("\x1b[2;90m{ANSWER_INDENT}\x1b[0mhello")
        );
        assert_eq!(indented[1], "");
        // The rail's reset returns to the default, and the line's own SGR
        // still opens (and closes) after it.
        assert_eq!(
            indented[2],
            format!("\x1b[2;90m{ANSWER_INDENT}\x1b[0ma\x1b[1mbold\x1b[0m")
        );
    }

    #[test]
    fn indent_is_the_two_cell_lane_rail() {
        // Documented on `ANSWER_INDENT` (DC-111 supersedes task 011's two
        // spaces): the rail is the lane, and it is still exactly two cells,
        // so no width budget moved.
        assert_eq!(ANSWER_INDENT, "│ ");
        assert_eq!(ANSWER_INDENT.chars().count(), 2);
    }

    // --- task 125: the live window's block/inline context ---

    /// A context fed the whole text in one delta.
    fn context_of(text: &str) -> BlockContext {
        let mut context = BlockContext::new();
        context.feed(text);
        context
    }

    /// A rendered line's text.
    fn line_string(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// The live path's lines for `text`: the window, the parse (with its
    /// table maxima), the render, and the preamble's own rows dropped —
    /// exactly what `compose_overlay` and `push_panel_window` do.
    fn live_lines(
        text: &str,
        context: &BlockContext,
        min_lines: usize,
        width: usize,
    ) -> Vec<Line<'static>> {
        let window = context.overlay_window(text, min_lines);
        let maxima = (!window.table_maxima.is_empty()).then_some(window.table_maxima.as_slice());
        let md = parse_windowed(&window.text, width, maxima);
        let mut lines = to_ratatui_lines(&md, width);
        lines.drain(..window.preamble_lines.min(lines.len()));
        lines
    }

    fn live_rows(
        text: &str,
        context: &BlockContext,
        min_lines: usize,
        width: usize,
    ) -> Vec<String> {
        live_lines(text, context, min_lines, width)
            .iter()
            .map(line_string)
            .collect()
    }

    /// The full parse's rows — the committed reference the live tail must
    /// agree with (DC-045).
    fn full_rows(text: &str, width: usize) -> Vec<String> {
        to_ratatui_lines(&parse_with_width(text, width), width)
            .iter()
            .map(line_string)
            .collect()
    }

    /// The window's rows must be the *tail* of the full parse's rows.
    fn assert_live_tail_is_the_full_tail(text: &str, min_lines: usize, width: usize) {
        let full = full_rows(text, width);
        let live = live_rows(text, &context_of(text), min_lines, width);
        assert!(!live.is_empty(), "the live window rendered nothing");
        let n = live.len();
        assert!(
            n <= full.len(),
            "the window is longer than the answer: {live:?}"
        );
        assert_eq!(
            &full[full.len() - n..],
            &live[..],
            "the live tail must equal the full parse's tail"
        );
    }

    #[test]
    fn the_context_reports_an_open_fence_and_its_info_string() {
        let open = context_of("```rust\nlet x = 1;\n");
        assert_eq!(open.state.fence, Some(('`', "rust".to_owned())));
        // A bare fence carries an empty info string…
        assert_eq!(
            context_of("```\ncode\n").state.fence,
            Some(('`', String::new()))
        );
        // …and a closing delimiter ends it.
        assert_eq!(context_of("```rust\ncode\n```\n").state.fence, None);
        // A tilde fence is a fence too.
        assert_eq!(
            context_of("~~~sh\nx\n").state.fence,
            Some(('~', "sh".to_owned()))
        );
    }

    #[test]
    fn the_context_reports_an_open_table_with_its_header() {
        let context = context_of("| name | status |\n| --- | --- |\n| a | ok |\n");
        assert_eq!(
            context.state.table,
            Some(vec!["name".to_owned(), "status".to_owned()])
        );
        // A row line that is never followed by a delimiter row is prose, not a
        // table.
        assert_eq!(
            context_of("| not | a table |\njust text\n").state.table,
            None
        );
        // …and a blank line after the table closes it.
        assert_eq!(
            context_of("| a | b |\n| --- | --- |\n| 1 | 2 |\n\ntext\n")
                .state
                .table,
            None
        );
    }

    #[test]
    fn the_context_reports_an_open_indented_code_block() {
        let context = context_of("text\n\n    code one\n    code two\n");
        assert!(context.state.indented, "{:?}", context.state);
        // An indented line inside a paragraph is a lazy continuation, not code.
        assert!(!context_of("a paragraph\n    more of it\n").state.indented);
    }

    #[test]
    fn the_context_reports_a_blockquote_depth() {
        assert_eq!(context_of("> quoted\n").state.quote, 1);
        assert_eq!(context_of("> > deep\n").state.quote, 2);
        // A lazy continuation keeps the depth; a blank line ends it.
        assert_eq!(context_of("> quoted\nlazily continued\n").state.quote, 1);
        assert_eq!(context_of("> quoted\n\nafter\n").state.quote, 0);
    }

    #[test]
    fn the_context_reports_a_nested_list_marker() {
        let context = context_of("- one\n  - deep\n- two\n");
        // The last line is a top-level item again…
        assert_eq!(context.state.list, Some((0, "- ".to_owned())));
        // …and the nesting of the line before it is visible at its own line.
        assert_eq!(
            context.state_at_line(2).list,
            Some((2, "- ".to_owned())),
            "the nested item's marker and indentation"
        );
        // An ordered item keeps its number in the marker.
        assert_eq!(
            context_of("3. three\n").state.list,
            Some((0, "3. ".to_owned()))
        );
    }

    #[test]
    fn the_context_tracks_the_inline_delimiters_across_lines() {
        let context = context_of("a **bold opener\nand its text\n");
        assert!(context.state.inline.strong, "{:?}", context.state.inline);
        assert_eq!(context.state.inline.opener(), "**");
        // A closer empties it again.
        assert!(context_of("**bold**\n").state.inline.is_empty());
        // `` `code `` and `*italic` are tracked too.
        assert_eq!(context_of("a `code span\n").state.inline.opener(), "`");
        assert_eq!(context_of("an *italic\n").state.inline.opener(), "*");
        // `2 * 3` is not a construct.
        assert!(context_of("2 * 3 * 4\n").state.inline.is_empty());
    }

    #[test]
    fn feeding_in_deltas_equals_feeding_at_once() {
        let text = "intro\n\n```rust\nlet x = 1;\nlet y = 2;\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n";
        let at_once = context_of(text);
        let mut in_deltas = BlockContext::new();
        for chunk in text.as_bytes().chunks(3) {
            in_deltas.feed(std::str::from_utf8(chunk).expect("ascii"));
        }
        assert_eq!(at_once.state, in_deltas.state);
        assert_eq!(at_once.lines, in_deltas.lines);
        assert_eq!(at_once.table_maxima, in_deltas.table_maxima);
    }

    #[test]
    fn a_cut_fence_renders_like_the_full_parse() {
        let body: String = (0..60).map(|i| format!("let x{i} = {i};\n")).collect();
        let text = format!("```rust\n{body}```\n");
        assert_live_tail_is_the_full_tail(&text, 10, 40);
        let live = live_rows(&text, &context_of(&text), 10, 40);
        // The code bar is back, one statement per row — the joined paragraph
        // the owner saw is gone.
        assert!(live.len() >= 5, "{live:?}");
        assert!(
            live.iter().all(|row| row.starts_with("| let x")),
            "{live:?}"
        );
    }

    #[test]
    fn a_cut_bare_fence_renders_like_the_full_parse() {
        // No info string: the preamble contributes no label row at all.
        let body: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let text = format!("```\n{body}```\n");
        assert_live_tail_is_the_full_tail(&text, 8, 40);
    }

    #[test]
    fn a_cut_table_renders_like_the_full_parse() {
        let mut text = String::from("| name | status |\n| --- | --- |\n");
        text.push_str("| a_very_long_name_indeed | ok |\n");
        for i in 2..40 {
            text.push_str(&format!("| row{i} | ok |\n"));
        }
        assert_live_tail_is_the_full_tail(&text, 10, 60);
        let live = live_rows(&text, &context_of(&text), 10, 60);
        assert!(!live.iter().any(|row| row.contains('|')), "{live:?}");
    }

    #[test]
    fn a_cut_indented_code_block_renders_like_the_full_parse() {
        let body: String = (0..30).map(|i| format!("    code line {i}\n")).collect();
        let text = format!("text\n\n{body}");
        assert_live_tail_is_the_full_tail(&text, 8, 40);
    }

    #[test]
    fn a_cut_blockquote_renders_like_the_full_parse() {
        // Hard breaks keep one source line per rendered row, so the tail can
        // be compared row for row.
        let body: String = (0..30).map(|i| format!("> quoted line {i}  \n")).collect();
        let text = format!("intro\n\n{body}");
        assert_live_tail_is_the_full_tail(&text, 8, 40);
        let live = live_rows(&text, &context_of(&text), 8, 40);
        assert!(live.iter().all(|row| row.starts_with("> ")), "{live:?}");
    }

    #[test]
    fn a_cut_nested_list_renders_like_the_full_parse() {
        let mut text = String::from("intro\n\n");
        for i in 0..30 {
            text.push_str(&format!("- item {i}\n  - nested {i}\n"));
        }
        assert_live_tail_is_the_full_tail(&text, 8, 40);
        let live = live_rows(&text, &context_of(&text), 8, 40);
        assert!(
            live.iter().any(|row| row.starts_with("  • nested")),
            "{live:?}"
        );
    }

    #[test]
    fn an_emphasis_that_opened_above_the_cut_stays_bold() {
        let text = "intro\n\n**bold text that opened above the cut\nand continues here**\n";
        let live = live_lines(text, &context_of(text), 2, 60);
        assert_eq!(
            live.len(),
            1,
            "{:?}",
            live.iter().map(line_string).collect::<Vec<_>>()
        );
        // The trailing `**` is no longer printed literally, and the text is
        // bold — the whole point of the inline preamble.
        assert_eq!(line_string(&live[0]), "and continues here");
        // The words are bold (the separator spaces are deliberately plain).
        assert!(
            live[0]
                .spans
                .iter()
                .filter(|span| !span.content.trim().is_empty())
                .all(|span| span.style.add_modifier.contains(Modifier::BOLD)),
            "not bold: {:?}",
            live[0].spans
        );
    }

    #[test]
    fn an_unmatched_link_opener_above_the_cut_is_re_opened() {
        let text = "see [the docs\nand the target](https://example.com) here\n";
        // `min_lines = 2`: the answer's trailing newline makes its last raw
        // line empty, so the window is the two lines before it.
        let live = live_rows(text, &context_of(text), 2, 60);
        assert_eq!(live.len(), 1, "{live:?}");
        assert_eq!(live[0], "and the target here");
        let lines = live_lines(text, &context_of(text), 2, 60);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.style.add_modifier.contains(Modifier::UNDERLINED)),
            "the link is not underlined: {:?}",
            lines[0].spans
        );
    }

    // --- the trailing-delimiter polish (step 4) ---

    #[test]
    fn an_incomplete_marker_is_hidden_live_and_kept_in_the_commit() {
        let text = "here is **bold text with no closer yet";
        // Live: the dangling `**` is dropped, so the words show plain.
        assert_eq!(
            live_rows(text, &context_of(text), 10, 80),
            vec!["here is bold text with no closer yet".to_owned()]
        );
        // Committed: the bytes are untouched — the marker is still in the
        // answer, and the commit renders it (DC-045's exception, exactly).
        let committed = to_ansi_lines_wrapped(&parse_with_width(text, 80), 80);
        assert!(committed[0].contains("**"), "{:?}", committed[0]);
    }

    #[test]
    fn a_complete_construct_is_never_polished() {
        let none = Inline::default();
        assert_eq!(polish_last_line("a **bold** word", none), "a **bold** word");
        assert_eq!(polish_last_line("a `code` word", none), "a `code` word");
        assert_eq!(polish_last_line("2 * 3 * 4", none), "2 * 3 * 4");
        assert_eq!(polish_last_line("snake_case_name", none), "snake_case_name");
        // A closer that closes a construct opened *above* the cut is kept.
        let seeded = Inline {
            strong: true,
            ..Inline::default()
        };
        assert_eq!(polish_last_line("more**", seeded), "more**");
        // …and the window's own last line is the only one touched.
        let window = "a **bold** opener\nand a `dangling one";
        let polished = polish_window(window, none);
        assert!(polished.contains("**bold**"), "{polished:?}");
        assert!(!polished.contains("`dangling"), "{polished:?}");
    }

    #[test]
    fn the_polish_never_touches_a_fence_or_a_table_line() {
        // A fence's last line is code: `let v = *p;` must survive (the window
        // is cut inside the fence, so its label row is the preamble's).
        let body: String = (0..20).map(|i| format!("let x{i} = {i};\n")).collect();
        let code = format!("```rust\n{body}let v = *p;\n");
        let context = context_of(&code);
        let live = live_rows(&code, &context, 4, 40);
        assert!(live.len() >= 3, "{live:?}");
        assert!(live.iter().any(|row| row == "| let v = *p;"), "{live:?}");
        // A table cell's `*` is literal text too.
        let table = "| a | b |\n| --- | --- |\n| *p | ok |\n";
        let live = live_rows(table, &context_of(table), 10, 40);
        assert!(live.iter().any(|row| row.contains("*p")), "{live:?}");
        // A fence delimiter is not an inline code span.
        assert_eq!(polish_window("```rust", Inline::default()), "```rust");
    }

    // --- the monotonic column widths (step 5) ---

    #[test]
    fn a_table_whose_wide_cell_scrolled_off_keeps_its_column_width() {
        let mut text = String::from("| name | status |\n| --- | --- |\n");
        text.push_str("| a_very_long_name_indeed | ok |\n");
        for i in 2..20 {
            text.push_str(&format!("| row{i} | ok |\n"));
        }
        let live = live_rows(&text, &context_of(&text), 5, 60);
        assert!(live.len() >= 4, "{live:?}");
        for row in &live {
            let base = row.len() - row.trim_start().len();
            let status = row.find("ok").expect("the status column");
            assert_eq!(
                status - base,
                "a_very_long_name_indeed".len() + 2,
                "the widest cell's width was lost: {row:?}"
            );
        }
        // Without the maxima the window narrows to the rows it can see — the
        // flicker the card forbids (this is the pre-change live path: the
        // window parsed on its own).
        let context = context_of(&text);
        let window = context.overlay_window(&text, 5);
        let without = to_ratatui_lines(&parse_with_width(&window.text, 60), 60);
        let row = without
            .iter()
            .map(line_string)
            .find(|row| row.starts_with("row1"))
            .expect("a body row");
        let base = row.len() - row.trim_start().len();
        assert_ne!(
            row.find("ok").expect("status") - base,
            "a_very_long_name_indeed".len() + 2
        );
    }

    // --- the committed bytes are the reference (step 6) ---

    #[test]
    fn the_windowed_parse_is_the_plain_parse_without_maxima() {
        let text = "# H\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n- one\n- two\n\n```rust\nlet x = 1;\n```\n";
        assert_eq!(
            to_ansi_lines_wrapped(&parse_with_width(text, 40), 40),
            to_ansi_lines_wrapped(&parse_windowed(text, 40, None), 40)
        );
    }

    #[test]
    fn a_window_that_cut_nothing_is_the_answer_itself() {
        // The live view of a short answer is the answer's own bytes: no
        // preamble, no maxima, and nothing dropped.
        let text = "one\n\ntwo\n";
        let context = context_of(text);
        let window = context.overlay_window(text, 100);
        assert!(!window.clipped);
        assert_eq!(window.text, text);
        assert_eq!(window.preamble_lines, 0);
        assert!(window.table_maxima.is_empty());
        // …and its rows are the full parse's rows, byte for byte.
        assert_eq!(full_rows(text, 40), live_rows(text, &context, 100, 40));
    }

    #[test]
    fn a_clipped_window_keeps_the_answer_ending_exactly() {
        // The DC-045 agreement property the existing tail test protects: the
        // live text still ends at the answer's end (plus the preamble in
        // front of it).
        let mut text = String::new();
        for i in 0..80 {
            text.push_str(&format!(
                "## Heading {i}\n\nsome body text {i} with words\n\n"
            ));
        }
        let context = context_of(&text);
        let window = context.overlay_window(&text, 60);
        assert!(window.clipped);
        assert!(
            window.text.ends_with(&text[text.len() - 20..]),
            "{}",
            window.text
        );
        assert_eq!(
            full_rows(&text, 40).last(),
            live_rows(&text, &context, 60, 40).last()
        );
    }

    // --- the performance budget (DC-069's measurement, task 125) ---

    /// A ~150k-character answer of the shape the owner streams.
    fn big_answer(blocks: usize) -> String {
        let mut text = String::new();
        for i in 0..blocks {
            text.push_str(&format!("Paragraph {i}: {}\n\n", "word ".repeat(60)));
            let body: String = (0..120).map(|j| format!("let x{j} = {j};\n")).collect();
            text.push_str(&format!("```rust\n{body}```\n"));
        }
        text
    }

    #[test]
    fn the_windowed_parse_stays_flat_at_150k_characters() {
        let big = big_answer(80);
        assert!(big.len() > 150_000, "{} chars", big.len());
        let context = context_of(&big);
        let at = std::time::Instant::now();
        let live = live_rows(&big, &context, 24, 78);
        let windowed = at.elapsed();
        let at = std::time::Instant::now();
        let full = full_rows(&big, 78);
        let whole = at.elapsed();
        assert!(!live.is_empty());
        assert!(full.len() > live.len());
        // O(window), not O(answer): the window is a few dozen rows of a 150k
        // answer, so it must be an order of magnitude cheaper than the parse
        // DC-069 removed from the frame path.
        assert!(
            windowed * 10 < whole,
            "windowed {windowed:?} vs full {whole:?} at {} chars",
            big.len()
        );
        // …and it must not grow with the answer either: the same window of a
        // ten-times-shorter answer costs the same.
        let small = big_answer(8);
        let small_context = context_of(&small);
        let at = std::time::Instant::now();
        let _ = live_rows(&small, &small_context, 24, 78);
        let small_windowed = at.elapsed();
        assert!(
            windowed < small_windowed * 4 + std::time::Duration::from_millis(2),
            "the window grew with the answer: {windowed:?} at {} chars vs {small_windowed:?} at {}",
            big.len(),
            small.len()
        );
        // The DC-069 gate itself, on a release build: no frame's render work
        // over 5 ms. (A debug build is ~10x slower and asserts the ratio
        // above instead.)
        if !cfg!(debug_assertions) {
            assert!(
                windowed < std::time::Duration::from_millis(5),
                "the overlay's window work took {windowed:?}"
            );
        }
    }

    #[test]
    fn ansi_and_ratatui_share_the_parse_so_they_agree() {
        // The same parse feeds both renderers, so a given line has the same
        // text in both (the commit must not "morph" the overlay).
        let md = parse("a **bold** line");
        let ansi: Vec<String> = to_ansi_lines_wrapped(&md, 400);
        let ui = to_ratatui_lines(&md, 80);
        let ansi_text = strip_sgr(&ansi[0]);
        let ui_text: String = ui[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(ansi_text, ui_text);
    }
}
