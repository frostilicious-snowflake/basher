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

/// Convenience: resize the PTY to match a new terminal size, returning the size
/// in `u16`. Clamps to the PTY's supported range.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn pty_size(rows: usize, cols: usize) -> (u16, u16) {
    let rows = rows.clamp(1, u16::MAX as usize) as u16;
    let cols = cols.clamp(1, u16::MAX as usize) as u16;
    (rows, cols)
}
