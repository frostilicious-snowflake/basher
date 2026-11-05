//! Terminal state: wraps `alacritty_terminal::Term` (the VT100/xterm state
//! machine) and a `vte::Parser` that feeds PTY bytes into it.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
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
