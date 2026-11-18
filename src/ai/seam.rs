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

/// Find the shell's own message in `text` and, if present, return the
/// offending command name.
///
/// The scan is **line-anchored** and shape-aware, because the bare phrase is
/// not evidence of anything: `cat README.md`, `grep -r "command not found"`
/// or any log line containing the words used to start an AI turn on prose
/// (and the 127 filter silently dropped that line from the display).
///
/// Four shapes are recognized, each on its own line:
///
/// - bash's `bash: NAME: command not found` — see [`shell_not_found_line`];
/// - zsh's `zsh: command not found: NAME` — the name *follows* the phrase;
/// - cmd's `'x' is not recognized as an internal or external command,`;
/// - PowerShell's `The term 'x' is not recognized as the name of a cmdlet, …`
///   (both quote the name in single quotes).
///
/// The *last* matching line wins (the newest output is what the seam reacts
/// to).
#[must_use]
pub fn detect_command_not_found(text: &str) -> Option<String> {
    text.rsplit(['\n', '\r'])
        .find_map(|line| shell_not_found_line(line).or_else(|| windows_not_found_line(line)))
}

/// Whether one complete output line is the shell's own `command not found`
/// message. The 127 filter's drop predicate: it and the seam must agree, so
/// the line the detector fires on is exactly the line the filter hides.
#[must_use]
pub fn line_is_shell_not_found(line: &str) -> bool {
    shell_not_found_line(line).is_some() || windows_not_found_line(line).is_some()
}

/// The offending command name when `line` is bash's or zsh's own message,
/// else `None`. `line` must be ANSI-stripped and may carry its line break.
///
/// The shape, not the phrase, is the evidence: bash puts the name before the
/// phrase (`bash: NAME: command not found`, with a `line N:` segment added by
/// a non-interactive subshell), zsh after it (`zsh: command not found: NAME`).
/// A line of prose that merely contains the words matches neither: the phrase
/// must end the line with a `:`-terminated name before it, or be followed by
/// `: NAME`.
#[must_use]
pub fn shell_not_found_line(line: &str) -> Option<String> {
    let line = line.trim_end_matches(['\r', '\n']).trim_end();
    if line.is_empty() {
        return None;
    }
    // bash-shaped: `[shell: ][line N: ]NAME: command not found`
    if let Some(head) = line.strip_suffix(NEEDLE) {
        let head = head.trim_end().strip_suffix(':')?.trim_end();
        let (prefix, name) = match head.rsplit_once(char::is_whitespace) {
            Some((prefix, name)) => (prefix.trim_end(), name),
            None => ("", head),
        };
        if shell_prefix(prefix) && plausible_command_name(name) {
            return Some(name.to_owned());
        }
    }
    // zsh-shaped: `shell: command not found: NAME`
    if let Some(idx) = line.find(NEEDLE) {
        let prefix = line[..idx].trim_end();
        let rest = line[idx + NEEDLE.len()..].trim_start();
        let name = rest.strip_prefix(':')?.trim();
        if shell_prefix(prefix) && plausible_command_name(name) {
            return Some(name.to_owned());
        }
    }
    None
}

/// The Windows shells' message on one line, if it is one.
fn windows_not_found_line(line: &str) -> Option<String> {
    let line = line.trim_end_matches(['\r', '\n']).trim_end();
    for needle in [PS_NEEDLE, CMD_NEEDLE] {
        if let Some(idx) = line.rfind(needle) {
            return quoted_name(line[..idx].trim_end());
        }
    }
    None
}

/// Whether `prefix` is the shell's own lead-in to an error line: empty, or
/// tokens that each end with `:` (`bash:`, `zsh:`, `bash: line 1:`). Prose
/// (`the shell says`) fails this, which is what keeps the phrase in a
/// sentence from firing.
fn shell_prefix(prefix: &str) -> bool {
    let mut tokens = prefix.split_whitespace().peekable();
    while let Some(token) = tokens.next() {
        // `line 1:` is two tokens for one prefix segment.
        if token == "line" && tokens.peek().is_some_and(|next| next.ends_with(':')) {
            let _ = tokens.next();
            continue;
        }
        if !token.ends_with(':') {
            return false;
        }
    }
    true
}

/// Whether `name` can be a command name: non-empty, no whitespace, no
/// quoting or backtick characters (prose quotes the phrase; a shell never
/// quotes the name in these messages).
fn plausible_command_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['`', '\'', '"', ':'])
        && !name.chars().any(char::is_whitespace)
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

    /// BR-011: prose that merely *mentions* the phrase is not the shell's
    /// message. These are the real README lines that started an AI turn (and
    /// were dropped from the display) on `cat README.md`.
    #[test]
    fn prose_containing_the_phrase_does_not_fire() {
        for line in [
            "- anything else → the assistant, immediately, with no `command not found` round trip;",
            "The shell remains the default executor and the old `command not found` seam remains as a safety net.",
            "- the app's *own* output is never mistaken for the shell's: a `command not found` line printed by the app stays on its screen",
            "the shell says: command not found",
            "grep -rn \"command not found\" src/",
            "README.md:26:- anything else, with no `command not found` round trip;",
        ] {
            assert_eq!(
                detect_command_not_found(line),
                None,
                "prose fired the seam: {line:?}"
            );
        }
    }

    /// zsh's message puts the name *after* the phrase; the name must come back
    /// whole, not the shell's own name (the old segment-before-the-colon rule
    /// returned `zsh`).
    #[test]
    fn detects_zsh_command_not_found() {
        assert_eq!(
            detect_command_not_found("zsh: command not found: frobnicate"),
            Some("frobnicate".to_owned())
        );
        assert_eq!(
            detect_command_not_found("zsh: command not found: ll"),
            Some("ll".to_owned())
        );
    }

    /// A non-interactive subshell prefixes the message with its line number.
    #[test]
    fn detects_bash_subshell_command_not_found() {
        assert_eq!(
            detect_command_not_found("bash: line 1: frobnicate: command not found"),
            Some("frobnicate".to_owned())
        );
    }

    /// Only the *last* message in the buffer is reported: the newest output is
    /// what the seam reacts to.
    #[test]
    fn the_last_message_wins() {
        let text = "bash: first: command not found\nbash: second: command not found\n";
        assert_eq!(detect_command_not_found(text), Some("second".to_owned()));
    }

    /// The filter's predicate and the seam's agree on the same line.
    #[test]
    fn the_line_predicate_matches_the_seam() {
        assert!(line_is_shell_not_found("bash: x: command not found\n"));
        assert!(line_is_shell_not_found("zsh: command not found: x"));
        assert!(!line_is_shell_not_found("no `command not found` here;"));
        assert!(!line_is_shell_not_found("plain output\n"));
    }
}
