//! A prompt accent (card 103, DC-090).
//!
//! The last of the six effects on DC-084's registry: a one-beat tint that
//! says *the hand-off happened*. Two surfaces ask for it, and both are
//! moments Basher owns:
//!
//! - **A submitted shell line** — the prompt row (the row the shell's
//!   cursor sits on at the hand-off) gets a brief decaying tint of the
//!   theme accent.
//! - **A turn start** — the status strip's `assistant: working…` segment
//!   gets the same beat.
//!
//! The visual is colour/intensity only: the target rect's *background*
//! blends toward the accent and back — no text is added, moved or delayed,
//! and the settle lands exactly on the composed frame (the settled `paint`
//! writes nothing). It can never hold up the echo, the turn or the shell:
//! the effect is started *after* the hand-off has already been routed, and
//! a keypress mid-animation cancels it (the registry's `cancel_all`).
//!
//! **A notice is not a submission (DC-080):** the AI-mode toggle, the
//! settings refusals and the ask gate are never handed off to the shell or
//! to a turn, so the app never starts the effect for them — a gate stays
//! instant and legible.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;

use crate::theme;

use super::{Effect, Goal, Step};

/// How long the beat runs (task 112, BR-011: the card's ~120 ms was below
/// the threshold of noticing — a beat you can actually see, still a beat).
const DURATION: Duration = Duration::from_millis(260);

/// The prompt accent. Inert until started with a [`Goal::Prompt`].
#[derive(Default)]
pub struct Prompt {
    /// The row to tint: the prompt row at a shell hand-off, or the strip's
    /// turn segment at a turn start.
    row: Option<Rect>,
    /// When the beat began.
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Prompt::default())
}

/// The accent's strength at progress `t`: `1 → 0` with a soft landing
/// (quadratic ease-out), so the tint is brightest the instant the line is
/// submitted and fades — it never pulses. Clamped, so a late `paint` can
/// only ever mean "settled". Pure.
#[must_use]
pub(crate) fn intensity(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - t * t
}

/// The theme's accent colour: the palette's blue (the first stop of the
/// wordmark gradient) — the same hue the topbar's active segments use, so
/// the accent reads as Basher's own.
#[must_use]
fn accent() -> Color {
    theme::ansi(4)
}

/// Blend `base` toward `to` by `t` (0 → `base`, 1 → `to`). Pure.
#[must_use]
pub(crate) fn accent_blend(base: Color, to: Color, t: f64) -> Color {
    let (br, bg, bb) = rgb(base);
    let (tr, tg, tb) = rgb(to);
    let mix = |a: u8, b: u8| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let value = (f64::from(a) + (f64::from(b) - f64::from(a)) * t).clamp(0.0, 255.0) + 0.5;
        value as u8
    };
    Color::Rgb(mix(br, tr), mix(bg, tg), mix(bb, tb))
}

/// An RGB triple for a resolved colour. Basher paints RGB on every theme
/// (the renderer maps the named colours to the theme's own RGB palette), so
/// this is exact in practice; anything else falls back to the theme's
/// foreground.
fn rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => theme::ansi_rgb(usize::from(index)),
        Color::Reset => theme::fg_rgb(),
        _ => theme::fg_rgb(),
    }
}

impl Effect for Prompt {
    fn start(&mut self, goal: Goal, now: Instant) {
        match goal {
            Goal::Prompt { row } => {
                self.row = Some(row);
                self.started = Some(now);
            }
            // A foreign goal is not ours (a registry effect may be started
            // with any goal — the settle test does exactly that): the effect
            // stays inert.
            _ => {}
        }
    }

    fn cancel(&mut self) {
        self.row = None;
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
        let (Some(row), Some(started)) = (self.row, self.started) else {
            return;
        };
        if row.width == 0 || row.height == 0 {
            return;
        }
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let t = (elapsed / DURATION.as_secs_f64()).clamp(0.0, 1.0);
        if t >= 1.0 {
            // Settled: the composed frame is already exactly right, so the
            // settled paint writes nothing (no trail, no overdraw).
            return;
        }
        let strength = intensity(t);
        for y in 0..row.height {
            for x in 0..row.width {
                let position = Position {
                    x: row.x + x,
                    y: row.y + y,
                };
                if !area.contains(position) {
                    continue; // never paint outside the frame
                }
                // Colour only: the row's *background* tints toward the
                // accent and back — the symbol and the foreground are never
                // touched, so nothing moves and no contrast is lost.
                buf[position].bg = accent_blend(buf[position].bg, accent(), strength);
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

    /// The goal that carries a `row` rect.
    fn goal(row: Rect) -> Goal {
        Goal::Prompt { row }
    }

    #[test]
    fn intensity_is_anchored_and_monotone() {
        assert_eq!(intensity(0.0), 1.0);
        assert_eq!(intensity(1.0), 0.0);
        // The landing is soft: it decays faster at first, slower at the end.
        assert!(intensity(0.25) > intensity(0.75));
        // Clamped: a late (or early) sample can only ever mean "settled"
        // (or "just started").
        assert_eq!(intensity(-1.0), 1.0);
        assert_eq!(intensity(2.0), 0.0);
        let mut prev = 1.0f64;
        for i in 0..=20 {
            let value = intensity(i as f64 / 20.0);
            assert!(value <= prev, "the decay must be monotone");
            prev = value;
        }
    }

    #[test]
    fn accent_blend_is_anchored() {
        let base = Color::Rgb(10, 20, 30);
        let to = Color::Rgb(200, 100, 50);
        assert_eq!(accent_blend(base, to, 0.0), base);
        assert_eq!(accent_blend(base, to, 1.0), to);
        // Mid-blend: strictly between the two, in every channel.
        let Color::Rgb(r, g, b) = accent_blend(base, to, 0.5) else {
            panic!("a blend of RGB colours must be RGB");
        };
        assert!(r > 10 && r < 200);
        assert!(g > 20 && g < 100);
        assert!(b > 30 && b < 50);
    }

    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Prompt::default();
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
        let mut effect = Prompt::default();
        let start = Instant::now();
        effect.start(goal(Rect::new(0, 0, 4, 1)), start);
        assert_eq!(effect.tick(start), Step::FRAME);
        assert_eq!(effect.tick(start + DURATION), Step::DONE);
        assert_eq!(
            effect.tick(start + DURATION + Duration::from_millis(50)),
            Step::IDLE
        );
    }

    #[test]
    fn a_row_before_start_paints_nothing() {
        // `IDLE` before a start means the registry never hands it a frame —
        // and a direct paint must not write anything either.
        let mut effect = Prompt::default();
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        buf.set_string(0, 0, "keep", Style::default());
        effect.paint(&mut buf, Rect::new(0, 0, 4, 2), Instant::now());
        assert_eq!(buf[(0, 0)].symbol(), "k");
    }

    #[test]
    fn paint_stays_inside_its_recorded_row() {
        let frame = Rect::new(0, 0, 12, 8);
        let row = Rect::new(2, 3, 6, 1);
        let mut effect = Prompt::default();
        effect.start(goal(row), Instant::now());
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)] = cell("f", Color::Green, Color::Black);
            }
        }
        effect.paint(&mut buf, frame, Instant::now() + Duration::from_millis(60));
        // Every cell outside the row is untouched — symbol, foreground *and*
        // background.
        for y in 0..frame.height {
            for x in 0..frame.width {
                if !row.contains(Position { x, y }) {
                    assert_eq!(buf[(x, y)].symbol(), "f");
                    assert_eq!(buf[(x, y)].fg, Color::Green);
                    assert_eq!(buf[(x, y)].bg, Color::Black);
                }
            }
        }
        // …and the row itself was tinted: the background moved off black
        // toward the accent, while the symbol and the foreground stayed put.
        for x in 0..row.width {
            let cell = &buf[(row.x + x, row.y)];
            assert_eq!(cell.symbol(), "f");
            assert_eq!(cell.fg, Color::Green);
            assert_ne!(cell.bg, Color::Black);
            assert!(matches!(cell.bg, Color::Rgb(_, _, _)));
        }
    }

    #[test]
    fn a_row_reaching_past_the_frame_clips_harmlessly() {
        let frame = Rect::new(0, 0, 10, 6);
        // The row starts past the frame's right edge and runs past its
        // bottom: every cell is clipped, and the paint must not panic.
        let mut effect = Prompt::default();
        effect.start(goal(Rect::new(9, 5, 8, 2)), Instant::now());
        let mut buf = Buffer::empty(frame);
        effect.paint(&mut buf, frame, Instant::now() + Duration::from_millis(40));
    }

    #[test]
    fn a_settled_effect_paints_nothing() {
        let frame = Rect::new(0, 0, 8, 4);
        let mut effect = Prompt::default();
        let start = Instant::now();
        effect.start(goal(frame), start);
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
        assert_eq!(buf[(0, 0)].bg, Color::Black);
    }

    #[test]
    fn a_cancelled_effect_paints_nothing() {
        let frame = Rect::new(0, 0, 8, 4);
        let mut effect = Prompt::default();
        effect.start(goal(frame), Instant::now());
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
        assert_eq!(buf[(0, 0)].bg, Color::Black);
    }
}
