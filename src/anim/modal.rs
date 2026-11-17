//! Basher's own surfaces fade, or slide in (card 102, DC-089).
//!
//! Two families of surface ask for the effect:
//!
//! - **The in-grid pickers** (the command palette, the fuzzy history,
//!   `:undo`, `:resume`) are composed into the app's frame, so the app
//!   snapshots their cells at the open/close transition and hands them in
//!   the [`Goal::Modal`] payload.
//! - **The alternate-screen surfaces** (the settings panel, the wizard) own
//!   their own frame loop, so each runs a *local* [`super::Animations`]
//!   registry and snapshots the surface's own first composed frame.
//!
//! The visual is a short **fade + a 1–2 row slide-up** (~120 ms): the
//! surface's captured cells rise into place while their foreground blends
//! from the frame's background toward their own colour (the close runs the
//! reverse: the cells slide up and out while they fade away). The settle
//! lands exactly on the composed frame — the settled `paint` writes nothing,
//! so there is never a trail and never a frame that is not the composed
//! one. A keypress mid-animation cancels the effect (the registry's
//! `cancel_all`), so input snaps to the settled frame and reaches the
//! surface unchanged.
//!
//! **A gate is never animated (DC-073):** the approval gate, the
//! quote-choice and the live transcript are decision surfaces — the app
//! simply never starts the effect for them.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;

use crate::theme;

use super::{Effect, Goal, Step};

/// How long the entrance (and the reverse exit) runs (task 112, BR-011:
/// nudged up from the card's ~120 ms — visible without feeling sluggish).
const DURATION: Duration = Duration::from_millis(180);

/// How many rows the surface slides: enough to read as depth, not enough
/// to move the text (the card's "1–2 rows").
const SLIDE_ROWS: u16 = 2;

/// The modal entrance/exit. Inert until started with a [`Goal::Modal`].
#[derive(Default)]
pub struct Modal {
    /// The surface's own cells, captured by the surface at the transition
    /// (origin at (0, 0), so screen position = `rect` origin + cell).
    cells: Option<Buffer>,
    /// Where the surface sits on screen.
    rect: Option<Rect>,
    /// `true` for the entrance (fade + slide up into place), `false` for the
    /// reverse exit (slide up out, fading away).
    open: bool,
    /// When the effect began.
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Modal::default())
}

/// The smooth S-curve (`3t² − 2t³`) the fade and the slide ease with — the
/// same shape the panel and the transcript use, so Basher's motion feels of
/// one piece.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The surface's visibility at progress `t`: `0 → 1` for an entrance,
/// `1 → 0` for an exit. Both reach their end exactly at `t = 1` (and stay
/// there). Pure.
#[must_use]
pub(crate) fn fade(t: f64, open: bool) -> f64 {
    let eased = ease(t);
    if open {
        eased
    } else {
        1.0 - eased
    }
}

/// The slide offset in rows at progress `t`: `rows → 0` for an entrance
/// (the surface rises into place), `0 → rows` for an exit (it slides up out).
/// Pure.
#[must_use]
pub(crate) fn slide_offset(t: f64, rows: u16, open: bool) -> u16 {
    let eased = ease(t);
    // `rows` is `SLIDE_ROWS` (2) — the eased product can never truncate.
    #[allow(clippy::cast_possible_truncation)]
    let shifted = (f64::from(rows) * eased) as u16;
    if open {
        rows - shifted
    } else {
        shifted
    }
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

/// An RGB triple for a resolved colour. The pickers and the settings panel
/// paint RGB on every theme (the renderer maps the named colours to the
/// theme's own RGB palette), so this is exact in practice; anything else
/// falls back to the theme's foreground.
fn rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => theme::ansi_rgb(usize::from(index)),
        Color::Reset => theme::fg_rgb(),
        _ => theme::fg_rgb(),
    }
}

impl Effect for Modal {
    fn start(&mut self, goal: Goal, now: Instant) {
        match goal {
            Goal::Modal { rect, open, cells } => {
                self.cells = Some(cells);
                self.rect = Some(rect);
                self.open = open;
                self.started = Some(now);
            }
            // A foreign goal is not ours (a registry effect may be started
            // with any goal — the settle test does exactly that): the effect
            // stays inert.
            _ => {}
        }
    }

    fn cancel(&mut self) {
        self.cells = None;
        self.rect = None;
        self.started = None;
    }

    fn tick(&mut self, now: Instant) -> Step {
        let Some(started) = self.started else {
            return Step::IDLE;
        };
        if now.saturating_duration_since(started) >= DURATION {
            self.cancel();
            Step::DONE
        } else {
            Step::FRAME
        }
    }

    fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        let (Some(rect), Some(cells), Some(started)) =
            (self.rect, self.cells.as_ref(), self.started)
        else {
            return;
        };
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let t = (elapsed / DURATION.as_secs_f64()).clamp(0.0, 1.0);
        if t >= 1.0 {
            // Settled: the composed frame is already exactly right, so the
            // settled paint writes nothing (no trail, no overdraw).
            return;
        }
        let alpha = fade(t, self.open);
        let offset = slide_offset(t, SLIDE_ROWS, self.open);
        for y in 0..rect.height {
            // The bottom `offset` rows have not arrived yet (open) or have
            // already left (exit): the surface's bottom edge sweeps as it
            // fades, and the rows it does not cover stay with the frame.
            let src = y.saturating_add(offset);
            for x in 0..rect.width {
                let position = Position {
                    x: rect.x + x,
                    y: rect.y + y,
                };
                if !area.contains(position) {
                    continue; // never paint outside the frame
                }
                if src >= rect.height {
                    // Not yet covered by the surface this frame: blank the
                    // symbol and keep the cell's own style, so the surface's
                    // bottom edge reads as its own surface rather than the
                    // frame's content showing through it.
                    buf[position].set_symbol(" ");
                    continue;
                }
                let cell = &cells[(x, y)];
                if alpha >= 1.0 {
                    buf[position] = cell.clone();
                } else if alpha <= 0.0 {
                    buf[position].set_symbol(" ");
                } else {
                    // Mid-fade: the foreground blends toward the frame's own
                    // background at this cell, so the surface emerges from
                    // (or dissolves into) the screen behind it.
                    let frame_bg = buf[position].bg;
                    let mut dst = cell.clone();
                    dst.fg = blend(cell.fg, frame_bg, 1.0 - alpha);
                    buf[position] = dst;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Cell;
    use ratatui::style::Style;

    /// A styled cell (the builder methods borrow, so the fields are set
    /// directly).
    fn cell(symbol: &'static str, fg: Color, bg: Color) -> Cell {
        let mut c = Cell::new(symbol);
        c.fg = fg;
        c.bg = bg;
        c
    }

    /// A `rect`-sided snapshot filled with `'x'` cells, and the goal that
    /// carries it. The snapshot follows the effect's convention: origin at
    /// (0, 0), so screen position = `rect` origin + cell.
    fn cells_and_goal(rect: Rect, open: bool) -> (Buffer, Goal) {
        let mut cells = Buffer::empty(Rect::new(0, 0, rect.width, rect.height));
        for y in 0..rect.height {
            for x in 0..rect.width {
                cells[(x, y)] = cell("x", Color::White, Color::Black);
            }
        }
        let goal = Goal::Modal {
            rect,
            open,
            cells: cells.clone(),
        };
        (cells, goal)
    }

    #[test]
    fn fade_is_anchored_and_monotone() {
        assert_eq!(fade(0.0, true), 0.0);
        assert_eq!(fade(1.0, true), 1.0);
        assert_eq!(fade(0.0, false), 1.0);
        assert_eq!(fade(1.0, false), 0.0);
        let mut prev = 0.0f64;
        for i in 0..=20 {
            let value = fade(i as f64 / 20.0, true);
            assert!(value >= prev, "fade in must be monotone");
            prev = value;
        }
        let mut prev = 1.0f64;
        for i in 0..=20 {
            let value = fade(i as f64 / 20.0, false);
            assert!(value <= prev, "fade out must be monotone");
            prev = value;
        }
    }

    #[test]
    fn slide_offset_is_anchored_and_monotone() {
        assert_eq!(slide_offset(0.0, SLIDE_ROWS, true), SLIDE_ROWS);
        assert_eq!(slide_offset(1.0, SLIDE_ROWS, true), 0);
        assert_eq!(slide_offset(0.0, SLIDE_ROWS, false), 0);
        assert_eq!(slide_offset(1.0, SLIDE_ROWS, false), SLIDE_ROWS);
        let mut prev = SLIDE_ROWS;
        for i in 0..=20 {
            let value = slide_offset(i as f64 / 20.0, SLIDE_ROWS, true);
            assert!(value <= prev, "the entrance must slide toward 0");
            prev = value;
        }
        let mut prev = 0u16;
        for i in 0..=20 {
            let value = slide_offset(i as f64 / 20.0, SLIDE_ROWS, false);
            assert!(value >= prev, "the exit must slide toward its rows");
            prev = value;
        }
    }

    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Modal::default();
        effect.start(
            Goal::Panel {
                rect: Rect::new(0, 0, 4, 2),
                open: true,
            },
            Instant::now(),
        );
        assert_eq!(effect.tick(Instant::now()), Step::IDLE);
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        buf.set_string(0, 0, "keep", Style::default());
        effect.paint(&mut buf, Rect::new(0, 0, 4, 2), Instant::now());
        // `set_string` stores one character per cell.
        assert_eq!(buf[(0, 0)].symbol(), "k");
        assert_eq!(buf[(3, 0)].symbol(), "p");
    }

    #[test]
    fn tick_settles_within_the_duration() {
        let mut effect = Modal::default();
        let (_, goal) = cells_and_goal(Rect::new(0, 0, 4, 2), true);
        let start = Instant::now();
        effect.start(goal, start);
        assert_eq!(effect.tick(start), Step::FRAME);
        assert_eq!(effect.tick(start + DURATION), Step::DONE);
        assert_eq!(
            effect.tick(start + DURATION + Duration::from_millis(50)),
            Step::IDLE
        );
    }

    #[test]
    fn paint_stays_inside_its_recorded_rect() {
        let frame = Rect::new(0, 0, 12, 8);
        let rect = Rect::new(2, 2, 6, 4);
        let (cells, goal) = cells_and_goal(rect, true);
        let mut effect = Modal::default();
        effect.start(goal, Instant::now());
        let now = Instant::now();
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)] = cell("f", Color::Green, Color::Black);
            }
        }
        effect.paint(&mut buf, frame, now + Duration::from_millis(60));
        // Every cell outside the rect is untouched.
        for y in 0..frame.height {
            for x in 0..frame.width {
                if !rect.contains(Position { x, y }) {
                    assert_eq!(buf[(x, y)].symbol(), "f");
                    assert_eq!(buf[(x, y)].fg, Color::Green);
                }
            }
        }
        // …and the rect itself was painted (the snapshot's `'x'` cells,
        // shifted down by the mid-fade offset).
        let mut saw_surface_cell = false;
        for y in 0..rect.height {
            for x in 0..rect.width {
                if buf[(rect.x + x, rect.y + y)].symbol() == "x" {
                    saw_surface_cell = true;
                }
            }
        }
        assert!(saw_surface_cell, "the rect itself must be painted");
        assert_eq!(cells[(0, 0)].symbol(), "x");
    }

    #[test]
    fn a_rect_reaching_past_the_frame_clips_harmlessly() {
        let frame = Rect::new(0, 0, 10, 6);
        // The rect starts past the frame's right edge and runs past its
        // bottom: every cell is clipped, and the paint must not panic.
        let (_, goal) = cells_and_goal(Rect::new(9, 5, 8, 8), true);
        let mut effect = Modal::default();
        effect.start(goal, Instant::now());
        let mut buf = Buffer::empty(frame);
        effect.paint(&mut buf, frame, Instant::now() + Duration::from_millis(40));
    }

    #[test]
    fn a_settled_effect_paints_nothing() {
        let frame = Rect::new(0, 0, 8, 4);
        let (cells, goal) = cells_and_goal(frame, true);
        let mut effect = Modal::default();
        let start = Instant::now();
        effect.start(goal, start);
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)] = cell("c", Color::Blue, Color::Black);
            }
        }
        // At the settle the composed frame is exactly right: no writes.
        effect.paint(&mut buf, frame, start + DURATION);
        assert_eq!(buf[(0, 0)].symbol(), "c");
        assert_eq!(buf[(0, 0)].fg, Color::Blue);
        assert_eq!(cells[(0, 0)].symbol(), "x");
    }

    #[test]
    fn a_cancelled_effect_paints_nothing() {
        let frame = Rect::new(0, 0, 8, 4);
        let (_, goal) = cells_and_goal(frame, false);
        let mut effect = Modal::default();
        effect.start(goal, Instant::now());
        effect.cancel();
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)] = cell("c", Color::Blue, Color::Black);
            }
        }
        effect.paint(&mut buf, frame, Instant::now() + Duration::from_millis(30));
        assert_eq!(buf[(0, 0)].symbol(), "c");
        assert_eq!(buf[(0, 0)].fg, Color::Blue);
    }

    #[test]
    fn the_exit_fades_away_to_the_frame() {
        // Mid-exit: the snapshot's cells are blended toward the frame's
        // background, so the surface dissolves into the screen behind it.
        let frame = Rect::new(0, 0, 6, 4);
        let (cells, goal) = cells_and_goal(frame, false);
        let mut effect = Modal::default();
        effect.start(goal, Instant::now());
        let now = Instant::now();
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)] = cell("c", Color::Green, Color::Black);
            }
        }
        effect.paint(&mut buf, frame, now + Duration::from_millis(60));
        // A mid-fade foreground: neither the surface's white nor the frame's
        // green, but a blend of the two.
        let fg = buf[(0, 0)].fg;
        assert_ne!(fg, Color::White);
        assert_ne!(fg, Color::Green);
        assert!(matches!(fg, Color::Rgb(r, g, b) if r > 0 && g > 0 && b > 0));
        assert_eq!(cells[(0, 0)].symbol(), "x");
    }
}
