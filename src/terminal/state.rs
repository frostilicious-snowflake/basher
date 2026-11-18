//! Terminal state: wraps `alacritty_terminal::Term` (the VT100/xterm state
//! machine) and a `vte::Parser` that feeds PTY bytes into it.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{viewport_to_point, Config, Term, TermMode};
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

    /// Whether the app asked for **application cursor keys** (DECCKM,
    /// `ESC[?1h`), the mode ncurses programs (`less`, `htop`, `tmux`, …) set
    /// so the cursor keys arrive as `ESC O A`/`ESC O B` instead of
    /// `ESC [ A`/`ESC [ B`.
    ///
    /// alacritty tracks the mode as [`TermMode::APP_CURSOR`], toggled by the
    /// same state machine that parses the app's output. A terminal that
    /// ignores it sends the app a key its terminfo does not bind — the exact
    /// "the arrow keys do nothing in less" failure.
    #[must_use]
    pub fn app_cursor_keys(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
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

    /// Start a simple text selection at a *viewport* point (task 088,
    /// DC-075): `line`/`column` are grid cells relative to what is on screen,
    /// and the display offset is applied here so a selection survives
    /// scrolling into the history.
    ///
    /// The selection itself lives in the alacritty `Term` (it already clears
    /// and rotates a selection when the grid changes), so there is one source
    /// of truth for what is selected and how it is rendered.
    pub fn start_selection(&mut self, line: usize, column: usize) {
        let point = self.viewport_point(line, column);
        self.term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    }

    /// Extend the active selection to a *viewport* point (the drag).
    pub fn extend_selection(&mut self, line: usize, column: usize) {
        let point = self.viewport_point(line, column);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, Side::Right);
        }
    }

    /// The selected text, or `None` when nothing is selected.
    #[must_use]
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    /// Whether a selection is active (the highlight and the copy key are only
    /// meaningful then).
    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.term.selection.is_some()
    }

    /// Drop the selection (a new click elsewhere, or after the user copied).
    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    /// A viewport point as a grid point (the display offset applied).
    fn viewport_point(&self, line: usize, column: usize) -> Point {
        viewport_to_point(
            self.term.grid().display_offset(),
            Point::new(line, Column(column)),
        )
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
    fn app_cursor_keys_follows_decckm() {
        let mut state = TerminalState::new(24, 80);
        assert!(
            !state.app_cursor_keys(),
            "the normal cursor-key mode starts on"
        );
        // DECCKM, the mode less/htop/tmux request before reading keys.
        state.feed(b"\x1b[?1h");
        assert!(
            state.app_cursor_keys(),
            "an app that sets application cursor keys must get ESC O A/B/C/D"
        );
        state.feed(b"\x1b[?1l");
        assert!(
            !state.app_cursor_keys(),
            "leaving the app restores the normal mode"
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
    fn a_flood_does_not_drag_a_scrolled_back_viewport() {
        // Task 108 (DC-093): while the user is scrolled back, new output must
        // not drag the view. alacritty keeps the *visible lines* fixed when the
        // grid scrolls under a non-zero display offset, so Basher's shell path
        // (a plain `feed`) needs no special case — this pins that guarantee,
        // which the `↓ N new lines` affordance is built on.
        let mut state = TerminalState::new(6, 20);
        for i in 0..40 {
            state.feed(format!("line {i}\r\n").as_bytes());
        }
        state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(5));
        assert!(
            state.term().grid().display_offset() > 0,
            "the viewport is scrolled back"
        );
        let before = viewport_text(&mut state);
        for i in 0..5_000 {
            state.feed(format!("flood {i}\r\n").as_bytes());
        }
        assert_eq!(
            viewport_text(&mut state),
            before,
            "5000 lines arrived and the viewport must not have moved"
        );
        // And the explicit way back to the live output (the `End` key).
        state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        assert_eq!(state.term().grid().display_offset(), 0);
        assert_ne!(viewport_text(&mut state), before);
    }

    /// The visible grid as text — through the same renderer the frame uses.
    fn viewport_text(state: &mut TerminalState) -> String {
        let area = ratatui::layout::Rect::new(0, 0, 20, 6);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        crate::terminal::render::draw(&mut buf, state.term(), area);
        let mut out = String::new();
        for y in 0..6 {
            for x in 0..20 {
                out.push(buf[(x, y)].symbol().chars().next().unwrap_or(' '));
            }
            out.push('\n');
        }
        out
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

    #[test]
    fn a_selection_carries_the_text_it_covered() {
        // Task 088 (DC-075): the selection lives in the alacritty Term, so the
        // copied text is exactly what the terminal says is selected.
        let mut state = TerminalState::new(24, 80);
        state.feed(b"first line\r\nsecond line\r\n");
        assert!(!state.has_selection());
        assert_eq!(state.selection_text(), None);
        state.start_selection(0, 0);
        assert!(state.has_selection());
        state.extend_selection(1, 5);
        assert_eq!(
            state.selection_text().as_deref(),
            Some("first line\nsecond"),
            "the drag covers rows 0..=1 up to column 5"
        );
        state.clear_selection();
        assert!(!state.has_selection());
        assert_eq!(state.selection_text(), None);
    }

    #[test]
    fn a_selection_follows_the_text_when_the_view_scrolls() {
        // The viewport point is converted with the display offset, and
        // alacritty rotates the stored selection with the grid: scrolling into
        // the history keeps the same *text* selected.
        let mut state = TerminalState::new(4, 20);
        for i in 0..12 {
            state.feed(format!("line {i}\r\n").as_bytes());
        }
        state.start_selection(0, 0);
        state.extend_selection(1, 3);
        let before = state.selection_text();
        assert!(before.is_some());
        state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(2));
        assert_eq!(
            state.selection_text(),
            before,
            "the selection moved with it"
        );
    }

    #[test]
    fn selection_methods_do_not_panic_on_degenerate_geometry() {
        // A drag past the grid, and an extend with no selection, must be
        // harmless (defensive: the app clamps, the seam never panics).
        let mut state = TerminalState::new(3, 5);
        state.feed(b"abcde\r\nfghij");
        state.extend_selection(9, 9); // no selection yet: nothing to extend
        assert!(!state.has_selection());
        // A backwards drag (bottom-right to top-left): alacritty keeps the
        // anchor's side with the anchor, so the range is the same cells a
        // forward drag over them would cover, minus the anchor's own cell.
        state.start_selection(2, 4);
        state.extend_selection(0, 0);
        assert_eq!(state.selection_text().as_deref(), Some("bcde\nfghij"));
    }
}
