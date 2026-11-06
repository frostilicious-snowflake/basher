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
}
