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

/// `text` limited to `width` columns, with a trailing `…` when something was
/// cut. Returns the text and whether it was cut.
fn truncate_display(text: &str, width: usize) -> (String, bool) {
    if display_width(text) <= width {
        return (text.to_owned(), false);
    }
    let cut = cut_index(text, width.saturating_sub(1));
    let mut out = text[..cut].to_owned();
    out.push('…');
    (out, true)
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
        }
    }

    /// A line of `spans` whose first row indents by `indent` and whose
    /// continuation rows by `hang`.
    fn hanging(spans: Vec<MdSpan>, indent: usize, hang: usize) -> Self {
        Self {
            spans,
            indent,
            hang,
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
#[must_use]
pub fn parse_with_width(markdown: &str, width: usize) -> Vec<MdLine> {
    let options = Options::empty()
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_TABLES;
    let parser = Parser::new_ext(markdown, options);
    let mut builder = Builder::new();
    builder.width = width;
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
/// the live overlay.
#[must_use]
pub fn to_ratatui_lines(md: &[MdLine], width: usize) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    for mline in md {
        if mline.spans.is_empty() {
            out.push(Line::default());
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
/// the same way in both).
#[must_use]
pub fn to_ansi_lines_wrapped(md: &[MdLine], width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for mline in md {
        if mline.spans.is_empty() {
            out.push(String::new());
            continue;
        }
        for row in wrap_line(mline, width) {
            out.push(ansi_row(&row));
        }
    }
    out
}

/// The uniform indent prepended to every non-blank answer line (task 011),
/// so the model's answer reads as a block distinct from shell output.
///
/// Two plain spaces, chosen over a glyph bar (e.g. `▎`): the bar's
/// East-Asian width is ambiguous — it renders two cells wide on
/// CJK-oriented terminals and one elsewhere, which would misalign the
/// answer block between the live overlay, the scrollback copy, and the
/// terminal's own wrap. Spaces are unambiguous in every locale and keep
/// the overlay/commit agreement trivially exact.
pub const ANSWER_INDENT: &str = "  ";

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
                spans.insert(0, Span::raw(ANSWER_INDENT));
                Line::from(spans)
            }
        })
        .collect()
}

/// Prepend [`ANSWER_INDENT`] to every non-blank line (ANSI target). The
/// indent is plain text: it takes no SGR of its own, so a styled line's
/// codes start after the spaces and the reset at the line end covers only
/// the styled part (as before).
#[must_use]
pub fn indent_ansi_lines(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| {
            if line.is_empty() {
                line
            } else {
                let mut out = String::with_capacity(line.len() + ANSWER_INDENT.len());
                out.push_str(ANSWER_INDENT);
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
struct Builder {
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
}

impl Builder {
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
    /// dashed rule under its header rows. No box glyphs: `│`/`┼` are
    /// East-Asian-width ambiguous and would misalign on some terminals.
    /// Emit a collected table as aligned columns with a dashed rule under its
    /// header rows.
    ///
    /// Everything here is measured in **screen columns**: a cell's padding
    /// uses [`display_width`] (a CJK glyph or an emoji is two), and when the
    /// natural layout is wider than the rendering width the widest columns are
    /// shrunk (down to [`MIN_COLUMN`]) and their cells cut with an ellipsis.
    /// A table that did not fit would be wrapped by the renderer, which is
    /// exactly how a table turns into the garbled block the owner saw.
    ///
    /// No box glyphs: `│`/`┼` are East-Asian-width ambiguous and would
    /// misalign on some terminals. Two spaces separate the columns.
    fn emit_table(&mut self, table: Table) {
        /// One column's width is never grown past this (a paragraph pasted
        /// into a cell must not push every other column off the row).
        const CELL_CAP: usize = 40;
        /// A column is never shrunk below this either.
        const MIN_COLUMN: usize = 6;

        if table.rows.is_empty() {
            return;
        }
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let mut widths = vec![0usize; columns];
        for row in &table.rows {
            for (index, cell) in row.iter().enumerate() {
                widths[index] = widths[index].max(display_width(cell).min(CELL_CAP));
            }
        }
        // Fit the available width by shrinking the widest column, one cell at
        // a time (fair: the widest gives first).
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
                // columns than the row can hold) keeps its natural width and
                // the renderer wraps it.
                None => break,
            }
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            let mut spans: Vec<MdSpan> = Vec::new();
            for (index, column) in widths.iter().enumerate() {
                let cell = row.get(index).map(String::as_str).unwrap_or("");
                let (mut text, _cut) = truncate_display(cell, *column);
                if index + 1 < columns {
                    let pad = column.saturating_sub(display_width(&text));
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
            self.lines.push(MdLine::flat(spans));
            if row_index + 1 == table.head_rows {
                // The header rule.
                let mut rule = String::new();
                for (index, width) in widths.iter().enumerate() {
                    rule.push_str(&"─".repeat(*width));
                    if index + 1 < widths.len() {
                        rule.push_str("  ");
                    }
                }
                self.lines.push(MdLine::flat(vec![Self::marker(rule)]));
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
    fn truncation_marks_what_it_cuts() {
        assert_eq!(truncate_display("abcdef", 6), ("abcdef".to_owned(), false));
        assert_eq!(truncate_display("abcdef", 4), ("abc…".to_owned(), true));
        // Wide glyphs: one CJK char plus the ellipsis fits in four columns.
        let (cut, was_cut) = truncate_display("日本語", 4);
        assert_eq!(cut, "日…");
        assert!(was_cut);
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
    fn a_table_wider_than_the_width_is_shrunk_to_fit() {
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
        // The cut is visible rather than silent.
        let all: String = md
            .iter()
            .flat_map(|line| line.spans.iter().map(|s| s.text.clone()))
            .collect();
        assert!(all.contains('…'), "{all:?}");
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
        assert_eq!(indented[0], format!("{ANSWER_INDENT}hello"));
        assert_eq!(indented[1], "");
        // The SGR codes start after the plain-space indent and the reset
        // still closes the line.
        assert_eq!(indented[2], format!("{ANSWER_INDENT}a\x1b[1mbold\x1b[0m"));
    }

    #[test]
    fn indent_is_two_plain_spaces() {
        // The choice is documented on `ANSWER_INDENT` (spaces over a glyph
        // bar: the bar's East-Asian width is ambiguous across terminals).
        assert_eq!(ANSWER_INDENT, "  ");
        assert_eq!(ANSWER_INDENT.chars().count(), 2);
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
