//! The composed inline overlay (DC-019, extracted in task 145): the
//! `Overlay` model — the anchor screen row and the visible lines, plain
//! (DC-019's transcript) or boxed (DC-104's picker box) — the picker's
//! `ModalTransition` (DC-089), and the overlay's pure geometry (area,
//! anchor, clamp, screen-row mapping). The whole module is `App`-free:
//! only `&Overlay`, `Rect` and the ratatui frame cross in.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::theme;

/// A composed inline overlay (DC-019): the anchor screen row (one below the
/// shell cursor) and the visible lines (the tail).
///
/// A **picker** (the palette, `:undo`, `Ctrl+R`, `:resume`, the reply overlay)
/// is drawn as a floating **box** — a bordered, filled panel over the grid, so
/// the content behind it (the startup banner, shell output) never bleeds
/// through. The transcript, the choices and the lane are plain lines painted
/// directly over the grid.
#[derive(Debug, Clone)]
pub(crate) struct Overlay {
    /// The screen row (0-based within the visible screen) where the first
    /// overlay line is drawn.
    pub(crate) anchor_row: usize,
    /// The visible lines (the tail, capped to the space below the cursor).
    /// Already styled — the model's answer lines carry their markdown spans.
    pub(crate) lines: Vec<Line<'static>>,
    /// The index (within `lines`) of the `⏺ Reasoning…` marker line, when a
    /// turn's transcript is visible and the marker survived the tail cap.
    /// Left-click target for toggling the streamed reasoning (DC-060).
    pub(crate) reasoning_row: Option<usize>,
    /// Whether to draw a floating box (fill + border) around the lines.
    pub(crate) is_boxed: bool,
}

impl Overlay {
    /// A plain overlay (the transcript, a choice, the lane): no frame — the
    /// lines paint directly over the grid.
    pub(crate) fn plain(
        anchor_row: usize,
        lines: Vec<Line<'static>>,
        reasoning_row: Option<usize>,
    ) -> Self {
        Self {
            anchor_row,
            lines,
            reasoning_row,
            is_boxed: false,
        }
    }

    /// A boxed picker overlay: a bordered, `bar_bg`-filled floating box.
    pub(crate) fn boxed(anchor_row: usize, lines: Vec<Line<'static>>) -> Self {
        Self {
            anchor_row,
            lines,
            reasoning_row: None,
            is_boxed: true,
        }
    }
}

/// A picker's modal transition (task 102, DC-089), resolved before the draw
/// and handed to the registry inside it.
pub(crate) enum ModalTransition {
    /// A picker just opened: its cells are snapshotted from the composed
    /// frame *inside* the draw (they exist only after it is composed).
    Open(Rect),
    /// A picker just closed: its exit cells are the cached snapshot of its
    /// last composed frame (ratatui 0.30 exposes no previous-frame buffer,
    /// and the picker is gone from this one).
    Close { rect: Rect, cells: Buffer },
    /// No transition; the picker, if open, keeps displaying.
    None,
}

/// Draw the composed overlay into `f`, starting at the anchor row.
///
/// A plain overlay (the transcript, a choice, the lane) paints its lines
/// directly. A boxed picker paints a floating box first: a `bar_bg` fill
/// behind an all-sides border, then its lines inside — so the grid content
/// underneath (a banner, shell output) can never bleed through the box. The
/// lines are already capped to fit by [`App::compose_overlay`], and
/// [`overlay_area`] re-clamps the box to the grid's bottom as a defense
/// (task 010).
pub(crate) fn draw_overlay(f: &mut ratatui::Frame, overlay: &Overlay, term_area: Rect) {
    let Some(area) = overlay_area(overlay, term_area) else {
        return;
    };
    if overlay.is_boxed {
        let surface = Style::default().bg(theme::bar_bg()).fg(theme::fg());
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme::ansi(8)).bg(theme::bar_bg()))
            .style(surface);
        let inner = block.inner(area);
        // Clear the box area first: a Paragraph only writes the cells its text
        // covers, so without this the grid's own glyphs (a banner, shell
        // output) would still show through the gaps between a picker's rows.
        // `Clear` blanks every symbol; `set_style` then fills the box surface.
        f.render_widget(ratatui::widgets::Clear, area);
        f.buffer_mut().set_style(area, surface);
        f.render_widget(block, area);
        let rows = (inner.height as usize).min(overlay.lines.len());
        f.render_widget(Paragraph::new(&overlay.lines[..rows]).style(surface), inner);
    } else {
        f.render_widget(Paragraph::new(&overlay.lines[..area.height as usize]), area);
    }
}

/// The area the overlay renders into, or `None` when nothing should be
/// drawn: an out-of-range anchor draws nothing, and the lines are capped to
/// the space between the anchor and the bottom of the grid, so the overlay
/// can never paint past the grid's bottom (task 010). A boxed overlay reserves
/// two extra rows for its top and bottom borders.
#[must_use]
pub(crate) fn overlay_area(overlay: &Overlay, term_area: Rect) -> Option<Rect> {
    if overlay.lines.is_empty() {
        return None;
    }
    let border = u16::from(overlay.is_boxed) * 2;
    let anchor = overlay.anchor_row as u16;
    let height = term_area.height.checked_sub(anchor)?;
    if height == 0 {
        return None;
    }
    let height = (overlay.lines.len() as u16 + border).min(height);
    Some(Rect::new(
        term_area.x,
        term_area.y + anchor,
        term_area.width,
        height,
    ))
}

/// The overlay's anchor screen row (task 011): one row below the shell
/// cursor, plus the extra rows of a multi-row AI-mode editor so the
/// transcript starts below the editor, never on top of it.
#[must_use]
pub(crate) fn overlay_anchor_row(cursor_row: usize, editor_extra_rows: usize) -> usize {
    cursor_row.saturating_add(1 + editor_extra_rows)
}

/// The overlay's anchor clamped to the grid: when there is no room below the
/// cursor (the prompt sits on the grid's last row), the anchor lands on the
/// cursor row itself so the overlay's last line stays visible (task 017: the
/// not-found modal and the live transcript were invisible on a full screen).
#[must_use]
pub(crate) fn overlay_anchor_clamped(anchor_row: usize, grid_height: u16) -> usize {
    anchor_row.min(grid_height.saturating_sub(1) as usize)
}

/// The absolute screen row of the overlay's `⏺ Reasoning…` marker (DC-060):
/// the grid's top row plus the anchor plus the marker's index within the
/// visible lines. `None` when the marker is not on screen (no turn
/// transcript, or it fell out of the tail cap) — the mouse handler only
/// toggles on a hit.
#[must_use]
pub(crate) fn overlay_reasoning_screen_row(overlay: &Overlay, area_y: u16) -> Option<u16> {
    overlay.reasoning_row.map(|row| {
        area_y
            .saturating_add(overlay.anchor_row as u16)
            .saturating_add(row as u16)
    })
}

/// The absolute screen row of the panel's `⏺ Reasoning…` marker (DC-060):
/// the panel's top row, plus the frame's top border, plus the header row,
/// plus the marker's row within the visible body window. `None` when the
/// panel is closed or the marker is outside the window.
#[must_use]
pub(crate) fn panel_reasoning_screen_row(reasoning_row: Option<usize>, area_y: u16) -> Option<u16> {
    reasoning_row.map(|row| area_y.saturating_add(2).saturating_add(row as u16))
}
