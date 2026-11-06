//! Output filter: keep the shell's `command not found` (exit 127) line out of
//! the rendered grid while AI is enabled (DC-019). The line is dropped from the
//! PTY→VT byte stream; the seam detector still sees the raw stream, so
//! detection is unaffected and a turn still starts.
//!
//! When AI is disabled the filter is a pure byte pass-through: the terminal
//! behaves exactly like a native one and errors stay visible.
//!
//! DC-020 adds a *suspend* mode for the not-found choice: while a choice is
//! open the filter buffers every display byte (the 127 line included) instead
//! of dropping it, so the choice can either keep the line hidden (accept) or
//! release everything byte-exact with the 127 line(s) revealed in red
//! (decline).
//!
//! Lines are delimited by `\n` and `\r` (so `\r\n` and `\r`-only streams are
//! both tolerated). A complete line whose ANSI-stripped text contains the
//! signature phrase is dropped (its line break included); every other byte is
//! forwarded byte-exact. A trailing partial line is held back until it is
//! complete (it may still turn out to contain the phrase); [`LineFilter::flush`]
//! releases it. A partial line that grows past [`MAX_PENDING`] bytes without a
//! line break is flushed as display bytes (safety valve).
//!
//! [`LineFilter::resume`]: struct.LineFilter::resume
//! [`LineFilter::suspend`]: struct.LineFilter::suspend

use crate::ai::seam::strip_ansi;

/// The shell's `command not found` signature. A line whose stripped text
/// contains it is dropped.
const NEEDLE: &str = "command not found";
/// Safety valve: a pending line longer than this without a line break is
/// flushed as display bytes (so a runaway stream can't buffer forever).
const MAX_PENDING: usize = 8192;
/// While suspended the whole display stream is buffered for the not-found
/// choice; past this cap the buffer is auto-released (127 lines dropped) so a
/// background process can't pin the choice's memory forever.
const MAX_SUSPENDED: usize = 1024 * 1024;
/// SGR sequences wrapping a revealed 127 line (red — DC-020).
const RED: &[u8] = b"\x1b[31m";
const RESET: &[u8] = b"\x1b[0m";

/// A line-aware byte filter that drops `command not found` lines.
#[derive(Debug)]
pub struct LineFilter {
    pending: Vec<u8>,
    enabled: bool,
    /// Whether the not-found choice currently owns the display stream: every
    /// byte is buffered in [`Self::buffer`] until the choice resolves.
    suspended: bool,
    buffer: Vec<u8>,
}

impl LineFilter {
    /// Create a filter. `enabled` mirrors `AiAvailability::is_enabled()`.
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        Self {
            pending: Vec::new(),
            enabled,
            suspended: false,
            buffer: Vec::new(),
        }
    }

    /// Feed a raw PTY chunk; returns the bytes that may be rendered to the VT.
    ///
    /// Disabled: the chunk is returned unchanged. Enabled: complete lines
    /// containing the signature phrase (after ANSI stripping) are dropped; all
    /// other bytes are forwarded byte-exact. A trailing partial line is held
    /// back (call [`flush`](Self::flush) to release it).
    ///
    /// While suspended ([`Self::suspend`], DC-020) every byte is buffered and
    /// nothing is forwarded.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        if !self.enabled {
            return chunk.to_vec();
        }
        if self.suspended {
            self.buffer.extend_from_slice(chunk);
            if self.buffer.len() > MAX_SUSPENDED {
                // Safety valve: release the choice's frozen stream (127 lines
                // stay dropped) so a background process can't buffer forever.
                return self.resume(false);
            }
            return Vec::new();
        }

        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let (mut out, rest) = scan_lines(&buf, false);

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
    /// with a line break — is rendered promptly. A suspended filter has
    /// nothing to flush (its whole stream is buffered for the choice).
    pub fn flush(&mut self) -> Vec<u8> {
        if self.suspended {
            return Vec::new();
        }
        std::mem::take(&mut self.pending)
    }

    /// Re-derive the enabled flag from a reloaded config (task 026): after a
    /// Settings → Save the filter must mirror the new AI availability with no
    /// restart. Toggling never touches the pending/buffered state.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Suspend forwarding: every display byte is buffered until
    /// [`Self::resume`]. Used when a not-found choice opens (DC-020) — the
    /// chunk that triggered it may still contain the 127 line itself, so the
    /// app suspends the filter *before* feeding that chunk. Any held partial
    /// line is folded into the buffer so lines stay intact across the
    /// suspension. A disabled filter is never suspended (it would break the
    /// pass-through contract).
    pub fn suspend(&mut self) {
        if !self.enabled || self.suspended {
            return;
        }
        self.suspended = true;
        let partial = std::mem::take(&mut self.pending);
        self.buffer.extend_from_slice(&partial);
    }

    /// End the suspension and release the buffered bytes.
    ///
    /// `reveal = false` (the choice was accepted): the buffered 127 lines stay
    /// dropped — the same treatment as the standing DC-019 filter — and the
    /// remaining bytes are forwarded byte-exact. `reveal = true` (declined):
    /// the buffered 127 lines are released *in place*, wrapped in red SGR, so
    /// the grid shows exactly what the shell printed (AI-off behavior). The
    /// trailing partial line (the shell's fresh prompt) is released with the
    /// rest: the choice resolves in one step, nothing stays pending.
    pub fn resume(&mut self, reveal: bool) -> Vec<u8> {
        if !self.suspended {
            return Vec::new();
        }
        self.suspended = false;
        let buf = std::mem::take(&mut self.buffer);
        let (mut out, rest) = scan_lines(&buf, reveal);
        out.extend_from_slice(&rest);
        out
    }
}

/// Split `buf` into complete lines and a trailing partial: needle lines are
/// dropped (or red-wrapped when `reveal`), the rest forwarded byte-exact.
fn scan_lines(buf: &[u8], reveal: bool) -> (Vec<u8>, Vec<u8>) {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, &b) in buf.iter().enumerate() {
        if b == b'\n' || b == b'\r' {
            let line = &buf[start..=i];
            if line_is_command_not_found(line) {
                if reveal {
                    out.extend_from_slice(RED);
                    out.extend_from_slice(line);
                    out.extend_from_slice(RESET);
                }
            } else {
                out.extend_from_slice(line);
            }
            start = i + 1;
        }
    }
    (out, buf[start..].to_vec())
}

/// Whether the (ANSI-stripped) `line` contains the `command not found` phrase.
fn line_is_command_not_found(line: &[u8]) -> bool {
    strip_ansi(line).contains(NEEDLE)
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
    fn suspend_buffers_everything_and_resume_drops_needles() {
        let mut f = LineFilter::new(true);
        f.suspend();
        assert!(f.suspended);
        let out = f.feed(b"bash: foo: command not found\nuser@host:~$ ");
        assert!(out.is_empty(), "nothing is forwarded while suspended");
        assert!(
            f.flush().is_empty(),
            "a suspended filter has nothing to flush"
        );
        let released = f.resume(false);
        assert_eq!(released, b"user@host:~$ ".to_vec());
        assert!(!f.suspended);
        // Normal flow resumes: a further needle line is dropped again.
        let out = f.feed(b"bash: bar: command not found\nkept\n");
        assert_eq!(out, b"kept\n".to_vec());
    }

    #[test]
    fn resume_reveal_returns_the_127_line_in_red_byte_exact() {
        let mut f = LineFilter::new(true);
        f.suspend();
        f.feed(b"bash: foo: command not found\nprompt$ ");
        let released = f.resume(true);
        assert_eq!(
            released,
            b"\x1b[31mbash: foo: command not found\n\x1b[0mprompt$ ".to_vec()
        );
        // Resuming twice is a no-op.
        assert!(f.resume(true).is_empty());
    }

    #[test]
    fn suspend_folds_a_partial_line_in_so_the_127_stays_whole() {
        let mut f = LineFilter::new(true);
        let _ = f.feed(b"bash: fo"); // partial 127 line held as pending
        f.suspend(); // the seam fires on the completing chunk
        let out = f.feed(b"o: command not found\nprompt$ ");
        assert!(out.is_empty());
        let released = f.resume(false);
        assert_eq!(released, b"prompt$ ".to_vec());
    }

    #[test]
    fn disabled_filter_never_suspends() {
        let mut f = LineFilter::new(false);
        f.suspend();
        let input = b"bash: x: command not found\nprompt$ ";
        assert_eq!(f.feed(input), input.to_vec());
        assert_eq!(f.resume(true), Vec::<u8>::new());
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
}
