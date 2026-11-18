//! Rolling capture of the last visible output (task 017): the *display*
//! bytes (post-127-filter — what the grid actually rendered) are stripped
//! of escapes and kept as a bounded ring of complete lines, so `Ctrl+X` /
//! `:explain` can attach the last output to an AI turn from the same tap
//! the grid uses (no second PTY reader, no double capture of filtered 127
//! lines — those never reach this buffer).
//!
//! The module is pure (no I/O) and fully unit-testable.

/// The number of complete lines the capture keeps (the most recent win).
pub const CAPTURE_LINES: usize = 40;

/// A rolling window of the last [`CAPTURE_LINES`] complete visible lines.
#[derive(Debug, Default)]
pub struct OutputCapture {
    /// The complete lines, oldest first.
    lines: Vec<String>,
    /// The in-progress trailing line (the shell's fresh prompt never ends
    /// with a line break); it is not *output*, so it is never captured.
    tail: String,
}

impl OutputCapture {
    /// Create an empty capture.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed display bytes (the same slice the grid receives): strip escape
    /// sequences, push every complete line into the ring (capped at
    /// [`CAPTURE_LINES`]), and hold the trailing partial line as the tail.
    ///
    /// Lines are delimited by `\n` and `\r` (so `\r\n` and `\r`-only
    /// streams are both tolerated); blank lines are skipped so the cap is
    /// spent on real content.
    pub fn feed(&mut self, bytes: &[u8]) {
        // The held-back partial line (the in-progress prompt) carries over:
        // the next chunk may complete it into a line.
        let mut text = std::mem::take(&mut self.tail);
        text.push_str(&strip_visible(bytes));
        let chars = text.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;
        while i < chars.len() {
            match chars[i] {
                b'\n' => {
                    self.push_line(&text[start..i]);
                    start = i + 1;
                    i += 1;
                }
                b'\r' => {
                    self.push_line(&text[start..i]);
                    // `\r\n` is one line break, not two.
                    if i + 1 < chars.len() && chars[i + 1] == b'\n' {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    start = i;
                }
                _ => i += 1,
            }
        }
        self.tail = text[start..].to_owned();
    }

    /// The captured lines, oldest first (at most [`CAPTURE_LINES`]).
    #[must_use]
    pub fn take_all(&self) -> Vec<String> {
        self.lines.clone()
    }

    /// Whether anything is captured yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn push_line(&mut self, line: &str) {
        let line = line.trim_end();
        if line.is_empty() {
            return;
        }
        self.lines.push(line.to_owned());
        if self.lines.len() > CAPTURE_LINES {
            self.lines.remove(0);
        }
    }
}

/// Strip ANSI/VT escape sequences from `bytes`, returning the visible text.
///
/// Same state machine as the seam's [`crate::ai::seam::strip_ansi`], but the
/// ground-state bytes are decoded as UTF-8 (lossy) instead of dropping
/// non-ASCII: the seam does that to keep its detection buffer small, while
/// the capture must hand the model the full visible text.
fn strip_visible(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut run = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if !run.is_empty() {
                out.push_str(&String::from_utf8_lossy(&run));
                run.clear();
            }
            i = skip_escape(bytes, i);
        } else {
            run.push(bytes[i]);
            i += 1;
        }
    }
    if !run.is_empty() {
        out.push_str(&String::from_utf8_lossy(&run));
    }
    out
}

/// The index just past the escape sequence starting at `start` (an `ESC`).
fn skip_escape(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start + 1;
    if i >= len {
        return len;
    }
    match bytes[i] {
        b'[' => {
            // CSI: ends at the final byte (0x40..=0x7e).
            i += 1;
            while i < len && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i + 1
        }
        b']' => {
            // OSC: ends at BEL or the string terminator (ESC \).
            i += 1;
            while i < len {
                if bytes[i] == 0x07 {
                    return i + 1;
                }
                if bytes[i] == 0x1b && i + 1 < len && bytes[i + 1] == b'\\' {
                    return i + 2;
                }
                i += 1;
            }
            len
        }
        b'(' | b')' | b'*' | b'+' => {
            // Charset designator: one byte follows the paren.
            i + 2
        }
        b'=' | b'>' => {
            // Two-byte mode set/reset.
            i + 1
        }
        _ => {
            // Unknown two-byte escape; consume it.
            i + 1
        }
    }
}

/// Format the explain turn's input (task 017): the request, the current
/// directory, the last exit code *when the seam knows one* (127 today —
/// exit-code detection is otherwise deferred to shell integration), the
/// dialect the assistant's own commands run in when it differs from the
/// user's shell (card 114), and the captured block between `---` fences.
#[must_use]
pub fn format_explain_input(
    lines: &[String],
    cwd: Option<&std::path::Path>,
    exit_code: Option<i32>,
) -> String {
    let mut out = String::from("Explain the last command output:");
    if let Some(cwd) = cwd {
        out.push_str("\ncurrent directory: ");
        out.push_str(&cwd.display().to_string());
    }
    if let Some(code) = exit_code {
        out.push_str(&format!("\nlast exit code: {code}"));
    }
    // The sidecar's shell, not the user's: on Windows they differ (cmd.exe vs
    // PowerShell), and the model must write for the one its commands reach.
    if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
        out.push('\n');
        out.push_str(dialect);
    }
    out.push_str("\n\n---\n");
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("---");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_keeps_complete_lines_in_order() {
        let mut c = OutputCapture::new();
        c.feed(b"first line\nsecond line\n");
        assert_eq!(
            c.take_all(),
            vec!["first line".to_owned(), "second line".to_owned()]
        );
    }

    #[test]
    fn the_cap_keeps_the_newest_40_lines() {
        let mut c = OutputCapture::new();
        for i in 0..50 {
            c.feed(format!("line {i}\n").as_bytes());
        }
        let lines = c.take_all();
        assert_eq!(lines.len(), CAPTURE_LINES);
        assert_eq!(lines.first(), Some(&"line 10".to_owned()));
        assert_eq!(lines.last(), Some(&"line 49".to_owned()));
    }

    #[test]
    fn lines_are_split_across_chunks() {
        let mut c = OutputCapture::new();
        c.feed(b"hel");
        assert!(c.is_empty(), "a partial line is not output yet");
        c.feed(b"lo\nwor");
        assert_eq!(c.take_all(), vec!["hello".to_owned()]);
        c.feed(b"ld\n");
        assert_eq!(c.take_all(), vec!["hello".to_owned(), "world".to_owned()]);
    }

    #[test]
    fn crlf_and_cr_only_line_endings_are_tolerated() {
        let mut c = OutputCapture::new();
        c.feed(b"a\r\nb\rc\n");
        assert_eq!(
            c.take_all(),
            vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]
        );
    }

    #[test]
    fn ansi_and_osc_sequences_are_stripped() {
        let mut c = OutputCapture::new();
        c.feed(b"\x1b[31mred\x1b[0m line\n\x1b]0;title\x07osc line\n\x1b[2Jclear line\n");
        assert_eq!(
            c.take_all(),
            vec![
                "red line".to_owned(),
                "osc line".to_owned(),
                "clear line".to_owned()
            ]
        );
    }

    #[test]
    fn non_ascii_text_is_preserved() {
        // Unlike the seam's strip (ASCII-only, for its detection buffer),
        // the capture must keep the full visible text for the model.
        let mut c = OutputCapture::new();
        c.feed("héllo wörld — ünïcode\n".as_bytes());
        assert_eq!(c.take_all(), vec!["héllo wörld — ünïcode".to_owned()]);
    }

    #[test]
    fn blank_lines_are_skipped() {
        let mut c = OutputCapture::new();
        c.feed(b"a\n\n\n   \nb\n");
        assert_eq!(c.take_all(), vec!["a".to_owned(), "b".to_owned()]);
    }

    #[test]
    fn trailing_whitespace_is_trimmed_from_lines() {
        let mut c = OutputCapture::new();
        c.feed(b"prompt$   \ncontent\t\n");
        assert_eq!(
            c.take_all(),
            vec!["prompt$".to_owned(), "content".to_owned()]
        );
    }

    #[test]
    fn the_partial_tail_is_never_captured_until_it_completes() {
        let mut c = OutputCapture::new();
        c.feed(b"done\nuser@host:~$ ");
        // The prompt is the tail (in progress): only the completed line.
        assert_eq!(c.take_all(), vec!["done".to_owned()]);
        c.feed(b"echo hi\r\n");
        // The tail completed into a line when the next line break arrived.
        assert_eq!(
            c.take_all(),
            vec!["done".to_owned(), "user@host:~$ echo hi".to_owned()]
        );
    }

    #[test]
    fn a_fresh_capture_is_empty() {
        let c = OutputCapture::new();
        assert!(c.is_empty());
        assert!(c.take_all().is_empty());
    }

    #[test]
    fn the_input_carries_request_cwd_and_exit_code() {
        let lines = vec!["1".to_owned(), "2".to_owned(), "3".to_owned()];
        let input = format_explain_input(&lines, Some(std::path::Path::new("/tmp/x")), Some(127));
        let mut expected = String::from(
            "Explain the last command output:\n\
             current directory: /tmp/x\n\
             last exit code: 127",
        );
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            expected.push('\n');
            expected.push_str(dialect);
        }
        expected.push_str("\n\n---\n1\n2\n3\n---");
        assert_eq!(input, expected);
    }

    /// Card 114 requirement 6: the request context names the shell the
    /// assistant's commands reach, but only where it differs from the user's
    /// own — so the line is present on Windows and absent elsewhere, and it
    /// never carries a path.
    #[test]
    fn the_dialect_line_is_present_only_where_the_sidecar_shell_differs() {
        let input = format_explain_input(&["out".to_owned()], None, None);
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            assert!(dialect.contains("os: windows"), "dialect: {dialect}");
            assert!(dialect.contains("shell: cmd.exe"), "dialect: {dialect}");
            assert!(input.contains(dialect), "input: {input}");
        } else {
            assert!(!input.contains("shell:"), "input: {input}");
            assert!(!input.contains("os:"), "input: {input}");
        }
        // One line, and no path leaked into it.
        let dialect = crate::sidecar::ai_shell_dialect().unwrap_or("");
        assert!(!dialect.contains('\n'), "dialect: {dialect}");
        assert!(!dialect.contains('\\'), "dialect: {dialect}");
        assert!(!dialect.contains('/'), "dialect: {dialect}");
    }

    #[test]
    fn the_input_omits_the_unknown_exit_code_honestly() {
        let lines = vec!["out".to_owned()];
        let input = format_explain_input(&lines, None, None);
        let mut expected = String::from("Explain the last command output:");
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            expected.push('\n');
            expected.push_str(dialect);
        }
        expected.push_str("\n\n---\nout\n---");
        assert_eq!(input, expected);
        assert!(!input.contains("exit code"));
        assert!(!input.contains("current directory"));
    }
}
