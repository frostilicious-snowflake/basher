//! The side panel's open/close slide (card 098).
//!
//! Registered under `ui.animation.panel`; the framework (task 097, DC-084)
//! owns the switch and the clock, this module owns the paint. **The visual
//! lands in card 098**: opening reveals the panel surface with a horizontal
//! wipe (the grid/PTY resize stays instant), closing reverses it.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The panel slide effect. Inert until card 098 fills in its paint.
pub struct Panel;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Panel)
}

impl Effect for Panel {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
