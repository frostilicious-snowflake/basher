//! The AI-mode line editor (DC-021): while AI mode is on, Basher owns the
//! input line — a single-line buffer with a char-indexed cursor. The shell
//! never sees the typed text; Enter submits the line to the AI.
//!
//! The module is pure (no I/O) and fully unit-testable.

/// Collapse pasted text into a single line for the AI-mode editor: every run
/// of `\r`/`\n` becomes one space (duplicates trimmed). The editor is
/// single-line, so pasted newlines must not break it.
#[must_use]
pub fn collapse_paste(text: &str) -> String {
    let mut out = String::new();
    let mut pending_break = false;
    for ch in text.chars() {
        match ch {
            '\r' | '\n' => {
                if !pending_break && !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                pending_break = true;
            }
            other => {
                out.push(other);
                pending_break = false;
            }
        }
    }
    out
}

/// A single-line text editor with a char-indexed cursor.
///
/// The cursor is a *char* index (not a byte offset): the buffer may hold
/// multibyte characters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiEditor {
    buffer: String,
    cursor: usize,
}

impl AiEditor {
    /// A fresh, empty editor.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The buffer contents.
    #[must_use]
    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// The cursor position (a char index into the buffer).
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Insert `ch` at the cursor (the cursor moves right).
    pub fn insert(&mut self, ch: char) {
        let byte = byte_index(&self.buffer, self.cursor);
        self.buffer.insert(byte, ch);
        self.cursor += 1;
    }

    /// Insert a whole run of characters at the cursor (the cursor moves
    /// right by the run's char count).
    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let byte = byte_index(&self.buffer, self.cursor);
        self.buffer.insert_str(byte, text);
        self.cursor += text.chars().count();
    }

    /// Insert pasted text at the cursor, collapsing newlines to spaces
    /// (the editor is single-line).
    pub fn insert_paste(&mut self, text: &str) {
        self.insert_str(&collapse_paste(text));
    }

    /// Remove the char before the cursor (no-op at the start).
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let byte = byte_index(&self.buffer, self.cursor - 1);
            self.buffer.remove(byte);
            self.cursor -= 1;
        }
    }

    /// Remove the char at the cursor (no-op at the end).
    pub fn delete(&mut self) {
        if self.cursor < self.buffer.chars().count() {
            let byte = byte_index(&self.buffer, self.cursor);
            self.buffer.remove(byte);
        }
    }

    /// Move the cursor left (no-op at the start).
    pub fn left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    /// Move the cursor right (no-op at the end).
    pub fn right(&mut self) {
        if self.cursor < self.buffer.chars().count() {
            self.cursor += 1;
        }
    }

    /// Jump to the start of the buffer.
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Jump to the end of the buffer.
    pub fn end(&mut self) {
        self.cursor = self.buffer.chars().count();
    }

    /// Take the completed line (Enter): `Some` when the buffer is non-empty
    /// after trimming. The editor is cleared either way.
    #[must_use]
    pub fn take_line(&mut self) -> Option<String> {
        let line = self.buffer.trim().to_owned();
        self.buffer.clear();
        self.cursor = 0;
        (!line.is_empty()).then_some(line)
    }

    /// Clear the buffer and reset the cursor.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
    }

    /// Whether the buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }
}

/// The display width of `ch` in terminal cells: 2 for wide glyphs (CJK,
/// Hangul, fullwidth forms, most emoji), 1 for everything else. This is the
/// same model the grid's cell layout uses (a wide glyph occupies two cells,
/// its second one a `WIDE_CHAR_SPACER`), so the wrapped layout agrees with
/// what the screen actually shows.
#[must_use]
pub fn char_width(ch: char) -> usize {
    if is_wide(ch) {
        2
    } else {
        1
    }
}

/// Whether `ch` renders two cells wide. A conservative superset of the
/// commonly wide Unicode ranges (keeping the module dependency-free).
fn is_wide(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{115F}' // Hangul Jamo
            | '\u{2E80}'..='\u{303E}' // CJK radicals, Kangxi, CJK symbols
            | '\u{3041}'..='\u{33FF}' // Hiragana .. CJK compatibility
            | '\u{3400}'..='\u{4DBF}' // CJK extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified
            | '\u{A000}'..='\u{A4CF}' // Yi
            | '\u{AC00}'..='\u{D7A3}' // Hangul syllables
            | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
            | '\u{FE30}'..='\u{FE4F}' // CJK compatibility forms
            | '\u{FF00}'..='\u{FF60}' // Fullwidth forms
            | '\u{FFE0}'..='\u{FFE6}' // Fullwidth symbols
            | '\u{1F300}'..='\u{1FAFF}' // Emoji blocks
            | '\u{20000}'..='\u{3FFFD}' // CJK extensions B+
    )
}

/// The display width (in cells) of a char slice.
#[must_use]
pub fn str_width(chars: &[char]) -> usize {
    chars.iter().map(|&ch| char_width(ch)).sum()
}

/// The word-wrapped layout of a buffer: one char range `(start, end)` per
/// visual row, plus the caret's position in that layout.
///
/// `first_width` is the capacity of the first row (cells left of the buffer
/// start on that row); `cont_width` the capacity of every later row. The
/// wrap is greedy by word (a run of non-space chars); a word wider than the
/// row capacity is hard-broken. When more rows exist than `max_rows`, the
/// visible window is the last `max_rows` rows that still contain the cursor
/// row (typing keeps the caret on the bottom row) — `window_start` is the
/// index of the first visible row in the full layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedBuffer {
    /// The visible rows as char ranges into the buffer.
    pub rows: Vec<(usize, usize)>,
    /// The number of rows in the full (unwindowed) layout — what the caller
    /// needs to make room for before windowing (DC-099).
    pub total_rows: usize,
    /// The index (in the full layout) of `rows[0]`.
    pub window_start: usize,
    /// The cursor's row within `rows` and its display column in that row
    /// (wide chars count double; 0 = before the row's first char).
    pub cursor_row: usize,
    pub cursor_col: usize,
}

/// Word-wrap `buffer` (see [`WrappedBuffer`]). `cursor` is the caret's char
/// index (0..=buffer length). An empty buffer yields no rows and a caret at
/// (0, 0) — the compose step renders it as the prompt row with a trailing
/// caret cell.
#[must_use]
pub fn wrap_buffer(
    buffer: &str,
    cursor: usize,
    first_width: usize,
    cont_width: usize,
    max_rows: usize,
) -> WrappedBuffer {
    let buf: Vec<char> = buffer.chars().collect();
    let cursor = cursor.min(buf.len());

    let rows = wrap_rows(&buf, first_width, cont_width);
    let total_rows = rows.len();

    // The caret sits before char `cursor`. Its row is the last row that
    // starts before it; if the caret is inside that row the column is the
    // row's width up to the caret, and if the caret is in the gap after the
    // row (the wrap dropped the trailing space) the caret renders at the
    // *next* row's start (the next char, in reverse video) — the end of a
    // full row would push the caret cell off the right edge.
    let (cursor_row, cursor_col) = if cursor == 0 {
        (0, 0)
    } else if cursor == buf.len() {
        // Caret at the buffer's end: the last row's end (the compose step
        // renders a trailing reverse space there).
        let row = rows.len() - 1;
        let (start, end) = rows[row];
        (row, str_width(&buf[start..end]))
    } else {
        let row = rows
            .iter()
            .rposition(|&(start, _)| start < cursor)
            .unwrap_or(0);
        let (start, end) = rows[row];
        if cursor < end {
            (row, str_width(&buf[start..cursor]))
        } else {
            // The gap after `row`: the caret belongs to the next row's start
            // (the last row always ends at `buf.len()`, so a next row exists
            // here).
            (row + 1, 0)
        }
    };

    // Window to `max_rows`, keeping the cursor row visible and preferring the
    // tail (typing keeps the caret on the bottom row).
    let max_rows = max_rows.max(1);
    let window_start = if rows.len() > max_rows {
        cursor_row.saturating_sub(max_rows - 1)
    } else {
        0
    };
    let window_end = (window_start + max_rows).min(rows.len());
    let rows = rows[window_start..window_end].to_vec();
    let cursor_row = cursor_row - window_start;

    WrappedBuffer {
        rows,
        total_rows,
        window_start,
        cursor_row,
        cursor_col,
    }
}

/// The full (unwindowed) row list of a greedy word wrap of `buf` into rows of
/// at most `first_width` (row 0) / `cont_width` (later rows) display cells.
/// Words are runs of non-space chars; the exact whitespace between words is
/// preserved; a word wider than its row is hard-broken.
///
/// Trailing whitespace is part of the layout, not dropped: the caret must be
/// able to sit *after* a typed space. Without this a trailing space rendered
/// nothing and the caret stayed before it until the next word arrived, so
/// typing looked like the cursor froze and then jumped two cells (the reported
/// "two spaces / disappearing cursor"). An all-whitespace buffer is valid too
/// (and used to panic by indexing the empty `words` list).
fn wrap_rows(buf: &[char], first_width: usize, cont_width: usize) -> Vec<(usize, usize)> {
    let mut rows: Vec<(usize, usize)> = Vec::new();
    if buf.is_empty() {
        return rows;
    }
    let cap_for = |row_index: usize| {
        if row_index == 0 {
            first_width
        } else {
            cont_width
        }
        .max(1)
    };

    // Words as (start, end) char ranges, in order.
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] == ' ' {
            i += 1;
            continue;
        }
        let start = i;
        while i < buf.len() && buf[i] != ' ' {
            i += 1;
        }
        words.push((start, i));
    }

    // An all-whitespace buffer has no words: it is laid out as plain runs of
    // spaces (each one cell), exactly like typing spaces into a full row.
    if words.is_empty() {
        push_space_rows(&mut rows, buf, 0, first_width, cont_width);
        return rows;
    }

    let mut word = 0usize;
    let mut row_start = 0usize;
    loop {
        let cap = cap_for(rows.len());
        let (w_start, w_end) = words[word];
        // The exact cells from the row's start through this word — this counts
        // every whitespace char between words and every wide glyph, unlike a
        // fixed one-cell gap.
        let needed = str_width(&buf[row_start..w_end]);
        if needed <= cap {
            // The whole word fits: place it and advance.
            word += 1;
            if word == words.len() {
                rows.push((row_start, w_end));
                break;
            }
            continue;
        }
        if row_start == w_start {
            // The word is wider than the row: hard-break. Take as many chars
            // as fit (at least one); the remainder becomes the next word.
            let mut take = 0usize;
            let mut w = 0usize;
            while take < w_end - w_start && w + char_width(buf[w_start + take]) <= cap {
                take += 1;
                w += char_width(buf[w_start + take - 1]);
            }
            let cut = w_start + take.max(1);
            rows.push((row_start, cut));
            // The row holds `w_start..cut`; the next row starts with the
            // remainder of the word.
            words[word] = (cut, w_end);
            row_start = cut;
            continue;
        }
        // The word does not fit next to what is already on the row: close
        // the row (the row ends at the last placed char — the wrapping
        // whitespace belongs to no row).
        let (_, prev_end) = words[word - 1];
        rows.push((row_start, prev_end));
        row_start = w_start;
    }

    // Trailing whitespace: extend the last row if it still has room, then lay
    // any remainder out as its own space rows. Dropping it would hide the
    // caret's true cell after a typed space.
    let covered = rows.last().map_or(0, |&(_, end)| end);
    if covered < buf.len() {
        let last_cap = cap_for(rows.len().saturating_sub(1));
        if let Some(last) = rows.last_mut() {
            let used = str_width(&buf[last.0..last.1]);
            let take = last_cap.saturating_sub(used).min(buf.len() - covered);
            last.1 += take;
        }
        let start = rows.last().map_or(0, |&(_, end)| end);
        push_space_rows(&mut rows, buf, start, first_width, cont_width);
    }
    rows
}

/// Append rows for the run of spaces in `buf[start..]`, splitting at the row
/// widths (the first append follows the existing `rows`). Used for an
/// all-whitespace buffer and for whitespace left after the last row.
fn push_space_rows(
    rows: &mut Vec<(usize, usize)>,
    buf: &[char],
    start: usize,
    first_width: usize,
    cont_width: usize,
) {
    let mut at = start;
    while at < buf.len() {
        let cap = if rows.is_empty() {
            first_width
        } else {
            cont_width
        }
        .max(1);
        let end = (at + cap).min(buf.len());
        rows.push((at, end));
        at = end;
    }
}

/// The byte offset of the char at char index `index` (saturated to the
/// buffer's length when out of range). `String` mutators take byte offsets,
/// so every char-index operation routes through this.
fn byte_index(buffer: &str, index: usize) -> usize {
    for (count, (byte, _)) in buffer.char_indices().enumerate() {
        if count == index {
            return byte;
        }
    }
    buffer.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Type a string into the editor from the end, char by char.
    fn type_str(editor: &mut AiEditor, text: &str) {
        for ch in text.chars() {
            editor.insert(ch);
        }
    }

    #[test]
    fn insert_extends_the_buffer_and_moves_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "hi");
        assert_eq!(editor.buffer(), "hi");
        assert_eq!(editor.cursor(), 2);
        assert!(!editor.is_empty());
    }

    #[test]
    fn insert_at_the_cursor_splitters_the_buffer() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "hllo");
        editor.left();
        editor.left();
        // The cursor is between the two l's: the buffer splits there.
        editor.insert('i');
        assert_eq!(editor.buffer(), "hlilo");
        assert_eq!(editor.cursor(), 3);
    }

    #[test]
    fn backspace_removes_the_char_before_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "abc");
        editor.backspace();
        assert_eq!(editor.buffer(), "ab");
        assert_eq!(editor.cursor(), 2);
    }

    #[test]
    fn backspace_at_the_start_is_a_noop() {
        let mut editor = AiEditor::new();
        editor.backspace();
        assert!(editor.is_empty());
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn delete_removes_the_char_at_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "abc");
        editor.home();
        editor.delete();
        assert_eq!(editor.buffer(), "bc");
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn delete_at_the_end_is_a_noop() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "ab");
        editor.delete();
        assert_eq!(editor.buffer(), "ab");
    }

    #[test]
    fn cursor_movement_clamps_at_the_edges() {
        let mut editor = AiEditor::new();
        editor.left();
        assert_eq!(editor.cursor(), 0);
        type_str(&mut editor, "abc");
        editor.right();
        assert_eq!(editor.cursor(), 3);
        editor.home();
        assert_eq!(editor.cursor(), 0);
        editor.end();
        assert_eq!(editor.cursor(), 3);
    }

    #[test]
    fn multibyte_chars_are_single_cursor_steps() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "aåöb");
        assert_eq!(editor.cursor(), 4);
        editor.home();
        editor.right();
        // One step passes the whole multibyte char.
        editor.insert('X');
        assert_eq!(editor.buffer(), "aXåöb");
        // Backspace at index 1 removes the first char (not half of a
        // multibyte char).
        editor.home();
        editor.right();
        editor.backspace();
        assert_eq!(editor.buffer(), "Xåöb");
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn take_line_returns_the_trimmed_line_and_clears() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "  hello world  ");
        assert_eq!(editor.take_line(), Some("hello world".to_owned()));
        assert!(editor.is_empty());
        assert_eq!(editor.cursor(), 0);
        // The buffer is cleared: a second take is empty.
        assert_eq!(editor.take_line(), None);
    }

    #[test]
    fn take_line_is_none_for_an_empty_or_whitespace_buffer() {
        let mut editor = AiEditor::new();
        assert_eq!(editor.take_line(), None);
        type_str(&mut editor, "   ");
        assert_eq!(editor.take_line(), None);
        assert!(editor.is_empty());
    }

    #[test]
    fn clear_empties_the_buffer_and_resets_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "abc");
        editor.home();
        editor.clear();
        assert!(editor.is_empty());
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn insert_str_puts_the_run_at_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "ab");
        editor.home();
        editor.insert_str("XY");
        assert_eq!(editor.buffer(), "XYab");
        assert_eq!(editor.cursor(), 2);
    }

    #[test]
    fn collapse_paste_replaces_newline_runs_with_one_space() {
        assert_eq!(collapse_paste("a\nb"), "a b");
        assert_eq!(collapse_paste("a\r\nb"), "a b");
        assert_eq!(collapse_paste("a\n\nb"), "a b");
        assert_eq!(collapse_paste("a\r\r\nb"), "a b");
        // No double spaces when a space already precedes the break.
        assert_eq!(collapse_paste("a \nb"), "a b");
    }

    #[test]
    fn collapse_paste_trims_leading_and_trailing_breaks() {
        assert_eq!(collapse_paste("\n\nabc"), "abc");
        assert_eq!(collapse_paste("abc\n\r"), "abc ");
        assert_eq!(collapse_paste("\n"), "");
        assert_eq!(collapse_paste("no breaks here"), "no breaks here");
    }

    #[test]
    fn insert_paste_collapses_and_inserts_at_the_cursor() {
        let mut editor = AiEditor::new();
        type_str(&mut editor, "ab");
        editor.home();
        editor.insert_paste("x\ny\r\nz");
        // Each newline run becomes a single space.
        assert_eq!(editor.buffer(), "x y zab");
        assert_eq!(editor.cursor(), 5);
    }

    // --- task 011: word wrap + caret layout ---

    #[test]
    fn char_width_models_wide_glyphs_as_two_cells() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('å'), 1);
        assert_eq!(char_width('中'), 2); // CJK unified
        assert_eq!(char_width('한'), 2); // Hangul
        assert_eq!(char_width('Ａ'), 2); // Fullwidth form
        assert_eq!(char_width('😀'), 2); // Emoji
        assert_eq!(str_width("a中b".chars().collect::<Vec<_>>().as_slice()), 4);
    }

    #[test]
    fn wrap_empty_buffer_is_one_empty_row() {
        let w = wrap_buffer("", 0, 10, 10, 4);
        assert_eq!(w.rows, vec![]);
        assert_eq!(w.window_start, 0);
        assert_eq!(w.cursor_row, 0);
        assert_eq!(w.cursor_col, 0);
    }

    #[test]
    fn wrap_fits_in_one_row_when_the_buffer_is_short() {
        let w = wrap_buffer("hello", 5, 10, 10, 4);
        assert_eq!(w.rows, vec![(0, 5)]);
        // Caret at the end: column = the row's full width.
        assert_eq!((w.cursor_row, w.cursor_col), (0, 5));
    }

    #[test]
    fn wrap_breaks_at_word_boundaries_with_exact_width() {
        // "aaaa bbbb" = 9 cells: exactly the first row's width.
        let w = wrap_buffer("aaaa bbbb cccc", 0, 9, 9, 10);
        assert_eq!(w.rows, vec![(0, 9), (10, 14)]);
        // A word ending exactly at the boundary stays; the next goes down.
        let w = wrap_buffer("aaaa bbbb cccc dddd", 0, 9, 9, 10);
        assert_eq!(w.rows, vec![(0, 9), (10, 19)]);
    }

    #[test]
    fn wrap_counts_wide_chars_double() {
        // "中文 中文" = 2+2+1+2+2 = 9 cells on a 9-wide row; the next wide
        // word (2 cells) does not fit and wraps.
        let w = wrap_buffer("中文 中文 中文", 0, 9, 9, 10);
        assert_eq!(w.rows, vec![(0, 5), (6, 8)]);
        // 5 wide chars (10 cells) on a 9-wide row wraps after 4 (8 cells).
        let w = wrap_buffer("中中中中中", 0, 9, 9, 10);
        assert_eq!(w.rows, vec![(0, 4), (4, 5)]);
    }

    #[test]
    fn wrap_hard_breaks_a_word_longer_than_the_row() {
        let w = wrap_buffer(&"x".repeat(25), 0, 10, 10, 10);
        assert_eq!(w.rows, vec![(0, 10), (10, 20), (20, 25)]);
    }

    #[test]
    fn wrap_caret_tracks_the_wrapped_layout() {
        // "aaaa bbbb cccc dddd" (19 chars) wraps (width 9) into rows
        // [0..9), [10..19) — the wrapping space (char 9) belongs to no row.
        let buf = "aaaa bbbb cccc dddd";
        // Caret at the end: last row, full row width.
        let w = wrap_buffer(buf, 19, 9, 9, 10);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 9));
        // Caret in the gap (char 9 = the wrapping space): it renders at the
        // next row's start (a row-end caret would sit off the right edge).
        let w = wrap_buffer(buf, 9, 9, 9, 10);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 0));
        // Caret at row 1's start (char 10 = 'c'): row 1, column 0.
        let w = wrap_buffer(buf, 10, 9, 9, 10);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 0));
        // Caret mid row 1.
        let w = wrap_buffer(buf, 13, 9, 9, 10);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 3));
        // Home.
        let w = wrap_buffer(buf, 0, 9, 9, 10);
        assert_eq!((w.cursor_row, w.cursor_col), (0, 0));
    }

    #[test]
    fn wrap_caret_col_counts_wide_chars_double() {
        // "中中a" (5 cells) on 3/10-wide rows wraps after the first char:
        // the caret after the second "中" (char 2) is on row 1, column 2.
        let w = wrap_buffer("中中a", 2, 3, 10, 4);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 2));
        // A caret between the two wide chars (char 1) is in the gap after
        // the full first row: it renders at row 1's start.
        let w = wrap_buffer("中中a", 1, 3, 10, 4);
        assert_eq!((w.cursor_row, w.cursor_col), (1, 0));
    }

    #[test]
    fn wrap_windows_to_max_rows_keeping_the_caret_visible() {
        // 10 three-cell words, 9-wide rows: two words (7 cells) per row →
        // 5 rows. With max_rows = 2 and the caret at the end, the two tail
        // rows are visible and the caret row is the bottom one.
        let buf = (0..10)
            .map(|i| format!("w{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        let full = w_full_rows(&buf, 9, 9);
        assert_eq!(full.len(), 5, "expected 5 rows, got {full:?}");

        let w = wrap_buffer(&buf, buf.len(), 9, 9, 2);
        assert_eq!(w.rows.len(), 2);
        assert_eq!(w.window_start, 3);
        assert_eq!(w.cursor_row, 1); // the caret row is the bottom one
        assert_eq!(w.rows, &full[3..]);
        // The full row count survives the window (DC-099): the caller uses it
        // to make room on screen instead of silently losing the top rows.
        assert_eq!(w.total_rows, 5);

        // The window never drops the caret row: a caret inside full row 1
        // keeps rows 0..=1 visible, with the caret on the bottom row.
        let caret_char = full[1].0 + 1;
        let w = wrap_buffer(&buf, caret_char, 9, 9, 2);
        assert_eq!(w.window_start, 0);
        assert_eq!(w.cursor_row, 1);
        assert_eq!(w.rows, &full[0..2]);
        assert_eq!(w.total_rows, 5);
    }

    /// The unwindowed rows of a wrap (test helper).
    fn w_full_rows(buf: &str, first: usize, cont: usize) -> Vec<(usize, usize)> {
        wrap_buffer(buf, 0, first, cont, usize::MAX).rows
    }

    // --- trailing whitespace (AI-mode "double space" / frozen caret) ---

    #[test]
    fn wrap_keeps_a_trailing_space_so_the_caret_advances() {
        // The owner's report: after typing "hello " the row still read
        // "hello" and the caret did not move, then the next char jumped two
        // cells. The trailing space must be part of the last row and the
        // caret must sit after it.
        let w = wrap_buffer("hello ", 6, 10, 10, 4);
        assert_eq!(w.rows, vec![(0, 6)]);
        assert_eq!((w.cursor_row, w.cursor_col), (0, 6));

        // Several trailing spaces keep advancing the caret one cell each.
        let w = wrap_buffer("hello   ", 8, 10, 10, 4);
        assert_eq!(w.rows, vec![(0, 8)]);
        assert_eq!((w.cursor_row, w.cursor_col), (0, 8));

        // A caret *between* trailing spaces still maps to the right cell.
        let w = wrap_buffer("hello  ", 6, 10, 10, 4);
        assert_eq!((w.cursor_row, w.cursor_col), (0, 6));
    }

    #[test]
    fn wrap_lays_out_an_all_space_buffer_without_panicking() {
        // Typing only spaces used to index the empty word list and panic.
        let w = wrap_buffer("   ", 3, 10, 10, 4);
        assert_eq!(w.rows, vec![(0, 3)]);
        assert_eq!((w.cursor_row, w.cursor_col), (0, 3));

        // More spaces than fit wrap like any other full row.
        let w = wrap_buffer(&" ".repeat(25), 25, 10, 10, 10);
        assert_eq!(w.rows, vec![(0, 10), (10, 20), (20, 25)]);
        assert_eq!((w.cursor_row, w.cursor_col), (2, 5));
    }

    #[test]
    fn wrap_counts_every_internal_space_toward_the_row_width() {
        // "a  b" is four cells (two spaces), not three: the old fixed one-cell
        // gap undercounted and could overflow a row.
        let w = wrap_buffer("a  b", 4, 3, 3, 10);
        assert_eq!(w.rows, vec![(0, 1), (3, 4)]);
        let w = wrap_buffer("a  b", 0, 4, 4, 10);
        assert_eq!(w.rows, vec![(0, 4)]);
    }
}
