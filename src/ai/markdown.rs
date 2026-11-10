//! Markdown rendering for the model's answers (DC-019).
//!
//! The model's answer is rendered in two places that must always agree: the
//! live inline overlay (ratatui `Line`/`Span`, drawn while the turn runs) and
//! the committed transcript (ANSI/SGR bytes fed into the alacritty state
//! machine at turn end, which stay in the scrollback). Both render the *same*
//! parse, so the answer never "morphs" when the turn commits.
//!
//! Parsing is done by `pulldown-cmark` (a pure-Rust CommonMark parser); this
//! module only walks its event stream into a small intermediate form
//! ([`MdLine`]/[`MdSpan`]) and renders that form to the two targets.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme;

/// The block/role that colours a span. Inline emphasis (bold, italic, …) is
/// tracked separately and layered on top of this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdColor {
    /// Normal body text (the theme's default foreground).
    Default,
    /// A heading (bright, bold).
    Heading,
    /// Code (cyan) — both fenced blocks and inline spans.
    Code,
    /// A link (blue, underlined).
    Link,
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
}

/// Parse `markdown` into the intermediate line/span form shared by both
/// renderers. CommonMark plus GFM strikethrough (common in model output);
/// tables are left off so a stray `|` line renders as plain text.
#[must_use]
pub fn parse(markdown: &str) -> Vec<MdLine> {
    let options = Options::empty() | Options::ENABLE_STRIKETHROUGH;
    let parser = Parser::new_ext(markdown, options);
    let mut builder = Builder::new();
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
/// Returns the whole text when it has at most `min_lines` lines, or when no
/// blank-line boundary exists in the window (a single giant block such as one
/// long code fence): the caller then pays the full cost, as before.
#[must_use]
pub fn overlay_tail(text: &str, min_lines: usize) -> &str {
    let line_count = text.bytes().filter(|&b| b == b'\n').count() + 1;
    if line_count <= min_lines {
        return text;
    }
    // The start of 0-based line `line_count - min_lines`: the earliest line
    // that can still leave `min_lines` lines behind.
    let target = line_count - min_lines;
    let mut seen = 0usize;
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen == target {
                start = i + 1;
                break;
            }
        }
    }
    // Advance to the next blank-line boundary at/after `start`; the suffix
    // begins on the line after the blank one.
    match text[start..].find("\n\n") {
        Some(p) => &text[start + p + 2..],
        None => text,
    }
}

/// Render the parsed form to ratatui lines, word-wrapped to `width`. Used by
/// the live overlay.
#[must_use]
pub fn to_ratatui_lines(md: &[MdLine], width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut out: Vec<Line<'static>> = Vec::new();

    for mline in md {
        if mline.spans.is_empty() {
            out.push(Line::default());
            continue;
        }

        // Styled words in source order (whitespace stripped; a single space is
        // re-inserted between words when a line wraps).
        let mut words: Vec<(String, Style)> = Vec::new();
        for span in &mline.spans {
            let style = style_for_span(span);
            for word in span.text.split(' ') {
                if !word.is_empty() {
                    words.push((word.to_owned(), style));
                }
            }
        }

        let mut line: Vec<Span<'static>> = Vec::new();
        let mut len: usize = 0;

        for (word, style) in words {
            let mut rest: &str = &word;
            loop {
                let rest_len = rest.chars().count();
                if rest_len <= width {
                    // The whole remainder fits on a fresh line: place it,
                    // starting a new line first if it would not fit next to
                    // what is already there.
                    if len > 0 && len + rest_len + 1 > width {
                        out.push(Line::from(std::mem::take(&mut line)));
                        len = 0;
                    }
                    if len > 0 {
                        line.push(Span::raw(" "));
                        len += 1;
                    }
                    line.push(Span::styled(rest.to_owned(), style));
                    len += rest_len;
                    rest = "";
                } else {
                    // Hard-break a word longer than the width.
                    let cut_len = rest.chars().take(width).map(char::len_utf8).sum();
                    let piece = &rest[..cut_len];
                    if len > 0 {
                        out.push(Line::from(std::mem::take(&mut line)));
                    }
                    line.push(Span::styled(piece.to_owned(), style));
                    len = width;
                    rest = &rest[cut_len..];
                }
                if rest.is_empty() {
                    break;
                }
            }
        }

        if !line.is_empty() {
            out.push(Line::from(line));
        }
    }

    out
}

/// Render the parsed form to ANSI/SGR lines (one `String` per line, no
/// trailing newline, reset at the end of each line). Used by the committed
/// transcript: the bytes are fed into the alacritty state machine, whose cell
/// grid themes the indexed colours automatically.
#[must_use]
pub fn to_ansi_lines(md: &[MdLine]) -> Vec<String> {
    md.iter()
        .map(|line| {
            let mut s = String::new();
            let mut styled = false;
            for span in &line.spans {
                let codes = sgr_for_span(span);
                if !codes.is_empty() {
                    s.push_str("\x1b[");
                    s.push_str(&codes);
                    s.push('m');
                    styled = true;
                }
                s.push_str(&span.text);
            }
            // Reset only when the line actually opened a style (a plain line
            // stays clean — no stray reset for the scrollback).
            if styled {
                s.push_str("\x1b[0m");
            }
            s
        })
        .collect()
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
        // The heading's bold comes from the span's `bold` flag (set in the
        // builder), so both renderers style it identically.
        MdColor::Heading => Style::default().fg(theme::ansi(13)),
        MdColor::Code => Style::default().fg(theme::ansi(6)),
        MdColor::Link => Style::default()
            .fg(theme::ansi(4))
            .add_modifier(Modifier::UNDERLINED),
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
/// identically (indexed 13 = bright magenta, 6 = cyan, 4 = blue; 1/3/4/9 =
/// bold/italic/underline/strikethrough).
fn sgr_for_span(span: &MdSpan) -> String {
    let mut codes: Vec<&str> = Vec::new();
    match span.color {
        MdColor::Default => {}
        MdColor::Heading => codes.push("95"),
        MdColor::Code => codes.push("36"),
        MdColor::Link => codes.push("34"),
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

/// A small state machine that walks pulldown-cmark events into [`MdLine`]s.
struct Builder {
    lines: Vec<MdLine>,
    current: Vec<MdSpan>,
    heading: bool,
    code_block: bool,
    inline_code: bool,
    bold: bool,
    italic: bool,
    strike: bool,
    link: bool,
}

impl Builder {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            current: Vec::new(),
            heading: false,
            code_block: false,
            inline_code: false,
            bold: false,
            italic: false,
            strike: false,
            link: false,
        }
    }

    /// The colour of the next text run, from the innermost active role.
    fn color(&self) -> MdColor {
        if self.code_block || self.inline_code {
            MdColor::Code
        } else if self.link {
            MdColor::Link
        } else if self.heading {
            MdColor::Heading
        } else {
            MdColor::Default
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
        let color = self.color();
        // A heading is always bold; fold that into the span's bold flag so the
        // two renderers treat it identically.
        let bold = self.bold || self.heading;
        if let Some(last) = self.current.last_mut() {
            let same = last.color == color
                && last.bold == bold
                && last.italic == self.italic
                && last.underline == self.link
                && last.strike == self.strike;
            if same {
                last.text.push_str(text);
                return;
            }
        }
        self.current.push(MdSpan {
            text: text.to_owned(),
            color,
            bold,
            italic: self.italic,
            underline: self.link,
            strike: self.strike,
        });
    }

    /// End the current line (skipping it when it is empty).
    fn finalize(&mut self) {
        if self.current.iter().any(|span| !span.text.is_empty()) {
            self.lines.push(MdLine {
                spans: std::mem::take(&mut self.current),
            });
        } else {
            self.current.clear();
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
            Event::SoftBreak | Event::HardBreak => self.finalize(),
            Event::Rule => {
                // Horizontal rule: a plain line of dashes.
                self.finalize();
                self.lines.push(MdLine {
                    spans: vec![MdSpan {
                        text: "────────────────".to_owned(),
                        color: MdColor::Default,
                        bold: false,
                        italic: false,
                        underline: false,
                        strike: false,
                    }],
                });
            }
            // HTML and any other events are dropped: the answer is rendered
            // from its structure, not from raw HTML.
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Heading { .. } => {
                self.finalize();
                self.heading = true;
            }
            Tag::Paragraph => {}
            Tag::Emphasis => self.italic = true,
            Tag::Strong => self.bold = true,
            Tag::Strikethrough => self.strike = true,
            Tag::Link { .. } => self.link = true,
            Tag::CodeBlock(_) => {
                self.finalize();
                self.code_block = true;
            }
            Tag::Item => {
                // A list item: prefix its content with a bullet.
                self.finalize();
                self.current.push(MdSpan {
                    text: "• ".to_owned(),
                    color: MdColor::Default,
                    bold: false,
                    italic: false,
                    underline: false,
                    strike: false,
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Heading { .. } => {
                self.finalize();
                self.heading = false;
            }
            TagEnd::Paragraph => self.finalize(),
            TagEnd::Emphasis => self.italic = false,
            TagEnd::Strong => self.bold = false,
            TagEnd::Strikethrough => self.strike = false,
            TagEnd::Link => self.link = false,
            TagEnd::CodeBlock => {
                self.finalize();
                self.code_block = false;
            }
            TagEnd::Item => self.finalize(),
            _ => {}
        }
    }

    fn finish(self) -> Vec<MdLine> {
        let mut lines = self.lines;
        // Trim leading and trailing blank lines.
        while lines.first().is_some_and(|line| line.spans.is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|line| line.spans.is_empty()) {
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
    fn a_heading_is_bold_and_bright() {
        let md = parse("# Title");
        assert_eq!(md.len(), 1);
        assert_eq!(md[0].spans[0].text, "Title");
        assert_eq!(md[0].spans[0].color, MdColor::Heading);
        assert!(md[0].spans[0].bold);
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
    fn a_code_block_is_cyan_and_keeps_lines() {
        let md = parse("```\na\nb\n```");
        assert_eq!(md.len(), 2);
        assert_eq!(md[0].spans[0].text, "a");
        assert_eq!(md[0].spans[0].color, MdColor::Code);
        assert_eq!(md[1].spans[0].text, "b");
        assert_eq!(md[1].spans[0].color, MdColor::Code);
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
        assert_eq!(md[0].spans[0].text, "• one");
        assert_eq!(md[1].spans[0].text, "• two");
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
        let lines = to_ansi_lines(&md);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("a \x1b[1m"));
        assert!(lines[0].contains("bold"));
        assert!(lines[0].ends_with("\x1b[0m"));
    }

    #[test]
    fn to_ansi_lines_colours_headings_and_code() {
        let md = parse("# H\n`c`");
        let lines = to_ansi_lines(&md);
        // Heading = bold (1) + bright magenta (95); code = cyan (36).
        assert!(lines[0].starts_with("\x1b[95;1mH\x1b[0m"));
        assert!(lines[1].starts_with("\x1b[36mc\x1b[0m"));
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
    fn overlay_tail_without_boundaries_falls_back_to_the_whole_text() {
        // A single giant block (no blank lines): no clean cut exists.
        let text = (0..100)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(overlay_tail(&text, 10), text);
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
        let ansi: Vec<String> = to_ansi_lines(&md);
        let ui = to_ratatui_lines(&md, 80);
        let ansi_text = strip_sgr(&ansi[0]);
        let ui_text: String = ui[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(ansi_text, ui_text);
    }
}
