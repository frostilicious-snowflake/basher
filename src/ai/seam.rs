//! AI-fallback seam: detect the shell's `command not found` (exit 127) message in
//! the ANSI-stripped PTY output and hand it to a stub hook.
//!
//! **No LLM, tools, or config in this phase** — the hook only logs. The detection
//! and hook signature are the stable seam that later phases build on.

/// Maximum retained characters of stripped output used for detection.
const BUFFER_CAP: usize = 4096;
/// The signature phrase bash prints for an unknown command (exit 127).
const NEEDLE: &str = "command not found";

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
            },
            State::Escape => {
                match b {
                    b'[' => state = State::Csi,
                    b']' => state = State::Osc,
                    b'(' | b')' | b'*' | b'+' => state = State::Charset,
                    b'=' | b'>' => {
                        // Two-byte mode set/reset; consume both.
                        state = State::Ground;
                        i += 1;
                    },
                    _ => {
                        // Unknown two-byte escape; drop it.
                        state = State::Ground;
                    },
                }
                i += 1;
            },
            State::Csi => {
                // Final byte of a CSI sequence is in the 0x40..=0x7e range.
                if (0x40..=0x7e).contains(&b) {
                    state = State::Ground;
                }
                i += 1;
            },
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
            },
            State::Charset => {
                // One designator byte follows the paren.
                state = State::Ground;
                i += 1;
            },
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

    /// Feed a raw PTY chunk: strip ANSI, buffer it, and fire the hook if the
    /// signature phrase appears.
    pub fn feed(&mut self, raw: &[u8]) {
        self.buffer.push_str(&strip_ansi(raw));
        if self.buffer.len() > BUFFER_CAP {
            // Keep the most recent characters (the newest prompt/output matters).
            let excess = self.buffer.len() - BUFFER_CAP;
            self.buffer.drain(..excess);
        }

        if let Some(command) = detect_command_not_found(&self.buffer) {
            on_command_not_found(&command);
            // Reset so the same message is not reported again.
            self.buffer.clear();
        }
    }
}

/// Find the signature phrase in `text` and, if present, return the offending
/// command name (the text on that line before `: command not found`).
#[must_use]
pub fn detect_command_not_found(text: &str) -> Option<String> {
    let idx = text.rfind(NEEDLE)?;
    // Everything before the phrase looks like "bash: cmd:" or "cmd:". The command
    // name is the segment immediately before the final ':' (which precedes the
    // phrase). This handles both the plain form and the shell-prefixed form.
    let before = text[..idx].trim_end();
    // The trailing ':' before the phrase yields an empty segment; skip empties to
    // get the command name (handles "cmd:" and "shell: cmd:").
    let name = before
        .rsplit(':')
        .find(|seg| !seg.trim().is_empty())
        .map(str::trim);
    match name {
        Some(n) if !n.is_empty() => Some(n.to_owned()),
        _ => None,
    }
}

/// Stub hook invoked when the shell reports an unknown command.
///
/// This is the stable seam for the AI fallback. In this phase it only logs;
/// later phases will route the command to the LLM agent.
pub fn on_command_not_found(command: &str) {
    // Intentional no-op beyond logging — no LLM call in this phase.
    eprintln!("[basher:ai-seam] command not found: {command:?} (no LLM in this phase)");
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
        d.feed(b"bash: nope: command not found\n");
        // After firing, the buffer is cleared, so the same text won't refire.
        assert!(d.buffer.is_empty());
    }
}
