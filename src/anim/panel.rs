//! The side panel's open/close wipe (task 098, DC-086).
//!
//! When the panel opens (`Ctrl+Alt+B` or the topbar's `Panel` item) its
//! surface is revealed with a short horizontal wipe: the not-yet-revealed
//! columns are masked with the terminal background — the same surface the gap
//! column uses — and a bright leading edge marks the reveal boundary. Closing
//! plays the wipe in reverse (the mask grows back from the right to the left).
//!
//! The grid and the PTY resize stays **instant**: it happens in
//! `App::apply_layout` before the effect is started, so the app pane is at its
//! final width from the first frame. This is a paint-only post-pass over the
//! composed frame, so nothing the app expects is ever delayed.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;

use crate::theme;

use super::{Effect, Goal, Step};

/// How long the wipe runs (task 112, BR-011: the card's ~140 ms was never
/// seen — a wipe needs long enough to read the edge travel across the panel).
const DURATION: Duration = Duration::from_millis(300);

/// The panel wipe. Inert until started with a [`Goal::Panel`].
#[derive(Default)]
pub struct Panel {
    /// The panel's area on the composed frame (recorded at `start`).
    rect: Option<Rect>,
    /// `true` for the opening wipe (reveal left-to-right), `false` for the
    /// closing one (hide right-to-left).
    open: bool,
    /// When the wipe began.
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Panel::default())
}

/// The smooth S-curve (`3t² − 2t³`) the wipe eases with — the same shape the
/// splash settles with, so Basher's motion feels of one piece.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The not-yet-revealed columns of the wipe at `eased` progress: the first
/// hidden column (offset from the panel's left edge) and the hidden count.
///
/// Opening reveals from the panel's left edge rightward (the hidden block
/// shrinks in from the right); closing reverses it (the hidden block grows
/// from the right back to the left). Pure.
#[must_use]
fn mask_region(width: u16, open: bool, eased: f64) -> (u16, u16) {
    let revealed = (eased * f64::from(width)).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let revealed = revealed.clamp(0.0, f64::from(width)) as u16;
    if open {
        (revealed, width.saturating_sub(revealed))
    } else {
        (width.saturating_sub(revealed), revealed)
    }
}

impl Effect for Panel {
    fn start(&mut self, goal: Goal, now: Instant) {
        if let Goal::Panel { rect, open } = goal {
            self.rect = Some(rect);
            self.open = open;
            self.started = Some(now);
        }
    }

    fn cancel(&mut self) {
        self.rect = None;
        self.started = None;
    }

    fn tick(&mut self, now: Instant) -> Step {
        let Some(started) = self.started else {
            return Step::IDLE;
        };
        if now.saturating_duration_since(started) >= DURATION {
            // `DONE` paints this pass; the settled frame is the composed
            // frame, so the paint below draws nothing at `t ≥ 1`.
            self.rect = None;
            self.started = None;
            Step::DONE
        } else {
            Step::FRAME
        }
    }

    fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        let (Some(rect), Some(started)) = (&self.rect, self.started) else {
            return;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f64();
        let t = (elapsed / DURATION.as_secs_f64()).clamp(0.0, 1.0);
        if t >= 1.0 {
            // The settled frame is the composed frame — nothing to draw.
            return;
        }
        let (hidden_start, hidden) = mask_region(rect.width, self.open, ease(t));
        if hidden == 0 {
            return;
        }
        // The not-yet-revealed columns are the terminal background: the
        // surface the gap column already is, so the panel reads as not
        // (yet) there.
        let masked = Style::default().bg(theme::bg());
        for row in 0..rect.height {
            let y = rect.y.saturating_add(row);
            for col in 0..rect.width {
                let x = rect.x.saturating_add(col);
                if !area.contains(Position { x, y }) {
                    continue;
                }
                if col >= hidden_start && col < hidden_start.saturating_add(hidden) {
                    buf[(x, y)].set_char(' ').set_style(masked);
                }
            }
        }
        // The bright leading edge on the reveal boundary — the hidden
        // block's first column — while some of the panel is still visible.
        if hidden < rect.width {
            let x = rect.x.saturating_add(hidden_start);
            let edge = Style::default().fg(theme::ansi(6)).bg(theme::bg());
            for row in 0..rect.height {
                let y = rect.y.saturating_add(row);
                if !area.contains(Position { x, y }) {
                    continue;
                }
                buf[(x, y)].set_char(' ').set_style(edge);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(open: bool) -> Goal {
        Goal::Panel {
            rect: Rect::new(0, 0, 10, 4),
            open,
        }
    }

    /// The reveal grows monotonically from 0 to the full width when opening
    /// (and the hide grows from 0 to the full width when closing).
    #[test]
    fn the_reveal_grows_monotonically() {
        let width = 10u16;
        let mut revealed = 0u16;
        for step in 0..=10 {
            let eased = f64::from(step) / 10.0;
            let (start, hidden) = mask_region(width, true, eased);
            let r = width - hidden;
            assert!(r >= revealed, "step {step}: {r} < {revealed}");
            assert_eq!(start, r, "the hidden block starts where the reveal ends");
            revealed = r;
        }
        assert_eq!(revealed, width, "the opening wipe ends fully revealed");

        let mut hidden = 0u16;
        for step in 0..=10 {
            let eased = f64::from(step) / 10.0;
            let (start, h) = mask_region(width, false, eased);
            assert!(h >= hidden, "step {step}: {h} < {hidden}");
            assert_eq!(
                start.saturating_add(h),
                width,
                "the hidden block ends at the panel's right edge"
            );
            hidden = h;
        }
        assert_eq!(hidden, width, "the closing wipe ends fully hidden");
    }

    /// At the start the opening wipe masks the whole panel; at the settled
    /// tick the effect has finished and its paint leaves the frame exactly
    /// as the frame composed it (it writes nothing).
    #[test]
    fn the_settled_frame_is_the_composed_frame() {
        let started = Instant::now();
        let mut effect = Panel::default();
        effect.start(goal(true), started);
        assert_eq!(effect.tick(started), Step::FRAME, "running mid-wipe");

        // At `t = 0` the whole panel is masked with the background.
        let area = Rect::new(0, 0, 10, 4);
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, started);
        for cell in buf.content.iter() {
            assert_eq!(cell.symbol(), " ", "the whole panel is masked at t = 0");
            assert_eq!(cell.style().bg, Some(theme::bg()));
        }

        let end = started + DURATION;
        assert_eq!(effect.tick(end), Step::DONE);
        assert_eq!(effect.tick(end), Step::IDLE, "and it is finished");

        // The settled paint writes nothing: a frame that already drew the
        // panel comes back untouched.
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

    /// A rect that reaches beyond the frame is clipped cell by cell —
    /// skipped, never a panic.
    #[test]
    fn painting_clips_to_the_area() {
        let started = Instant::now();
        let mut effect = Panel::default();
        effect.start(
            Goal::Panel {
                rect: Rect::new(2, 1, 10, 4),
                open: true,
            },
            started,
        );
        let area = Rect::new(0, 0, 4, 2);
        let mut buf = Buffer::empty(area);
        effect.paint(&mut buf, area, started + DURATION / 3);
    }

    /// A non-`Panel` goal is ignored (the registry routes by effect, but the
    /// effect must not invent state either).
    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Panel::default();
        effect.start(
            Goal::Clear {
                snapshot: crate::anim::clear::Snapshot {
                    cells: vec![],
                    origin: (0, 0),
                    size: (0, 0),
                },
            },
            Instant::now(),
        );
        assert_eq!(effect.tick(Instant::now()), Step::IDLE);
        assert!(effect.rect.is_none());
    }
}
