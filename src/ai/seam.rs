//! AI-fallback seam: detect the shell's `command not found` (exit 127) message in
//! the ANSI-stripped PTY output and report it to the caller.
//!
//! The detector is pure buffering logic; the app decides what a detection
//! means (start an AI turn when AI is enabled — DC-016).

/// Maximum retained characters of stripped output used for detection.
const BUFFER_CAP: usize = 4096;
/// The signature phrase bash prints for an unknown command (exit 127).
const NEEDLE: &str = "command not found";
/// The signature phrase `cmd.exe` prints for an unknown command.
const CMD_NEEDLE: &str = "is not recognized as an internal or external command";
/// The signature phrase PowerShell prints for an unknown command. PowerShell
/// appends "Check the spelling of the name, …" after the period, so this is a
/// prefix needle.
const PS_NEEDLE: &str =
    "is not recognized as the name of a cmdlet, function, script file, or operable program";

/// Strip ANSI/VT escape sequences from a byte slice, returning the visible text.
///
/// This is a compact state machine covering CSI (`ESC [`), OSC (`ESC ]`), charset
/// designators (`ESC (`) and plain two-byte escapes. It is intentionally
/// conservative: when unsure it keeps the byte rather than dropping text.
#[must_use]
pub fn strip_ansi(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    let len = bytes.len();

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Ground,
        Escape,
        Csi,
        Osc,
        Charset,
    }

    let mut state = State::Ground;

    while i < len {
        let b = bytes[i];
        match state {
            State::Ground => {
                if b == 0x1b {
                    state = State::Escape;
                } else {
                    push_char(&mut out, b);
                }
                i += 1;
            }
            State::Escape => {
                match b {
                    b'[' => state = State::Csi,
                    b']' => state = State::Osc,
                    b'(' | b')' | b'*' | b'+' => state = State::Charset,
                    b'=' | b'>' => {
                        // Two-byte mode set/reset; consume both.
                        state = State::Ground;
                        i += 1;
                    }
                    _ => {
                        // Unknown two-byte escape; drop it.
                        state = State::Ground;
                    }
                }
                i += 1;
            }
            State::Csi => {
                // Final byte of a CSI sequence is in the 0x40..=0x7e range.
                if (0x40..=0x7e).contains(&b) {
                    state = State::Ground;
                }
                i += 1;
            }
            State::Osc => {
                // OSC ends with BEL or the string terminator (ESC \).
                if b == 0x07 {
                    state = State::Ground;
                    i += 1;
                } else if b == 0x1b && i + 1 < len && bytes[i + 1] == b'\\' {
                    state = State::Ground;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            State::Charset => {
                // One designator byte follows the paren.
                state = State::Ground;
                i += 1;
            }
        }
    }

    out
}

/// Append an ASCII byte to the buffer. Non-ASCII bytes are dropped: the
/// detection needle is pure ASCII, so skipping multi-byte UTF-8 keeps the
/// buffer small and avoids lossy character handling.
fn push_char(out: &mut String, b: u8) {
    if b.is_ascii() {
        out.push(b as char);
    }
}

/// A rolling detector for the shell's `command not found` message.
#[derive(Debug, Default)]
pub struct CommandNotFoundDetector {
    buffer: String,
}

impl CommandNotFoundDetector {
    /// Create an empty detector.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
        }
    }

    /// Feed a raw PTY chunk: strip ANSI and buffer it. Returns the
    /// offending command name when the signature phrase appears (and
    /// resets the buffer so the same message is not reported again);
    /// `None` otherwise.
    pub fn feed(&mut self, raw: &[u8]) -> Option<String> {
        self.buffer.push_str(&strip_ansi(raw));
        if self.buffer.len() > BUFFER_CAP {
            // Keep the most recent characters (the newest prompt/output matters).
            let excess = self.buffer.len() - BUFFER_CAP;
            self.buffer.drain(..excess);
        }

        if let Some(command) = detect_command_not_found(&self.buffer) {
            self.buffer.clear();
            Some(command)
        } else {
            None
        }
    }
}

/// Find the signature phrase in `text` and, if present, return the offending
/// command name.
///
/// Three shapes are recognized: bash/zsh's `… command not found` (the name is
/// the segment before the final `:`), cmd's `'x' is not recognized as an
/// internal or external command,` and PowerShell's `The term 'x' is not
/// recognized as the name of a cmdlet, …` (both quote the name in single
/// quotes). The bash/zsh matching is unchanged.
#[must_use]
pub fn detect_command_not_found(text: &str) -> Option<String> {
    if let Some(idx) = text.rfind(NEEDLE) {
        // Everything before the phrase looks like "bash: cmd:" or "cmd:". The
        // command name is the segment immediately before the final ':' (which
        // precedes the phrase). This handles both the plain form and the
        // shell-prefixed form.
        let before = text[..idx].trim_end();
        // The trailing ':' before the phrase yields an empty segment; skip
        // empties to get the command name (handles "cmd:" and "shell: cmd:").
        let name = before
            .rsplit(':')
            .find(|seg| !seg.trim().is_empty())
            .map(str::trim);
        return match name {
            Some(n) if !n.is_empty() => Some(n.to_owned()),
            _ => None,
        };
    }
    // The Windows shells quote the offending name in single quotes.
    if let Some(idx) = text.rfind(PS_NEEDLE) {
        return quoted_name(text[..idx].trim_end());
    }
    if let Some(idx) = text.rfind(CMD_NEEDLE) {
        return quoted_name(text[..idx].trim_end());
    }
    None
}

/// The last single-quoted token in `text` (`The term 'x' ` → `x`).
///
/// Used for the Windows shells' messages, which name the command inside quotes
/// rather than after a colon.
fn quoted_name(text: &str) -> Option<String> {
    let end = text.rfind('\'')?;
    let start = text[..end].rfind('\'')?;
    let name = text[start + 1..end].trim();
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_color() {
        let input = b"\x1b[31merror\x1b[0m";
        assert_eq!(strip_ansi(input), "error");
    }

    #[test]
    fn strips_cursor_movement() {
        let input = b"\x1b[2J\x1b[H\x1b[10;20Hhello";
        assert_eq!(strip_ansi(input), "hello");
    }

    #[test]
    fn strips_osc_title() {
        let input = b"before\x1b]0;my title\x07after";
        assert_eq!(strip_ansi(input), "beforeafter");
    }

    #[test]
    fn keeps_plain_text() {
        assert_eq!(strip_ansi(b"ls -la\n"), "ls -la\n");
    }

    #[test]
    fn detects_plain_command_not_found() {
        let text = "bash: frobnicate: command not found\n";
        assert_eq!(
            detect_command_not_found(text),
            Some("frobnicate".to_owned())
        );
    }

    #[test]
    fn detects_colored_command_not_found() {
        let text = "bash: \x1b[1mweirdcmd\x1b[0m: command not found\n";
        let stripped = strip_ansi(text.as_bytes());
        assert_eq!(
            detect_command_not_found(&stripped),
            Some("weirdcmd".to_owned())
        );
    }

    #[test]
    fn no_phrase_returns_none() {
        assert_eq!(detect_command_not_found("all good here"), None);
    }

    #[test]
    fn detector_fires_and_resets() {
        let mut d = CommandNotFoundDetector::new();
        assert_eq!(
            d.feed(b"bash: nope: command not found\n"),
            Some("nope".to_owned())
        );
        // After firing, the buffer is cleared, so later chunks are judged
        // on their own.
        assert!(d.buffer.is_empty());
        assert_eq!(d.feed(b"all good\n"), None);
    }

    /// Task 062: cmd.exe's "not recognized" message, whose command name is in
    /// single quotes.
    #[test]
    fn detects_cmd_command_not_found() {
        let text = "'frobnicate' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n";
        assert_eq!(
            detect_command_not_found(text),
            Some("frobnicate".to_owned())
        );
    }

    /// Task 062: PowerShell's "not recognized" message (with its trailing
    /// "Check the spelling…" sentence).
    #[test]
    fn detects_powershell_command_not_found() {
        let text = "The term 'frobnicate' is not recognized as the name of a cmdlet, function, script file, or operable program. Check the spelling of the name, or if a path was included, verify that the path is correct and try again.";
        assert_eq!(
            detect_command_not_found(text),
            Some("frobnicate".to_owned())
        );
    }

    /// The detector fires on the PowerShell form and resets, exactly like the
    /// bash path.
    #[test]
    fn detector_fires_on_powershell_and_resets() {
        let mut d = CommandNotFoundDetector::new();
        assert_eq!(
            d.feed(b"The term 'nope' is not recognized as the name of a cmdlet, function, script file, or operable program. Check the spelling of the name."),
            Some("nope".to_owned())
        );
        assert!(d.buffer.is_empty());
        assert_eq!(d.feed(b"all good\n"), None);
    }

    /// The Windows needles never fire without a quoted name, so ordinary prose
    /// mentioning the phrase does not start an AI turn.
    #[test]
    fn windows_needles_require_a_quoted_name() {
        assert_eq!(detect_command_not_found("the term is not recognized"), None);
        assert_eq!(
            detect_command_not_found("is not recognized as an internal or external command"),
            None
        );
        assert_eq!(
            detect_command_not_found("The term '' is not recognized as the name of a cmdlet"),
            None
        );
    }
}
