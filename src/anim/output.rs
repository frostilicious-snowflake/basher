//! The output cascade (card 101).
//!
//! Registered under `ui.animation.output`; **the visual lands in card 101**:
//! a burst of new lines at the prompt is revealed top-to-bottom over ~150 ms
//! instead of appearing at once. The gates (never over a full-screen app, a
//! turn overlay or a mid-line shell) are the feature — the framework runs the
//! effect only when the surface says so.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The output cascade effect. Inert until card 101 fills in its paint.
pub struct Output;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Output)
}

impl Effect for Output {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
