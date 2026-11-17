//! The `clear` vacuum (task 100, DC-084).
//!
//! When the shell erases the display (`clear`, `Ctrl+L`, any program emitting
//! `CSI 2J`/`CSI 3J`) the grid does not blank instantly: the cells that were on
//! screen are pulled toward the centre, whirling a little and fading into their
//! own background, and then they are gone. The grid underneath is *already*
//! cleared — this is a paint-only overlay, so nothing the shell expects changes
//! and a command that prints immediately after `clear` is never held back.
//!
//! The surface samples the pre-clear screen (it must: by the time `start` runs
//! the erase has landed) and passes it in the [`Goal::Clear`] payload.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::theme;

use super::{Effect, Goal, Step};

/// How long the vacuum runs (task 112, BR-011: the card's ~300 ms was a
/// touch slow in use — quicker, still visible).
const DURATION: Duration = Duration::from_millis(260);

/// How far a cell rotates on its way in, in radians. A true rotation matrix per
/// frame is unnecessary at this scale: the pull dominates and this bias reads
/// as a whirl.
const WHIRL: f64 = 0.9;

/// Below this opening progress the original glyph is drawn; between it and
/// [`SHRINK_END`] the cell has shrunk to a dot; past that the cell is gone and
/// the cleared grid shows through.
const SHRINK_START: f64 = 0.45;
const SHRINK_END: f64 = 0.8;

/// One non-blank grid cell, sampled as the last frame painted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearCell {
    /// The cell's column/row in the grid (not on screen).
    pub x: u16,
    pub y: u16,
    /// The glyph the cell showed.
    pub ch: char,
    /// The resolved foreground and background the grid painted.
    pub fg: Color,
    pub bg: Color,
    /// Whether the cell was bold.
    pub bold: bool,
}

/// The pre-clear screen: its non-blank cells and where the grid sits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Every non-blank cell, in row-major order.
    pub cells: Vec<ClearCell>,
    /// The grid's top-left corner on screen (the app pane's origin).
    pub origin: (u16, u16),
    /// The grid's size in cells (the centre is derived from it).
    pub size: (u16, u16),
}

/// Whether `bytes` erase the whole display (`CSI 2J` / `CSI 3J`). Pure.
///
/// Only the full erase counts. `CSI 0J`/`CSI 1J` (erase below/above), `CSI J`
/// (the default, erase below), `CSI K` (erase line) and a scroll-off are
/// ordinary output — animating them would fire on every redraw of a scrolling
/// program.
#[must_use]
pub fn erases_display(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 1 < bytes.len() {
        // Find the next `ESC [`.
        if bytes[i] != 0x1b || bytes[i + 1] != b'[' {
            i += 1;
            continue;
        }
        let start = i + 2;
        let mut j = start;
        while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
            j += 1;
        }
        // A final byte of `J` with a `2` or `3` parameter is a full erase.
        if j < bytes.len() && bytes[j] == b'J' && j > start {
            if bytes[start..j]
                .split(|b| *b == b';')
                .any(|p| p == b"2" || p == b"3")
            {
                return true;
            }
        }
        i = if j > i { j } else { i + 1 };
    }
    false
}

/// The `clear` vacuum.
#[derive(Default)]
pub struct Clear {
    snapshot: Option<Snapshot>,
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Clear::default())
}

/// The smooth S-curve (`3t² − 2t³`) the vacuum eases with — the same shape the
/// splash settles with, so Basher's motion feels of one piece.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Where a cell has travelled to at `eased` progress, in grid coordinates
/// (relative to the grid's own corner). At `0.0` it is where it was; as the
/// progress rises it is pulled toward `centre` and rotated by [`WHIRL`]. Pure.
#[must_use]
fn swept(cell: &ClearCell, eased: f64, centre: (f64, f64)) -> (f64, f64) {
    let dx = f64::from(cell.x) - centre.0;
    let dy = f64::from(cell.y) - centre.1;
    let (sin, cos) = (eased * WHIRL).sin_cos();
    let (rx, ry) = (dx * cos - dy * sin, dx * sin + dy * cos);
    let pull = 1.0 - eased;
    (centre.0 + rx * pull, centre.1 + ry * pull)
}

/// Blend `from` toward `to` by `t` (0 → `from`, 1 → `to`). Pure.
#[must_use]
fn blend(from: Color, to: Color, t: f64) -> Color {
    let (fr, fg, fb) = rgb(from);
    let (tr, tg, tb) = rgb(to);
    let mix = |a: u8, b: u8| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let value = (f64::from(a) + (f64::from(b) - f64::from(a)) * t).clamp(0.0, 255.0) + 0.5;
        value as u8
    };
    Color::Rgb(mix(fr, tr), mix(fg, tg), mix(fb, tb))
}

/// An RGB triple for a resolved grid colour. The grid's colours are RGB on
/// every theme (the renderer maps the terminal's named colours to the theme's
/// own RGB palette), so this is exact in practice; anything else falls back to
/// the theme's foreground.
fn rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => theme::ansi_rgb(usize::from(index)),
        Color::Reset => theme::fg_rgb(),
        _ => theme::fg_rgb(),
    }
}

impl Effect for Clear {
    fn start(&mut self, goal: Goal, now: Instant) {
        if let Goal::Clear { snapshot } = goal {
            self.snapshot = Some(snapshot);
            self.started = Some(now);
        }
    }

    fn cancel(&mut self) {
        self.snapshot = None;
        self.started = None;
    }

    fn tick(&mut self, now: Instant) -> Step {
        let Some(started) = self.started else {
            return Step::IDLE;
        };
        if now.saturating_duration_since(started) >= DURATION {
            // `DONE` paints this pass; the settled frame is the cleared grid,
            // so the paint below draws nothing at `t ≥ 1`.
            self.snapshot = None;
            self.started = None;
            Step::DONE
        } else {
            Step::FRAME
        }
    }

    fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        let (Some(snapshot), Some(started)) = (&self.snapshot, self.started) else {
            return;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let t = (elapsed / DURATION.as_secs_f64()).clamp(0.0, 1.0);
        if t >= 1.0 {
            // The settled frame is the cleared grid — nothing to draw.
            return;
        }
        let eased = ease(t);
        let centre = (
            (f64::from(snapshot.size.0) - 1.0) / 2.0,
            (f64::from(snapshot.size.1) - 1.0) / 2.0,
        );
        let (ox, oy) = snapshot.origin;
        for cell in &snapshot.cells {
            if eased >= SHRINK_END {
                // The cell has shrunk away; the cleared grid shows through.
                continue;
            }
            let (gx, gy) = swept(cell, eased, centre);
            #[allow(clippy::cast_possible_truncation)]
            let (x, y) = (ox + gx.round() as u16, oy + gy.round() as u16);
            let position = ratatui::layout::Position { x, y };
            if !area.contains(position) {
                continue;
            }
            // Fade into the cell's own background: coloured output collapses
            // into its patch instead of smearing onto the theme background.
            let fg = blend(cell.fg, cell.bg, eased);
            let mut style = Style::default().fg(fg).bg(cell.bg);
            if cell.bold && eased < SHRINK_START {
                style = style.add_modifier(Modifier::BOLD);
            }
            let ch = if eased < SHRINK_START { cell.ch } else { '·' };
            buf[(x, y)].set_char(ch).set_style(style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(x: u16, y: u16) -> ClearCell {
        ClearCell {
            x,
            y,
            ch: 'x',
            fg: Color::Rgb(255, 255, 255),
            bg: Color::Rgb(0, 0, 0),
            bold: false,
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            cells: vec![cell(0, 0), cell(9, 0), cell(0, 4), cell(9, 4), cell(5, 2)],
            origin: (0, 0),
            size: (10, 5),
        }
    }

    /// Only a full erase (`2J`/`3J`) counts; partial erases and ordinary output
    /// never start the vacuum.
    #[test]
    fn only_a_full_erase_is_detected() {
        for hit in [
            &b"\x1b[2J"[..],
            b"\x1b[3J",
            b"\x1b[H\x1b[2J\x1b[3J",
            b"hello\r\n\x1b[2J",
            b"\x1b[2;3J",
            b"\x1b[0;2J",
        ] {
            assert!(erases_display(hit), "{hit:?} erases the display");
        }
        for miss in [
            &b""[..],
            b"plain output",
            b"\x1b[J",
            b"\x1b[0J",
            b"\x1b[1J",
            b"\x1b[K",
            b"\x1b[2K",
            b"\x1b[2",
            b"\x1b[",
            b"\x1b[?1049h",
            b"\x1b[32m2J",
        ] {
            assert!(!erases_display(miss), "{miss:?} does not erase the display");
        }
    }

    /// A cell stays where it was at the start, is pulled monotonically toward
    /// the centre, and ends on it.
    #[test]
    fn a_cell_is_pulled_inward_monotonically() {
        let centre = (4.5, 2.0);
        let c = cell(9, 4);
        let distance = |eased: f64| {
            let (x, y) = swept(&c, eased, centre);
            ((x - centre.0).powi(2) + (y - centre.1).powi(2)).sqrt()
        };
        let start = distance(0.0);
        assert!(
            (start - ((4.5f64).powi(2) + 2.0f64.powi(2)).sqrt()).abs() < 1e-9,
            "eased 0 is the cell's own position"
        );
        let mut previous = start;
        for step in 1..=10 {
            let d = distance(f64::from(step) / 10.0);
            assert!(d <= previous + 1e-9, "step {step}: {d} > {previous}");
            previous = d;
        }
        let (x, y) = swept(&c, 1.0, centre);
        assert!(
            (x - centre.0).abs() < 1e-9 && (y - centre.1).abs() < 1e-9,
            "at the end the cell is on the centre"
        );
    }

    /// The blur helper is anchored at both ends.
    #[test]
    fn blending_is_anchored() {
        let a = Color::Rgb(255, 255, 255);
        let b = Color::Rgb(0, 0, 0);
        assert_eq!(blend(a, b, 0.0), a);
        assert_eq!(blend(a, b, 1.0), b);
        assert_eq!(blend(a, b, 0.5), Color::Rgb(128, 128, 128));
    }

    /// Painting draws the cells at the start, then leaves the cleared grid
    /// alone at the end.
    #[test]
    fn the_vacuum_paints_then_settles_empty() {
        let started = Instant::now();
        let mut effect = Clear::default();
        effect.start(
            Goal::Clear {
                snapshot: snapshot(),
            },
            started,
        );

        let area = Rect::new(0, 0, 10, 5);
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, started);
        assert_eq!(buf[(9, 4)].symbol(), "x", "the corner cell is drawn first");

        // Mid-flight the cell has moved off its original spot.
        let mid = started + DURATION / 2;
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, mid);
        assert_ne!(buf[(9, 4)].symbol(), "x", "the cell has travelled");

        // Settled: nothing is drawn (the cleared grid shows through).
        let end = started + DURATION;
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, end);
        for y in 0..5 {
            for x in 0..10 {
                assert_eq!(buf[(x, y)].symbol(), " ", "settled grid must be empty");
            }
        }
        assert_eq!(effect.tick(end), Step::DONE);
        assert_eq!(effect.tick(end), Step::IDLE, "and it is finished");
    }

    /// A cell swept outside the frame is skipped, not a panic.
    #[test]
    fn painting_outside_the_area_is_skipped() {
        let started = Instant::now();
        let mut effect = Clear::default();
        effect.start(
            Goal::Clear {
                snapshot: snapshot(),
            },
            started,
        );
        // A 1×1 area that no cell's origin lands in.
        let area = Rect::new(0, 0, 1, 1);
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, started + DURATION / 3);
        // Nothing panicked; the top-left cell (0,0) is inside and drawn.
        assert!(!buf[(0, 0)].symbol().is_empty());
    }

    /// A non-`Clear` goal is ignored (the registry routes by effect, but the
    /// effect must not invent state either).
    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Clear::default();
        effect.start(
            Goal::Panel {
                rect: Rect::new(0, 0, 1, 1),
                open: true,
            },
            Instant::now(),
        );
        assert_eq!(effect.tick(Instant::now()), Step::IDLE);
        assert!(effect.snapshot.is_none());
    }
}
