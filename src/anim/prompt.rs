//! The prompt accent (card 103).
//!
//! Registered under `ui.animation.prompt`; **the visual lands in card 103**:
//! a one-beat tint on the prompt row when a submitted line is handed off, and
//! a short accent on the status strip when a turn starts. Colour only — no
//! text is added, moved or delayed.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The prompt accent effect. Inert until card 103 fills in its paint.
pub struct Prompt;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Prompt)
}

impl Effect for Prompt {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
