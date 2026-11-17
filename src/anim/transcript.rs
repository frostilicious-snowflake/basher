//! The conversation's hand-off between the grid and the panel (task 099,
//! DC-087).
//!
//! The honest problem: the inline transcript is a *composed overlay*, not grid
//! content — and the instant the panel opens it is no longer composed at all.
//! So the frame cannot be the effect's source: the surface captures the
//! overlay's **own lines** at the moment of the switch and hands them in the
//! [`Goal::Transcript`] payload. Over ~150 ms the effect cross-fades those
//! captured lines — fading out of the grid while the panel opens (the panel's
//! transcript wipes in on its own, card 098), fading back in when it closes.
//!
//! Painting the captured lines (rather than blending the frame's cells) is
//! also what keeps this **paint-only**: the grid beneath is never damaged —
//! a fade-out writes the lines back onto cells the grid already owns, and the
//! settled frame is exactly the composed frame in both directions.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

use unicode_width::UnicodeWidthChar;

use crate::theme;

use super::{Effect, Goal, Step};

/// How long the cross-fade runs (task 112, BR-011: paired with the panel's
/// longer wipe, so the hand-off reads as one movement).
const DURATION: Duration = Duration::from_millis(260);

/// The transcript hand-off. Inert until started with a [`Goal::Transcript`].
#[derive(Default)]
pub struct Transcript {
    /// The captured overlay, rendered into a local buffer at `start`
    /// (origin at (0, 0), so screen position = `rect` origin + cell).
    scratch: Option<Buffer>,
    /// Where the overlay sat on screen when it was captured.
    rect: Option<Rect>,
    /// Clip: the app pane *after* the switch (never paint the panel's columns).
    clip: Option<Rect>,
    /// `true` for the fade out (the panel is opening), `false` for the fade
    /// in (it is closing).
    into_panel: bool,
    /// When the fade began.
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Transcript::default())
}

/// The smooth S-curve (`3t² − 2t³`) the fade eases with — the same shape the
/// splash settles with, so Basher's motion feels of one piece.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The overlay's visibility at `elapsed` seconds: `0 → 1` for a fade in
/// (`into_panel == false`), `1 → 0` for a fade out. Both reach their end
/// exactly at `duration` (and stay there). Pure.
#[must_use]
fn alpha_at(elapsed: f64, duration: f64, into_panel: bool) -> f64 {
    let t = (elapsed / duration).clamp(0.0, 1.0);
    let eased = ease(t);
    if into_panel {
        1.0 - eased
    } else {
        eased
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

/// An RGB triple for a resolved colour. The overlay's colours are RGB on
/// every theme (the renderer maps the terminal's named colours to the theme's
/// own RGB palette), so this is exact in practice; anything else falls back
/// to the theme's foreground.
fn rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => theme::ansi_rgb(usize::from(index)),
        Color::Reset => theme::fg_rgb(),
        _ => theme::fg_rgb(),
    }
}

/// Trim a line to `width` cells. The `Paragraph` clips on render, but the
/// scratch buffer is built to the rect's exact size — nothing may reach past
/// its edge, so the trim is explicit and never panics on a wide character.
#[must_use]
fn trim_line(line: &Line<'static>, width: u16) -> Line<'static> {
    let mut kept = Vec::new();
    let mut used = 0u16;
    for span in &line.spans {
        if used >= width {
            break;
        }
        let mut text = String::new();
        for ch in span.content.chars() {
            #[allow(clippy::cast_possible_truncation)]
            let w = ch.width().unwrap_or(0) as u16;
            if used.saturating_add(w) > width {
                break;
            }
            text.push(ch);
            used = used.saturating_add(w);
        }
        if !text.is_empty() {
            kept.push(Span::styled(text, span.style));
        }
    }
    Line::from(kept)
}

impl Effect for Transcript {
    fn start(&mut self, goal: Goal, now: Instant) {
        if let Goal::Transcript {
            lines,
            rect,
            clip,
            into_panel,
        } = goal
        {
            // Render the captured lines into a local scratch buffer, once,
            // at the origin — the paint maps cell (col, row) to
            // (rect.x + col, rect.y + row).
            let mut scratch = Buffer::empty(Rect::new(0, 0, rect.width, rect.height));
            let lines: Vec<Line<'static>> = lines
                .iter()
                .map(|line| trim_line(line, rect.width))
                .collect();
            let text: Text<'static> = Text::from(lines);
            Paragraph::new(text).render(Rect::new(0, 0, rect.width, rect.height), &mut scratch);
            self.scratch = Some(scratch);
            self.rect = Some(rect);
            self.clip = Some(clip);
            self.into_panel = into_panel;
            self.started = Some(now);
        }
    }

    fn cancel(&mut self) {
        self.scratch = None;
        self.rect = None;
        self.clip = None;
        self.started = None;
    }

    fn tick(&mut self, now: Instant) -> Step {
        let Some(started) = self.started else {
            return Step::IDLE;
        };
        if now.saturating_duration_since(started) >= DURATION {
            // `DONE` paints this pass; the settled frame is the composed
            // frame (the overlay fully gone, or fully back), so the paint
            // below draws nothing at `alpha`'s end.
            self.scratch = None;
            self.rect = None;
            self.clip = None;
            self.started = None;
            Step::DONE
        } else {
            Step::FRAME
        }
    }

    fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        let (Some(scratch), Some(rect), Some(clip), Some(started)) =
            (&self.scratch, &self.rect, &self.clip, self.started)
        else {
            return;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let alpha = alpha_at(elapsed, DURATION.as_secs_f64(), self.into_panel);
        for row in 0..rect.height {
            let y = rect.y.saturating_add(row);
            for col in 0..rect.width {
                let x = rect.x.saturating_add(col);
                let position = Position { x, y };
                // Never index a buffer out of bounds, never paint the
                // panel's columns.
                if !area.contains(position) || !clip.contains(position) {
                    continue;
                }
                let cell = &scratch[(col, row)];
                // Only the captured overlay's own (non-blank) cells are
                // drawn; everything else is the frame as composed.
                let Some(ch) = cell.symbol().chars().next() else {
                    continue;
                };
                if ch == ' ' {
                    continue;
                }
                let frame_bg = buf[(x, y)].style().bg.unwrap_or(theme::bg());
                if alpha >= 1.0 {
                    // Fully visible: the cell's own style.
                    let mut style = Style::default();
                    style.fg = cell.style().fg;
                    style.bg = Some(frame_bg);
                    style.add_modifier = cell.style().add_modifier;
                    style.sub_modifier = cell.style().sub_modifier;
                    buf[(x, y)].set_char(ch).set_style(style);
                    continue;
                }
                if alpha <= 0.0 {
                    if self.into_panel {
                        // Fading out: the grid beneath is already the truth —
                        // the frame is exactly as composed, nothing to write.
                        continue;
                    }
                    // Fading in: the composed frame already carries the
                    // overlay — erase it so the fade can rise from nothing.
                    buf[(x, y)]
                        .set_char(' ')
                        .set_style(Style::default().bg(frame_bg));
                    continue;
                }
                // In between: the foreground blends toward the frame cell's
                // background as the overlay's share (`alpha`) shrinks or grows.
                let fg = blend(
                    cell.style().fg.unwrap_or(theme::fg()),
                    frame_bg,
                    1.0 - alpha,
                );
                let mut style = Style::default();
                style.fg = Some(fg);
                style.bg = Some(frame_bg);
                style.add_modifier = cell.style().add_modifier;
                style.sub_modifier = cell.style().sub_modifier;
                buf[(x, y)].set_char(ch).set_style(style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(into_panel: bool) -> Goal {
        Goal::Transcript {
            lines: vec![Line::from("hello panel"), Line::from("second line")],
            rect: Rect::new(0, 0, 10, 2),
            clip: Rect::new(0, 0, 10, 2),
            into_panel,
        }
    }

    /// A fade in runs `0 → 1` and a fade out runs `1 → 0`, both reaching
    /// their end exactly at the duration (and holding it past it).
    #[test]
    fn alpha_reaches_its_end_at_the_duration() {
        let duration = DURATION.as_secs_f64();
        assert_eq!(
            alpha_at(0.0, duration, false),
            0.0,
            "a fade in starts hidden"
        );
        assert_eq!(
            alpha_at(0.0, duration, true),
            1.0,
            "a fade out starts visible"
        );
        assert_eq!(
            alpha_at(duration, duration, false),
            1.0,
            "a fade in ends visible"
        );
        assert_eq!(
            alpha_at(duration, duration, true),
            0.0,
            "a fade out ends hidden"
        );
        assert_eq!(
            alpha_at(2.0 * duration, duration, false),
            1.0,
            "clamped past the end"
        );
        assert_eq!(
            alpha_at(2.0 * duration, duration, true),
            0.0,
            "clamped past the end"
        );

        let mut previous = 0.0;
        for step in 1..=10 {
            let a = alpha_at(f64::from(step) / 10.0 * duration, duration, false);
            assert!(a >= previous, "fade in step {step}: {a} < {previous}");
            previous = a;
        }
        let mut previous = 1.0;
        for step in 1..=10 {
            let a = alpha_at(f64::from(step) / 10.0 * duration, duration, true);
            assert!(a <= previous, "fade out step {step}: {a} > {previous}");
            previous = a;
        }
    }

    /// A fade out at `alpha == 0` leaves the frame exactly as composed
    /// (nothing is written anywhere — the grid beneath is the truth).
    #[test]
    fn a_fade_out_at_alpha_zero_leaves_the_frame_composed() {
        let started = Instant::now();
        let mut effect = Transcript::default();
        effect.start(goal(true), started);

        let area = Rect::new(0, 0, 10, 4);
        let mut buf = Buffer::empty(area);
        for y in 0..4 {
            for x in 0..10 {
                buf[(x, y)].set_char('g');
            }
        }
        effect.paint(&mut buf, area, started + DURATION);
        for y in 0..4 {
            for x in 0..10 {
                assert_eq!(
                    buf[(x, y)].symbol(),
                    "g",
                    "the frame is untouched at alpha 0"
                );
            }
        }
    }

    /// Painting only touches the clip: a cell inside the rect but outside the
    /// clip keeps its symbol, and a cell inside the clip changes mid-fade.
    #[test]
    fn painting_only_touches_the_clip() {
        let started = Instant::now();
        let mut effect = Transcript::default();
        effect.start(
            Goal::Transcript {
                lines: vec![Line::from("hello panel")],
                rect: Rect::new(0, 0, 10, 1),
                clip: Rect::new(0, 0, 5, 1),
                into_panel: true,
            },
            started,
        );

        let area = Rect::new(0, 0, 10, 1);
        let mut buf = Buffer::empty(area);
        for x in 0..10 {
            buf[(x, 0)].set_char('g');
        }
        effect.paint(&mut buf, area, started + DURATION / 2);
        assert_eq!(
            buf[(4, 0)].symbol(),
            "o",
            "a cell inside the clip is painted"
        );
        assert_eq!(
            buf[(5, 0)].symbol(),
            "g",
            "a cell outside the clip keeps its symbol"
        );
        assert_eq!(
            buf[(9, 0)].symbol(),
            "g",
            "far outside the clip keeps its symbol"
        );
    }

    /// A rect that reaches past the area and the clip is clipped cell by
    /// cell — skipped, never a panic.
    #[test]
    fn painting_clips_past_the_area_and_the_clip() {
        let started = Instant::now();
        let mut effect = Transcript::default();
        effect.start(
            Goal::Transcript {
                lines: vec![Line::from("hello panel")],
                rect: Rect::new(2, 1, 10, 4),
                clip: Rect::new(0, 0, 3, 1),
                into_panel: true,
            },
            started,
        );
        let area = Rect::new(0, 0, 4, 2);
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, started + DURATION / 3);
    }

    /// The settled frame is the composed frame: the effect runs to `DONE`,
    /// then `IDLE`, and its settled paint writes nothing in either
    /// direction.
    #[test]
    fn the_settled_frame_is_the_composed_frame() {
        for into_panel in [true, false] {
            let started = Instant::now();
            let mut effect = Transcript::default();
            effect.start(goal(into_panel), started);
            assert_eq!(effect.tick(started), Step::FRAME, "running mid-fade");

            let end = started + DURATION;
            assert_eq!(effect.tick(end), Step::DONE);
            assert_eq!(effect.tick(end), Step::IDLE, "and it is finished");

            let area = Rect::new(0, 0, 10, 4);
            let mut buf = Buffer::empty(area);
            for y in 0..4 {
                for x in 0..10 {
                    buf[(x, y)].set_char('p');
                }
            }
            effect.paint(&mut buf, area, end);
            for y in 0..4 {
                for x in 0..10 {
                    assert_eq!(buf[(x, y)].symbol(), "p", "settled frame untouched");
                }
            }
        }
    }

    /// A non-`Transcript` goal is ignored (the registry routes by effect, but
    /// the effect must not invent state either).
    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Transcript::default();
        effect.start(
            Goal::Panel {
                rect: Rect::new(0, 0, 1, 1),
                open: true,
            },
            Instant::now(),
        );
        assert_eq!(effect.tick(Instant::now()), Step::IDLE);
        assert!(effect.scratch.is_none());
        assert!(effect.rect.is_none());
    }

    /// A line that reaches past the rect's width is trimmed to it (and a
    /// zero-width rect trims everything away) — the scratch buffer is never
    /// asked to hold more than its size.
    #[test]
    fn a_long_line_is_trimmed_to_the_width() {
        let line = Line::from("hello panel");
        assert_eq!(trim_line(&line, 5).spans[0].content, "hello");
        assert!(trim_line(&line, 0).spans.is_empty());
        assert_eq!(trim_line(&line, 100).spans[0].content, "hello panel");
    }
}
