//! The conversation's hand-off between the grid and the panel (card 099).
//!
//! Registered under `ui.animation.transcript`; **the visual lands in card
//! 099**: on open the inline transcript wipes/fades out as the panel's
//! transcript wipes in, and the reverse on close. Paint-only — the transcript
//! model is never touched.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The transcript hand-off effect. Inert until card 099 fills in its paint.
pub struct Transcript;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Transcript)
}

impl Effect for Transcript {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
