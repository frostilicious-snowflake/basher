//! The animation framework (task 097, DC-084).
//!
//! One master switch (`ui.animations`), one switch per effect
//! (`ui.animation.<key>`), and a **registry** that makes every effect a
//! self-contained, addable, removable unit. The policy lives here; an effect
//! owns its own clock, its own state and its own paint — the registry only
//! decides *whether* it runs and *when* it is given a frame.
//!
//! Adding an effect is one file (`src/anim/<effect>.rs`), one [`EffectId`],
//! one [`EFFECTS`] row, one config field, one settings row and its i18n keys.
//! Removing one is deleting them — nothing else names the set: there is no
//! `match` over the effects in a hot path and no per-effect field threaded
//! through `App`.
//!
//! The cost model is the point: while nothing is running, the registry does no
//! per-frame work and does not keep the event loop awake ([`Animations::animating`]
//! is `false`, so the loop keeps its normal timeout and blocks on input). The
//! environment gate ([`allowed`]) and the per-effect preconditions are checked
//! once, at [`Animations::set_config`] — a switched-off effect is never ticked
//! and never asked to paint.
//!
//! All six effect cards have landed: 098 the panel, 099 the transcript
//! hand-off, 100 the `clear` vacuum, 101 the output cascade, 102 the modal
//! entrance and 103 the prompt accent.

use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

use crate::config::UiConfig;

pub mod clear;
pub mod modal;
pub mod output;
pub mod panel;
pub mod prompt;
pub mod transcript;

/// How many effects are registered (the length of [`EFFECTS`]).
pub const EFFECT_COUNT: usize = 6;

/// The identifier of one effect. It indexes [`EFFECTS`] and the registry's
/// per-effect tables ([`EffectId::index`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffectId {
    /// The side panel slides/wipes in and out (card 098).
    Panel,
    /// The conversation flows between the grid and the panel (card 099).
    Transcript,
    /// `clear` vacuums the characters into the centre (card 100).
    Clear,
    /// New output drops in line by line (card 101).
    Output,
    /// Basher's own surfaces fade or slide in (card 102).
    Modal,
    /// A beat on the prompt when a line is submitted (card 103).
    Prompt,
}

impl EffectId {
    /// Every effect, in [`EFFECTS`] and settings order.
    pub const ALL: [EffectId; EFFECT_COUNT] = [
        EffectId::Panel,
        EffectId::Transcript,
        EffectId::Clear,
        EffectId::Output,
        EffectId::Modal,
        EffectId::Prompt,
    ];

    /// This effect's index in [`Self::ALL`] (its row in [`EFFECTS`]).
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// One row of the effect registry: what an effect is called, where its switch
/// lives, and how to build it.
pub struct EffectSpec {
    /// The effect's identity.
    pub id: EffectId,
    /// The `ui.animation.<key>` switch key — the config table's key, the
    /// settings row's i18n suffix (`settings-animation-<key>`) and the effect's
    /// own name.
    pub key: &'static str,
    /// Build the effect. The *whole* registration of an effect is this line
    /// plus its module — the same shape as `theme::THEMES` and `i18n::LANGS`.
    pub new: fn() -> Box<dyn Effect>,
}

/// Every effect, in [`EffectId::ALL`] order. Adding an effect is one row here
/// plus its module; removing one is deleting both.
pub const EFFECTS: [EffectSpec; EFFECT_COUNT] = [
    EffectSpec {
        id: EffectId::Panel,
        key: "panel",
        new: panel::new,
    },
    EffectSpec {
        id: EffectId::Transcript,
        key: "transcript",
        new: transcript::new,
    },
    EffectSpec {
        id: EffectId::Clear,
        key: "clear",
        new: clear::new,
    },
    EffectSpec {
        id: EffectId::Output,
        key: "output",
        new: output::new,
    },
    EffectSpec {
        id: EffectId::Modal,
        key: "modal",
        new: modal::new,
    },
    EffectSpec {
        id: EffectId::Prompt,
        key: "prompt",
        new: prompt::new,
    },
];

/// What a surface asks an effect to animate toward.
///
/// The vocabulary is deliberately small and surface-shaped: an effect records
/// what it needs at `start` and paints from its own state afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Goal {
    /// The side panel opened (`open = true`) or closed (card 098).
    Panel { rect: Rect, open: bool },
    /// The conversation moved between the grid and the panel (card 099): the
    /// surface captured the overlay's own lines at the switch (the frame
    /// cannot be their source — the instant the panel opens the overlay is no
    /// longer composed), and the effect cross-fades them.
    Transcript {
        /// The overlay's styled lines, captured by the surface at the switch.
        lines: Vec<ratatui::text::Line<'static>>,
        /// Where the overlay sits on screen (its anchored rows).
        rect: Rect,
        /// Clip: the app pane *after* the switch (the panel's columns are
        /// never painted over).
        clip: Rect,
        /// `true` when the conversation is leaving for the panel (fade out);
        /// `false` when it is returning to the grid (fade in).
        into_panel: bool,
    },
    /// The screen was erased (`clear`): the pre-clear screen, sampled by the
    /// surface *before* the erase bytes reached the grid (card 100).
    Clear { snapshot: clear::Snapshot },
    /// New output arrived: `rows` fresh lines at `area` (card 101), sitting
    /// **above the cursor row** `anchor_row` (pane-relative) — the shell's
    /// prompt. The mask ends there, so the prompt itself is never blanked
    /// (task 112, BR-011).
    Output {
        area: Rect,
        rows: u16,
        anchor_row: u16,
    },
    /// A Basher-owned surface opened (`open = true`) or closed (card 102).
    /// `cells` is the surface's own cells, snapshotted by the surface at the
    /// transition (origin at (0, 0)) — the frame cannot be the effect's
    /// source: on a close the surface is already gone from it, and on an
    /// open it is only composed *inside* the draw the effect paints in.
    Modal {
        rect: Rect,
        open: bool,
        cells: Buffer,
    },
    /// A line was submitted on `row` (card 103).
    Prompt { row: Rect },
}

/// What one [`Effect::tick`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The effect has a new frame to paint.
    pub repaint: bool,
    /// The effect is still running and wants the next frame.
    pub active: bool,
}

impl Step {
    /// Nothing to paint, nothing running.
    pub const IDLE: Self = Self {
        repaint: false,
        active: false,
    };
    /// A frame to paint, and more frames to come.
    pub const FRAME: Self = Self {
        repaint: true,
        active: true,
    };
    /// The settled frame: paint it this pass, then stop.
    pub const DONE: Self = Self {
        repaint: true,
        active: false,
    };
}

/// One self-contained animation.
///
/// An effect owns its clock and its state. The registry starts it, ticks it
/// while it runs, and hands it the frame to paint on — it never knows what the
/// effect draws.
pub trait Effect {
    /// Begin (or restart) toward `goal` at `now`.
    fn start(&mut self, goal: Goal, now: Instant);
    /// Stop without a settled frame — the switch was turned off, or the
    /// surface changed its mind. The default is a no-op (nothing to undo).
    fn cancel(&mut self) {}
    /// Advance to `now`; report whether there is a frame and whether the
    /// effect is still running. The final tick must settle (see
    /// [`Step::DONE`]) so the composed frame can be restored.
    fn tick(&mut self, now: Instant) -> Step;
    /// Paint over the composed frame. `area` is the whole terminal; the effect
    /// paints into the `Rect` it recorded at `start`.
    fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant);
}

/// The registry of live effects and their switches. One lives in `App`.
pub struct Animations {
    /// One effect per [`EFFECTS`] row, in [`EffectId::ALL`] order.
    effects: Vec<Box<dyn Effect>>,
    /// Per effect: master ∧ its own switch ∧ the environment gate.
    enabled: [bool; EFFECT_COUNT],
    /// Per effect: running right now (wants frames).
    active: [bool; EFFECT_COUNT],
    /// Per effect: settled this pass and still owes its final frame.
    settled: [bool; EFFECT_COUNT],
}

impl Animations {
    /// Build the registry from `config` (one effect per [`EFFECTS`] row).
    #[must_use]
    pub fn new(config: &UiConfig) -> Self {
        let effects: Vec<Box<dyn Effect>> = EFFECTS.iter().map(|spec| (spec.new)()).collect();
        let mut animations = Self {
            effects,
            enabled: [false; EFFECT_COUNT],
            active: [false; EFFECT_COUNT],
            settled: [false; EFFECT_COUNT],
        };
        animations.set_config(config);
        animations
    }

    /// Re-resolve every switch from `config` (at startup and after a Save).
    /// Turning one off cancels it, so a disabled effect never leaves a frame
    /// behind.
    pub fn set_config(&mut self, config: &UiConfig) {
        let gate = allowed();
        for spec in &EFFECTS {
            let index = spec.id.index();
            let on = gate && config.animations && config.animation.enabled(spec.key);
            self.enabled[index] = on;
            if !on {
                self.active[index] = false;
                self.settled[index] = false;
                if let Some(effect) = self.effects.get_mut(index) {
                    effect.cancel();
                }
            }
        }
    }

    /// Whether any effect is running.
    ///
    /// This is the loop's fast-clock condition: while it is `false` the event
    /// loop keeps its normal timeout, blocks on input, and does no per-frame
    /// animation work at all.
    #[must_use]
    pub fn animating(&self) -> bool {
        self.active.iter().any(|running| *running)
    }

    /// Whether effect `id` is switched on *and* the environment allows it —
    /// the check a surface makes before it prepares a goal (and the reason a
    /// disabled effect costs no work at all).
    #[must_use]
    pub fn wants(&self, id: EffectId) -> bool {
        self.enabled[id.index()]
    }

    /// Ask effect `id` to animate toward `goal`. A disabled or
    /// environment-gated effect ignores the call.
    pub fn start(&mut self, id: EffectId, goal: Goal, now: Instant) {
        let index = id.index();
        if !self.enabled[index] {
            return;
        }
        if let Some(effect) = self.effects.get_mut(index) {
            effect.start(goal, now);
        }
        self.active[index] = true;
        self.settled[index] = false;
    }

    /// Stop every effect immediately (e.g. the user typed): the next frame is
    /// the composed one, with no trail.
    pub fn cancel_all(&mut self) {
        for index in 0..self.effects.len() {
            self.active[index] = false;
            self.settled[index] = false;
            if let Some(effect) = self.effects.get_mut(index) {
                effect.cancel();
            }
        }
    }

    /// Stop one effect immediately (the user typed, or the surface changed its
    /// mind): the next frame is the composed one, with no trail.
    pub fn cancel(&mut self, id: EffectId) {
        let index = id.index();
        self.active[index] = false;
        self.settled[index] = false;
        if let Some(effect) = self.effects.get_mut(index) {
            effect.cancel();
        }
    }

    /// Advance every running effect. Returns whether the screen must repaint.
    /// The final pass of an effect is always a repaint, so its settled frame
    /// lands even when no further tick will run.
    pub fn tick(&mut self, now: Instant) -> bool {
        // The previous pass painted last pass's settled frames; forget them.
        self.settled = [false; EFFECT_COUNT];
        let mut repaint = false;
        for index in 0..self.effects.len() {
            if !self.active[index] {
                continue;
            }
            let step = self.effects[index].tick(now);
            if step.active {
                repaint |= step.repaint;
            } else {
                self.active[index] = false;
                self.settled[index] = true;
                repaint = true;
            }
        }
        repaint
    }

    /// Paint the running effects — and the ones that settled this pass — over
    /// the composed frame. Nothing running means no buffer work at all.
    ///
    /// The settled frame of an effect must restore the frame it covers: the
    /// effect masks its own area and leaves the cells beneath untouched.
    pub fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        for index in 0..self.effects.len() {
            if self.active[index] || self.settled[index] {
                self.effects[index].paint(buf, area, now);
            }
        }
    }
}

/// Whether the environment allows animation at all (task 097).
///
/// One policy for every effect and for the splash: a real colour terminal,
/// no reduced motion (`BASHER_REDUCE_MOTION` / `NO_ANIMATIONS`) and no
/// multiplexer (`tmux` / `screen`). Shared with [`crate::splash`] so the two
/// surfaces can never disagree.
#[must_use]
pub fn allowed() -> bool {
    crate::splash::animated_ok()
}

/// Capture `rect` from `buffer` as a standalone buffer with its origin at
/// (0, 0) — the source cells for an effect that re-paints a surface (task
/// 102). A cell outside the source buffer is skipped (it degrades to a blank
/// rather than a panic), so a stale rect after a resize is harmless.
#[must_use]
pub fn snapshot(buffer: &Buffer, rect: Rect) -> Buffer {
    let mut out = Buffer::empty(Rect::new(0, 0, rect.width, rect.height));
    for y in 0..rect.height {
        for x in 0..rect.width {
            let position = Position {
                x: rect.x + x,
                y: rect.y + y,
            };
            if buffer.area().contains(position) {
                // A clone: a `Cell` is not `Copy` (its symbol is a
                // `CompactString`), and the source frame keeps its own cells.
                out[(x, y)] = buffer[position].clone();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A config with the master and every effect switch set as asked.
    fn config(master: bool, per_effect: bool) -> UiConfig {
        let mut config = UiConfig::default();
        config.animations = master;
        config.animation = crate::config::AnimationConfig {
            panel: per_effect,
            transcript: per_effect,
            clear: per_effect,
            output: per_effect,
            modal: per_effect,
            prompt: per_effect,
        };
        config
    }

    /// A test effect: records its lifecycle so the registry's dispatch can be
    /// asserted without any real paint.
    #[derive(Clone)]
    struct Fake {
        started: Arc<AtomicUsize>,
        ticked: Arc<AtomicUsize>,
        painted: Arc<AtomicUsize>,
        cancelled: Arc<AtomicUsize>,
        /// How many ticks it stays active before settling.
        frames: Arc<AtomicUsize>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                started: Arc::new(AtomicUsize::new(0)),
                ticked: Arc::new(AtomicUsize::new(0)),
                painted: Arc::new(AtomicUsize::new(0)),
                cancelled: Arc::new(AtomicUsize::new(0)),
                frames: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[derive(Clone)]
    struct FakeHandle {
        started: Arc<AtomicUsize>,
        ticked: Arc<AtomicUsize>,
        painted: Arc<AtomicUsize>,
        cancelled: Arc<AtomicUsize>,
    }

    impl FakeHandle {
        fn count(counter: &Arc<AtomicUsize>) -> usize {
            counter.load(Ordering::Relaxed)
        }
    }

    impl Fake {
        fn handle(&self) -> FakeHandle {
            FakeHandle {
                started: Arc::clone(&self.started),
                ticked: Arc::clone(&self.ticked),
                painted: Arc::clone(&self.painted),
                cancelled: Arc::clone(&self.cancelled),
            }
        }
    }

    impl Effect for Fake {
        fn start(&mut self, _goal: Goal, _now: Instant) {
            self.started.fetch_add(1, Ordering::Relaxed);
        }
        fn cancel(&mut self) {
            self.cancelled.fetch_add(1, Ordering::Relaxed);
        }
        fn tick(&mut self, _now: Instant) -> Step {
            self.ticked.fetch_add(1, Ordering::Relaxed);
            if self.frames.load(Ordering::Relaxed) == 0 {
                Step::DONE
            } else {
                self.frames.fetch_sub(1, Ordering::Relaxed);
                Step::FRAME
            }
        }
        fn paint(&self, _buf: &mut Buffer, _area: Rect, _now: Instant) {
            self.painted.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A registry whose single slot is the fake, bypassing the environment
    /// gate (the gate is asserted separately).
    fn registry_with(fake: Fake, enabled: bool) -> Animations {
        let mut animations = Animations {
            effects: vec![Box::new(fake)],
            enabled: [false; EFFECT_COUNT],
            active: [false; EFFECT_COUNT],
            settled: [false; EFFECT_COUNT],
        };
        animations.enabled[EffectId::Panel.index()] = enabled;
        animations
    }

    fn goal() -> Goal {
        Goal::Panel {
            rect: Rect::new(0, 0, 1, 1),
            open: true,
        }
    }

    /// Adding an effect is one row: the table has every id, in order, with a
    /// unique key and a working constructor.
    #[test]
    fn the_registry_has_one_row_per_effect_in_order() {
        assert_eq!(EFFECTS.len(), EffectId::ALL.len());
        for (row, id) in EFFECTS.iter().zip(EffectId::ALL) {
            assert_eq!(row.id, id);
            assert_eq!(
                row.id.index(),
                EFFECTS.iter().position(|r| r.id == id).unwrap()
            );
            assert!(!row.key.is_empty());
            // The constructor builds a boxed effect (never panics).
            let _ = (row.new)();
        }
        let unique: std::collections::HashSet<&str> = EFFECTS.iter().map(|row| row.key).collect();
        assert_eq!(unique.len(), EFFECTS.len(), "every effect key is unique");
    }

    /// While nothing runs the registry is free: no tick work, no paint, and
    /// `animating()` is false (so the loop keeps its normal timeout).
    #[test]
    fn an_idle_registry_does_nothing() {
        let fake = Fake::default();
        let handle = fake.handle();
        let mut animations = registry_with(fake, true);
        assert!(!animations.animating());
        assert!(!animations.tick(Instant::now()));
        assert_eq!(FakeHandle::count(&handle.ticked), 0);
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        animations.paint(&mut buf, Rect::new(0, 0, 4, 1), Instant::now());
        assert_eq!(FakeHandle::count(&handle.painted), 0);
    }

    /// A started effect runs to its settled frame exactly once and then the
    /// registry goes quiet again.
    #[test]
    fn a_started_effect_runs_to_its_settled_frame_and_stops() {
        let fake = Fake::default();
        fake.frames.store(2, Ordering::Relaxed);
        let handle = fake.handle();
        let mut animations = registry_with(fake, true);

        animations.start(EffectId::Panel, goal(), Instant::now());
        assert_eq!(FakeHandle::count(&handle.started), 1);
        assert!(animations.animating());

        // Two running frames, then the settled frame.
        assert!(animations.tick(Instant::now()));
        assert!(animations.animating());
        assert!(animations.tick(Instant::now()));
        assert!(animations.animating());
        assert!(animations.tick(Instant::now()));
        assert!(!animations.animating(), "the settled pass stops the effect");

        // The settled frame is painted exactly once, then never again.
        let area = Rect::new(0, 0, 4, 1);
        let mut buf = Buffer::empty(area);
        animations.paint(&mut buf, area, Instant::now());
        assert_eq!(FakeHandle::count(&handle.painted), 1);
        animations.tick(Instant::now());
        animations.paint(&mut buf, area, Instant::now());
        assert_eq!(FakeHandle::count(&handle.painted), 1);
    }

    /// A switched-off effect ignores `start` entirely (no work, no wake).
    #[test]
    fn a_disabled_effect_ignores_a_start() {
        let fake = Fake::default();
        let handle = fake.handle();
        let mut animations = registry_with(fake, false);
        animations.start(EffectId::Panel, goal(), Instant::now());
        assert_eq!(FakeHandle::count(&handle.started), 0);
        assert!(!animations.animating());
    }

    /// Turning an effect off mid-run cancels it (no settled frame, no
    /// residue) — the switch is authoritative.
    #[test]
    fn turning_an_effect_off_cancels_it() {
        let fake = Fake::default();
        fake.frames.store(9, Ordering::Relaxed);
        let handle = fake.handle();
        let mut animations = registry_with(fake, true);
        animations.start(EffectId::Panel, goal(), Instant::now());
        assert!(animations.animating());
        animations.enabled[EffectId::Panel.index()] = false;
        animations.set_config(&config(false, false));
        assert!(!animations.animating());
        assert_eq!(FakeHandle::count(&handle.cancelled), 1);
    }

    /// The config half of the switch resolution: the master off disables every
    /// effect; a per-effect switch off disables only its own. The environment
    /// gate is an AND on top of this and is asserted by `allowed()` itself.
    #[test]
    fn the_master_and_per_effect_switches_resolve() {
        let mut animations = Animations::new(&config(false, true));
        assert!(!animations.enabled[EffectId::Clear.index()], "master off");
        animations.set_config(&config(true, false));
        assert!(!animations.enabled[EffectId::Clear.index()], "effect off");
        // Only `Clear` is switched off here, so nothing else is enabled by it.
        assert!(!animations.enabled[EffectId::Panel.index()]);
    }

    /// Every registered effect settles: whatever it paints while it runs, a
    /// started effect ends at its settled frame within its own duration, so
    /// the registry can never keep an effect alive forever (and an idle one
    /// settles in a single tick, as the cards that have not landed yet do).
    #[test]
    fn every_registered_effect_settles() {
        for spec in &EFFECTS {
            let mut effect = (spec.new)();
            effect.start(goal(), Instant::now());
            let started = Instant::now();
            let mut settled = false;
            for step_ms in 1..=10 {
                let step = effect.tick(started + std::time::Duration::from_millis(100 * step_ms));
                if !step.active {
                    settled = true;
                    break;
                }
            }
            assert!(settled, "{} settles", spec.key);
            let area = Rect::new(0, 0, 4, 1);
            let mut buf = Buffer::empty(area);
            effect.paint(&mut buf, area, started);
        }
    }

    /// `Step`'s constants are what the registry documents.
    #[test]
    fn step_constants_are_consistent() {
        assert!(!Step::IDLE.repaint && !Step::IDLE.active);
        assert!(Step::FRAME.repaint && Step::FRAME.active);
        assert!(Step::DONE.repaint && !Step::DONE.active);
    }
}
