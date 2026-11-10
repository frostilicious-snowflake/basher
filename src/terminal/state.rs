//! Terminal state: wraps `alacritty_terminal::Term` (the VT100/xterm state
//! machine) and a `vte::Parser` that feeds PTY bytes into it.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

/// Maximum scrollback lines kept in the grid history.
pub const SCROLLBACK_LINES: usize = 10_000;

/// A screen-size value satisfying alacritty's `Dimensions` bound.
///
/// `total_lines` equals the visible rows here because the scrollback history is
/// managed separately by the grid (from `Config::scrolling_history`).
#[derive(Clone, Copy)]
struct TermSize {
    rows: usize,
    cols: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// The terminal grid state. Owns the alacritty `Term` and the VTE processor that
/// feeds PTY bytes into it.
pub struct TerminalState {
    term: Term<VoidListener>,
    processor: Processor,
}

impl TerminalState {
    /// Create a terminal state for a grid of `rows` x `cols`.
    #[must_use]
    pub fn new(rows: usize, cols: usize) -> Self {
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            ..Default::default()
        };
        let dimensions = TermSize { rows, cols };
        let term = Term::new(config, &dimensions, VoidListener);
        Self {
            term,
            processor: Processor::new(),
        }
    }

    /// Feed a chunk of raw PTY bytes into the state machine.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
    }

    /// The terminal modes the shell app has requested (task 009).
    ///
    /// The alacritty `Term` tracks the DECSET/DECRST private modes
    /// internally, including the mouse-tracking trio `1000` (clicks,
    /// `MOUSE_REPORT_CLICK`), `1002` (drag, `MOUSE_DRAG`), `1003` (motion,
    /// `MOUSE_MOTION`) and the encodings `1005` (`UTF8_MOUSE`) / `1006`
    /// (`SGR_MOUSE`). `1015` (urxvt) is not tracked by the vendored
    /// alacritty_terminal 0.26, so it leaves every encoding bit unset — the
    /// mouse router falls back to X10 for it, which is what nano/htop/vim
    /// never request anyway (they all use 1006).
    #[must_use]
    pub fn mouse_mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Whether a full-screen app currently owns the screen (task 057,
    /// DC-047): the alternate screen is active.
    ///
    /// nano, vim, less, htop and friends enter the alternate screen with
    /// `ESC[?1049h` and leave it with `ESC[?1049l`; the alacritty `Term`
    /// tracks that as `TermMode::ALT_SCREEN`, toggled live by the same state
    /// machine that parses the app's output. It is therefore the single
    /// source of truth for "the app owns the keyboard", like [`mouse_mode`]
    /// is for DC-022's mouse routing — no separate app-mode flag can drift
    /// from what the app actually did.
    ///
    /// Only DECSET `1049` is tracked by the vendored alacritty_terminal 0.26
    /// (the older `?47h` / `?1047h` are parsed as unknown modes and dropped);
    /// every app that matters here uses 1049.
    ///
    /// [`mouse_mode`]: TerminalState::mouse_mode
    #[must_use]
    pub fn app_owns_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Resize the grid to a new `rows` x `cols`.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let dimensions = TermSize { rows, cols };
        self.term.resize(dimensions);
    }

    /// A mutable reference to the underlying `Term` (for rendering / scrolling).
    #[must_use]
    pub fn term(&mut self) -> &mut Term<VoidListener> {
        &mut self.term
    }
}

/// Smallest dimension handed to the PTY: matches the grid's minimum so the shell
/// and the grid never disagree about the degenerate-size floor.
const MIN_PTY_DIM: usize = 2;

/// Convenience: resize the PTY to match a new terminal size, returning the size
/// in `u16`. Clamps to the PTY's supported range, with the same 2x2 floor as the
/// grid so a degenerate outer size (0x0, 1x1, ...) cannot propagate.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn pty_size(rows: usize, cols: usize) -> (u16, u16) {
    let rows = rows.clamp(MIN_PTY_DIM, u16::MAX as usize) as u16;
    let cols = cols.clamp(MIN_PTY_DIM, u16::MAX as usize) as u16;
    (rows, cols)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mouse_mode_starts_empty() {
        let state = TerminalState::new(24, 80);
        // The grid starts with SHOW_CURSOR/LINE_WRAP/ALTERNATE_SCROLL/
        // URGENCY_HINTS set; no mouse bits.
        assert!(!state
            .mouse_mode()
            .intersects(TermMode::MOUSE_MODE | TermMode::SGR_MOUSE | TermMode::UTF8_MOUSE));
    }

    #[test]
    fn decset_sets_the_mouse_tracking_bits() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"\x1b[?1000h");
        assert!(state.mouse_mode().contains(TermMode::MOUSE_REPORT_CLICK));
        // The tracking protocols are mutually exclusive in the alacritty
        // Term (DECSET 1002/1003 clear the other bits): htop/nano/vim send
        // 1000, 1002 and 1003 in sequence, so the last one wins — but any
        // of them puts the `MOUSE_MODE` bits on, which is all the router
        // needs.
        state.feed(b"\x1b[?1002h");
        assert!(state.mouse_mode().contains(TermMode::MOUSE_DRAG));
        state.feed(b"\x1b[?1003h");
        assert!(state.mouse_mode().contains(TermMode::MOUSE_MOTION));
        assert!(state.mouse_mode().intersects(TermMode::MOUSE_MODE));
        state.feed(b"\x1b[?1006h");
        assert!(state.mouse_mode().contains(TermMode::SGR_MOUSE));
    }

    #[test]
    fn decrst_clears_the_mouse_tracking_bits() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"\x1b[?1000h");
        state.feed(b"\x1b[?1006h");
        state.feed(b"\x1b[?1000l");
        state.feed(b"\x1b[?1006l");
        let mode = state.mouse_mode();
        assert!(!mode.intersects(TermMode::MOUSE_MODE));
        assert!(!mode.contains(TermMode::SGR_MOUSE));
    }

    #[test]
    fn the_sgr_and_utf8_encodings_are_mutually_exclusive() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"\x1b[?1006h");
        assert!(state.mouse_mode().contains(TermMode::SGR_MOUSE));
        assert!(!state.mouse_mode().contains(TermMode::UTF8_MOUSE));
        state.feed(b"\x1b[?1005h");
        assert!(state.mouse_mode().contains(TermMode::UTF8_MOUSE));
        assert!(!state.mouse_mode().contains(TermMode::SGR_MOUSE));
    }

    #[test]
    fn the_urxvt_mode_is_not_tracked_so_x10_is_the_fallback() {
        // alacritty_terminal 0.26 has no bit for DECSET 1015: requesting it
        // must not set the SGR bit, so the router falls back to X10.
        let mut state = TerminalState::new(24, 80);
        state.feed(b"\x1b[?1000h");
        state.feed(b"\x1b[?1015h");
        assert!(!state.mouse_mode().contains(TermMode::SGR_MOUSE));
    }

    #[test]
    fn alt_screen_sets_and_clears_the_app_ownership_bit() {
        let mut state = TerminalState::new(24, 80);
        assert!(
            !state.app_owns_screen(),
            "the grid starts on the main screen"
        );
        state.feed(b"\x1b[?1049h");
        assert!(
            state.app_owns_screen(),
            "nano/vim/less/htop enter with 1049h"
        );
        state.feed(b"\x1b[?1049l");
        assert!(
            !state.app_owns_screen(),
            "leaving restores Basher's keyboard"
        );
    }

    #[test]
    fn the_older_alternate_screen_modes_are_not_tracked() {
        // alacritty_terminal 0.26 maps only DECSET 1049; ?47h/?47l are parsed
        // as unknown modes and dropped. No app Basher ships against uses them
        // (nano/vim/less/htop all send 1049), but the limitation is pinned
        // here rather than assumed.
        let mut state = TerminalState::new(24, 80);
        state.feed(b"\x1b[?47h");
        assert!(!state.app_owns_screen());
        state.feed(b"\x1b[?1049h");
        state.feed(b"\x1b[?47l");
        assert!(
            state.app_owns_screen(),
            "a stray ?47l must not clear the tracked 1049 state"
        );
    }

    #[test]
    fn pty_size_floors_degenerate_sizes_at_the_grid_minimum() {
        // Degenerate sizes are floored to 2x2, matching the grid minimum.
        assert_eq!(pty_size(0, 0), (2, 2));
        assert_eq!(pty_size(1, 1), (2, 2));
        // Sane sizes pass through unchanged (rows, cols order preserved).
        assert_eq!(pty_size(24, 80), (24, 80));
        // Nothing is clamped at the top end beyond the `u16` ceiling.
        assert_eq!(pty_size(usize::MAX, usize::MAX), (u16::MAX, u16::MAX));
    }
}
