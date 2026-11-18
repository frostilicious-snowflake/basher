//! Output filter: keep the shell's `command not found` (exit 127) line out of
//! the rendered grid while AI is enabled (DC-019). The line is dropped from the
//! PTY→VT byte stream; the seam detector still sees the raw stream, so
//! detection is unaffected and a turn still starts.
//!
//! When AI is disabled the filter is a pure byte pass-through: the terminal
//! behaves exactly like a native one and errors stay visible.
//!
//! DC-032 reverted the DC-020 suspension machinery: a 404 with AI enabled
//! starts the turn directly, and the 127 line is dropped silently exactly
//! like the standing DC-019 filter. The quote choice never suspends (its
//! intercepted Enter never reaches the shell, so there is no shell output to
//! hold back).
//!
//! Lines are delimited by `\n` and `\r` (so `\r\n` and `\r`-only streams are
//! both tolerated). A complete line that *is* the shell's own message — the
//! same line-anchored shape test the seam fires on ([`line_is_shell_not_found`],
//! never a bare phrase match: a `cat README.md` line must stay visible) — is
//! dropped (its line break included); every other byte is forwarded byte-exact.
//! A trailing partial line is held back until it is complete (it may still turn
//! out to be the message); [`LineFilter::flush`] releases it. A partial line
//! that grows past [`MAX_PENDING`] bytes without a line break is flushed as
//! display bytes (safety valve).

use crate::ai::seam::{line_is_shell_not_found, strip_ansi};

/// Safety valve: a pending line longer than this without a line break is
/// flushed as display bytes (so a runaway stream can't buffer forever).
const MAX_PENDING: usize = 8192;

/// A line-aware byte filter that drops the shell's own `command not found`
/// lines.
#[derive(Debug)]
pub struct LineFilter {
    pending: Vec<u8>,
    enabled: bool,
}

impl LineFilter {
    /// Create a filter. `enabled` mirrors `AiAvailability::is_enabled()`.
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            pending: Vec::new(),
            enabled,
        }
    }

    /// Feed a raw PTY chunk; returns the bytes that may be rendered to the VT.
    ///
    /// Disabled: the chunk is returned unchanged. Enabled: complete lines
    /// containing the signature phrase (after ANSI stripping) are dropped; all
    /// other bytes are forwarded byte-exact. A trailing partial line is held
    /// back (call [`flush`](Self::flush) to release it).
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        if !self.enabled {
            return chunk.to_vec();
        }

        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let (mut out, rest) = scan_lines(&buf);

        let rest_len = rest.len();
        if rest_len > MAX_PENDING {
            // Safety valve: flush the runaway partial line as display bytes.
            out.extend_from_slice(&rest);
        } else {
            self.pending = rest;
        }

        out
    }

    /// Release any held-back partial line (returned as display bytes) and clear
    /// the pending buffer. Used so the shell's fresh prompt — which never ends
    /// with a line break — is rendered promptly.
    pub fn flush(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    /// Re-derive the enabled flag from a reloaded config (task 026): after a
    /// Settings → Save the filter must mirror the new AI availability with no
    /// restart. Toggling never touches the pending state.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}

/// Split `buf` into complete lines and a trailing partial: needle lines are
/// dropped, the rest forwarded byte-exact.
fn scan_lines(buf: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, &b) in buf.iter().enumerate() {
        if b == b'\n' || b == b'\r' {
            let line = &buf[start..=i];
            if !line_is_command_not_found(line) {
                out.extend_from_slice(line);
            }
            start = i + 1;
        }
    }
    (out, buf[start..].to_vec())
}

/// Whether the (ANSI-stripped) `line` *is* the shell's own message. The shape
/// test is shared with the seam so the detector and the filter agree.
fn line_is_command_not_found(line: &[u8]) -> bool {
    line_is_shell_not_found(&strip_ansi(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_is_a_byte_identical_passthrough() {
        let mut f = LineFilter::new(false);
        let input = b"bash: x: command not found\nnext line\r\npartial";
        assert_eq!(f.feed(input), input.to_vec());
        // A disabled filter never buffers.
        assert!(f.flush().is_empty());
    }

    #[test]
    fn needle_line_is_dropped() {
        let mut f = LineFilter::new(true);
        let out = f.feed(b"ok\nbash: x: command not found\nafter\n");
        assert_eq!(out, b"ok\nafter\n".to_vec());
    }

    #[test]
    fn set_enabled_toggles_the_filter_live() {
        let mut f = LineFilter::new(false);
        let input = b"bash: x: command not found\n";
        assert_eq!(f.feed(input), input.to_vec(), "disabled = pass-through");
        f.set_enabled(true);
        assert_eq!(f.feed(input), Vec::<u8>::new(), "enabled = needle dropped");
        f.set_enabled(false);
        assert_eq!(f.feed(input), input.to_vec(), "back to pass-through");
    }

    #[test]
    fn other_lines_are_byte_exact() {
        let mut f = LineFilter::new(true);
        let input = b"hello\r\nworld\n\x1b[31mred\x1b[0m line\n";
        assert_eq!(f.feed(input), input.to_vec());
    }

    #[test]
    fn needle_split_across_two_chunks_is_dropped() {
        let mut f = LineFilter::new(true);
        let out1 = f.feed(b"bash: x: comm");
        let out2 = f.feed(b"and not found\n");
        assert!(out1.is_empty(), "partial must be held back: {out1:?}");
        assert!(
            out2.is_empty(),
            "completed needle line must be dropped: {out2:?}"
        );
    }

    #[test]
    fn the_following_prompt_text_is_kept() {
        let mut f = LineFilter::new(true);
        let out = f.feed(b"bash: x: command not found\nuser@host:~$ ");
        // The 127 line is dropped; the prompt is a trailing partial line, held
        // back (not dropped). Releasing it (as a turn start would) keeps it.
        assert!(out.is_empty());
        assert_eq!(f.flush(), b"user@host:~$ ".to_vec());
    }

    #[test]
    fn long_no_newline_stream_is_flushed() {
        let mut f = LineFilter::new(true);
        let long = vec![b'x'; MAX_PENDING + 100];
        let out = f.feed(&long);
        // The safety valve flushed the whole (needle-free) stream.
        assert_eq!(out, long);
        assert!(f.flush().is_empty());
    }

    #[test]
    fn cr_only_line_endings_are_tolerated() {
        let mut f = LineFilter::new(true);
        let out = f.feed(b"bash: x: command not found\rkept\r");
        // The `\r`-terminated 127 line is dropped; the rest is kept.
        assert_eq!(out, b"kept\r".to_vec());
    }

    /// BR-011: prose that mentions the phrase is not the shell's message. It
    /// used to be dropped from the display (and start a turn) on
    /// `cat README.md`.
    #[test]
    fn prose_containing_the_phrase_is_kept() {
        for line in [
            b"- anything else \xe2\x86\x92 the assistant, with no `command not found` round trip;\n".as_slice(),
            b"README.md:26: a `command not found` line printed by the app\n".as_slice(),
            b"the shell says: command not found\n".as_slice(),
        ] {
            let mut f = LineFilter::new(true);
            assert_eq!(f.feed(line), line.to_vec(), "prose was dropped: {line:?}");
        }
    }

    /// zsh's message is the shell's own line too, so the filter drops it.
    #[test]
    fn zsh_message_is_dropped() {
        let mut f = LineFilter::new(true);
        assert_eq!(f.feed(b"zsh: command not found: x\n"), Vec::<u8>::new());
    }
}
