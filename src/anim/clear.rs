//! The `clear` vacuum (card 100).
//!
//! Registered under `ui.animation.clear`; **the visual lands in card 100**: the
//! visible cells are pulled toward the centre and fade, then the grid is empty.
//! The effect owns the pre-clear snapshot it takes at `start`.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The `clear` vacuum effect. Inert until card 100 fills in its paint.
pub struct Clear;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Clear)
}

impl Effect for Clear {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
