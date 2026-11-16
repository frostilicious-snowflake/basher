//! Basher's own surfaces fade or slide in (card 102).
//!
//! Registered under `ui.animation.modal`; **the visual lands in card 102**:
//! the settings panel, the palette, the history picker and the wizard steps
//! fade/slide in over ~120 ms instead of popping. An approval gate is never
//! animated (DC-073).

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::{Effect, Goal, Step};

/// The modal fade/slide effect. Inert until card 102 fills in its paint.
pub struct Modal;

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Modal)
}

impl Effect for Modal {
    fn start(&mut self, _goal: Goal, _now: Instant) {}
    fn tick(&mut self, _now: Instant) -> Step {
        Step::IDLE
    }
    fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {}
}
