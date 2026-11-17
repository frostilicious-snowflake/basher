//! The output cascade (task 101, DC-088).
//!
//! When a burst of new lines lands at the prompt, the rows do not all appear
//! at once: they are revealed top-to-bottom over ~320 ms. The grid underneath
//! is *already* correct — this is a paint-only mask, so the burst can never be
//! held back longer than the duration, a keypress or a resize snaps it to the
//! settled frame, and the shell's prompt row is never masked (the mask is
//! anchored at the cursor and ends one row above it, task 112/BR-011).
//!
//! The gates live on the surface (DC-084): the effect runs only when the
//! shell owns the screen, no turn owns the pane, and the drain is a genuine
//! multi-line burst. A chunk that does not end on line breaks — a progress
//! bar, a `read -p`, a fresh prompt — has no burst of *completed* lines, so a
//! mid-line shell is never cascaded.

use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::theme;

use super::{Effect, Goal, Step};

/// The minimum number of newline-terminated lines in a single drain for the
/// cascade to fire (the card's "≥ 3 new rows in one drain"): one line (an
/// echo, a prompt) is instant, so typing never feels delayed.
pub const BURST: u16 = 3;

/// How long the cascade runs (task 112, BR-011: the card's ~140 ms read as
/// instant — long enough to see each line land, short enough not to hold the
/// screen).
const DURATION: Duration = Duration::from_millis(320);

/// The number of newline-terminated lines in `bytes` (pure).
///
/// A line with no trailing newline (a progress bar, `read -p`, a fresh
/// prompt) does not count — which is also why a mid-line shell is never
/// cascaded: such a drain has no burst of completed lines.
#[must_use]
pub fn burst_lines(bytes: &[u8]) -> u16 {
    let count = bytes.iter().filter(|&&byte| byte == b'\n').count();
    #[allow(clippy::cast_possible_truncation)]
    let lines = count.min(u16::MAX as usize) as u16;
    lines
}

/// How many rows are still hidden at `eased` progress (pure).
///
/// Monotone in `eased`: `rows` before the effect starts (nothing revealed),
/// `0` once it has run its course (the grid itself is the settled frame).
#[must_use]
pub fn hidden_rows(rows: u16, eased: f32) -> u16 {
    let t = eased.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation)]
    let hidden = (f32::from(rows) * (1.0 - t)) as u16;
    hidden
}

/// The output cascade.
#[derive(Default)]
pub struct Output {
    /// The app pane at `start` (the burst sits above its cursor row).
    area: Option<Rect>,
    /// The burst's number of fresh rows.
    rows: u16,
    /// The cursor's row inside [`Self::area`] (the shell's prompt row): the
    /// mask stops one row above it, so the prompt is never blanked.
    anchor_row: u16,
    /// When the cascade started.
    started: Option<Instant>,
}

/// The registration-table constructor (one line per effect).
#[must_use]
pub fn new() -> Box<dyn Effect> {
    Box::new(Output::default())
}

/// The smooth S-curve (`3t² − 2t³`) the cascade eases with — the same shape
/// the vacuum settles with, so Basher's motion feels of one piece.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Effect for Output {
    fn start(&mut self, goal: Goal, now: Instant) {
        if let Goal::Output {
            area,
            rows,
            anchor_row,
        } = goal
        {
            self.area = Some(area);
            self.rows = rows;
            self.anchor_row = anchor_row;
            self.started = Some(now);
        }
    }

    fn cancel(&mut self) {
        self.area = None;
        self.started = None;
    }

    fn tick(&mut self, now: Instant) -> Step {
        let Some(started) = self.started else {
            return Step::IDLE;
        };
        if now.saturating_duration_since(started) >= DURATION {
            // `DONE` paints this pass; the settled frame is the grid itself,
            // so the paint below draws nothing at `t ≥ 1`.
            self.area = None;
            self.started = None;
            Step::DONE
        } else {
            Step::FRAME
        }
    }

    fn paint(&self, buf: &mut Buffer, frame: Rect, now: Instant) {
        let (Some(area), Some(started)) = (&self.area, self.started) else {
            return;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        let t = (elapsed / DURATION.as_secs_f32()).clamp(0.0, 1.0);
        if t >= 1.0 {
            // Settled: the grid is the frame — nothing to draw.
            return;
        }
        let hidden = hidden_rows(self.rows, ease(t));
        if hidden == 0 {
            return;
        }
        // The burst sits just above the shell's cursor row (the prompt), so
        // the mask ends one row above the anchor and grows *up* from there —
        // anchoring at the pane's bottom masked the blank rows underneath the
        // prompt and left the fresh lines untouched (BR-011). The anchor row
        // itself is never masked: the prompt appears instantly.
        let anchor_y = area.y.saturating_add(self.anchor_row);
        let available = anchor_y.saturating_sub(area.y);
        let hidden = hidden.min(available);
        for row in 0..hidden {
            let y = anchor_y.saturating_sub(1).saturating_sub(row);
            if y < area.y {
                break;
            }
            for x in area.x..area.x.saturating_add(area.width) {
                let position = ratatui::layout::Position { x, y };
                if !frame.contains(position) || !area.contains(position) {
                    continue;
                }
                buf[(x, y)]
                    .set_char(' ')
                    .set_style(Style::default().bg(theme::bg()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The burst count is the number of *completed* lines: a line without a
    /// trailing newline never counts, so a mid-line chunk is no burst.
    #[test]
    fn burst_lines_counts_only_newline_terminated_lines() {
        assert_eq!(burst_lines(b""), 0, "an empty drain is no burst");
        assert_eq!(
            burst_lines(b"no newline"),
            0,
            "a mid-line chunk is no burst"
        );
        assert_eq!(burst_lines(b"a\n"), 1, "a single line is instant");
        assert_eq!(burst_lines(b"a\nb\n"), 2, "two lines are still instant");
        assert_eq!(
            burst_lines(b"a\nb\nc\n"),
            3,
            "three lines reach the threshold"
        );
        assert_eq!(burst_lines(b"a\nb\nc\nd\n"), 4);
        assert_eq!(
            burst_lines(b"a\nb"),
            1,
            "the unfinished second line does not count"
        );
        assert_eq!(burst_lines(b"a\r\nb\r\nc\r\n"), 3, "CRLF is one line each");
        assert_eq!(
            burst_lines(b"\x1b[31mred\x1b[0m\n"),
            1,
            "escape sequences carry no line breaks"
        );
    }

    /// The reveal schedule is anchored at both ends and monotone.
    #[test]
    fn the_reveal_schedule_is_anchored_and_monotone() {
        assert_eq!(
            hidden_rows(20, 0.0),
            20,
            "before the effect: all rows hidden"
        );
        assert_eq!(hidden_rows(20, 1.0), 0, "at the end: nothing hidden");
        for rows in 1..=64u16 {
            assert_eq!(hidden_rows(rows, 1.0), 0, "rows {rows} reach zero");
        }
        let mut previous = hidden_rows(20, 0.0);
        for step in 0..=20 {
            let hidden = hidden_rows(20, f32::from(step as u16) / 20.0);
            assert!(hidden <= previous, "step {step}: {hidden} > {previous}");
            previous = hidden;
        }
        assert_eq!(hidden_rows(0, 0.0), 0, "an empty burst hides nothing");
    }

    /// The cascade runs to its settled frame within its duration, then goes
    /// quiet.
    #[test]
    fn the_cascade_settles_within_its_duration() {
        let started = Instant::now();
        let mut effect = Output::default();
        effect.start(
            Goal::Output {
                area: Rect::new(0, 0, 10, 5),
                rows: 5,
                anchor_row: 4,
            },
            started,
        );
        assert_eq!(effect.tick(started), Step::FRAME);
        assert_eq!(
            effect.tick(started + DURATION - Duration::from_millis(1)),
            Step::FRAME
        );
        assert_eq!(effect.tick(started + DURATION), Step::DONE);
        assert_eq!(
            effect.tick(started + DURATION),
            Step::IDLE,
            "and it is finished"
        );
    }

    /// The mask stays inside the recorded pane, leaves cells outside it
    /// untouched, and never masks the anchor row (the shell's prompt).
    #[test]
    fn paint_masks_only_the_rows_above_the_anchor() {
        let started = Instant::now();
        let mut effect = Output::default();
        let area = Rect::new(2, 1, 8, 5);
        effect.start(
            Goal::Output {
                area,
                rows: 5,
                anchor_row: 4,
            },
            started,
        );
        let anchor_y = area.y + 4;

        let frame = Rect::new(0, 0, 12, 8);
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)].set_char('x');
            }
        }

        // At the start the four rows above the anchor are masked.
        effect.paint(&mut buf, frame, started);
        for x in 2..10 {
            assert_eq!(
                buf[(x, anchor_y - 1)].symbol(),
                " ",
                "the row above the prompt is masked"
            );
            assert_eq!(
                buf[(x, area.y)].symbol(),
                " ",
                "the top-most masked row is masked"
            );
            assert_eq!(
                buf[(0, anchor_y)].symbol(),
                "x",
                "outside the pane's columns is untouched"
            );
        }
        assert_eq!(
            buf[(5, anchor_y)].symbol(),
            "x",
            "the prompt row is never masked"
        );
        assert_eq!(
            buf[(5, anchor_y - 1)].bg,
            theme::bg(),
            "the mask is the frame's background"
        );

        // Mid-flight fewer rows are hidden — still ending above the anchor.
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)].set_char('x');
            }
        }
        effect.paint(&mut buf, frame, started + DURATION / 2);
        assert_eq!(
            buf[(5, anchor_y - 1)].symbol(),
            " ",
            "the row nearest the prompt is masked last"
        );
        assert_eq!(
            buf[(5, anchor_y - 2)].symbol(),
            " ",
            "the second row above the prompt is still masked"
        );
        assert_eq!(
            buf[(5, anchor_y - 3)].symbol(),
            "x",
            "more rows have been revealed"
        );
        assert_eq!(buf[(5, anchor_y)].symbol(), "x", "the prompt stays visible");

        // Settled: nothing is drawn (the grid shows through).
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)].set_char('x');
            }
        }
        effect.paint(&mut buf, frame, started + DURATION);
        for y in 0..frame.height {
            for x in 0..frame.width {
                assert_eq!(buf[(x, y)].symbol(), "x", "settled frame is the grid");
            }
        }
    }

    /// BR-011: the mask is anchored at the cursor, not the pane's bottom. A
    /// burst high on the screen used to mask the blank rows below the prompt
    /// and leave the fresh lines untouched — the effect was invisible.
    #[test]
    fn paint_masks_the_lines_above_the_cursor_not_the_pane_bottom() {
        let started = Instant::now();
        let mut effect = Output::default();
        let area = Rect::new(0, 0, 10, 10);
        effect.start(
            Goal::Output {
                area,
                rows: 4,
                anchor_row: 3,
            },
            started,
        );
        let frame = Rect::new(0, 0, 10, 10);
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)].set_char('x');
            }
        }
        effect.paint(&mut buf, frame, started);
        for y in 0..3 {
            assert_eq!(buf[(0, y)].symbol(), " ", "the fresh lines are masked");
        }
        assert_eq!(buf[(0, 3)].symbol(), "x", "the prompt row is untouched");
        for y in 4..10 {
            assert_eq!(
                buf[(0, y)].symbol(),
                "x",
                "the blank rows below the prompt are untouched (row {y})"
            );
        }
    }

    /// A recorded pane reaching past the frame clips cell by cell — no panic,
    /// no out-of-range write.
    #[test]
    fn a_pane_reaching_past_the_frame_clips_harmlessly() {
        let started = Instant::now();
        let mut effect = Output::default();
        effect.start(
            Goal::Output {
                area: Rect::new(8, 3, 10, 6),
                rows: 6,
                anchor_row: 1,
            },
            started,
        );
        let frame = Rect::new(0, 0, 10, 5);
        let mut buf = Buffer::empty(frame);
        for y in 0..frame.height {
            for x in 0..frame.width {
                buf[(x, y)].set_char('x');
            }
        }
        effect.paint(&mut buf, frame, started);
        assert_eq!(
            buf[(8, 3)].symbol(),
            " ",
            "the row above the anchor is masked"
        );
        assert_eq!(buf[(9, 3)].symbol(), " ", "and its neighbour");
        assert_eq!(buf[(8, 4)].symbol(), "x", "the anchor row is untouched");
        assert_eq!(
            buf[(0, 0)].symbol(),
            "x",
            "columns outside the pane are untouched"
        );
    }

    /// A non-`Output` goal is ignored (the registry routes by effect, but the
    /// effect must not invent state either).
    #[test]
    fn a_foreign_goal_starts_nothing() {
        let mut effect = Output::default();
        effect.start(
            Goal::Panel {
                rect: Rect::new(0, 0, 1, 1),
                open: true,
            },
            Instant::now(),
        );
        assert_eq!(effect.tick(Instant::now()), Step::IDLE);
        assert!(effect.area.is_none());
    }
}
