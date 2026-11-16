# 100 — Animation: `clear` vacuums the characters into the centre

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Done (0.9.0).** Registered under `ui.animation.clear`; the
  surface samples the pre-clear screen and hands it to the effect.
- **Origin**: owner request — *"How about adding a nice smooth effect for some
  standard commands, like clear. How about clear sort of vacuuming the characters
  out through a whirl in the center of the page?"*

## Description

When the shell clears the screen (`clear`, `Ctrl+L`, or any program emitting the
erase-display sequence `CSI 2J` / `CSI 3J`), instead of the grid blanking
instantly, the visible cells are pulled inward: each character travels toward the
centre, shrinking/fading, over ~300 ms, then the grid is empty.

## Architecture

The erase arrives as bytes in the PTY feed (`App`'s drain loop →
`state.feed`, `src/app.rs:2268`). The effect needs the **pre-clear cells**: keep
a copy of the grid (or its non-blank cells) sampled just before the clear, then
paint the outward→inward interpolation over the cleared grid while the effect
runs. Sampling one frame is cheap; the effect owns the snapshot.

## Requirements

1. Detect the clear sequence without misclassifying ordinary output, and only
   while the shell (not a full-screen app) owns the screen (DC-072).
2. Snapshot the pre-clear grid, then animate cells inward; the terminal's own
   cursor/scroll state is already updated, so nothing the shell expects changes.
3. A keypress, new output, or the next frame after ~300 ms snaps to the cleared
   grid immediately (no lag behind a running command).
4. Reduced motion / non-tty / `tmux` / app-mode → instant clear,
   exactly as today. Registered under `ui.animation.clear`.

## Implementation plan

1. Add a scan for the erase-display sequence at the feed tap; when found and the
   effect is on, snapshot the grid's non-blank cells and `start`.
2. `src/anim/clear.rs`: `paint` interpolates each snapshot cell toward the
   centre with a fade and a decreasing glyph weight; snap when done or on input.
3. Test: a pure test of the inward interpolation; a smoke check that a `clear`
   with animations on shows a non-empty mid-frame and an empty settled frame,
   and that app-mode/`NO_ANIMATIONS` clears instantly.

## Open questions

- Erase-all only (`2J`/`3J`), or also scroll-off clears? (Recommend: erase-all
  only — the owner's `clear`.)
- A "whirl" (rotation) or a straight inward pull? (Recommend: inward pull with a
  slight rotation bias — reads as a whirl at this scale, cheaper than true
  rotation.)

## Landed

- `src/anim/clear.rs`: `erases_display` (pure: `CSI 2J`/`CSI 3J` only),
  `ClearCell`/`Snapshot`, the inward sweep with a whirl bias and a fade into each
  cell's own background, the `·` shrink phase, and the settle-to-empty tick.
- `src/anim/mod.rs`: `Goal::Clear { snapshot }` (the payload the surface builds),
  `Animations::{wants, cancel}`.
- `src/app.rs`: `App::feed_grid` at the two shell taps (`display` and the filter's
  `flush`), so the snapshot is taken **before** the erase reaches the grid;
  `App::snapshot_grid` (one extra render of the grid, only when an erase is about
  to land); a keypress cancels the effect; app-mode cancels it.
- `:settings` → Appearance → **Clear** is the switch (shipped in 097).

Deviations from the plan, recorded for honesty: **new output does not cancel the
vacuum** — it is a paint-only overlay over a grid that is already current, so it
cannot delay anything, and cancelling on output would kill the effect on the
prompt chunk that `clear` is always followed by. A keypress *does* cancel. The
other open question is settled as recommended: erase-all only, inward pull with a
whirl bias (not a true rotation).

Verified: `cargo test` 1337 passed / 0 failed / 3 ignored (six new `anim::clear`
tests: the erase scan's hits and misses, the monotone inward sweep, the blend
anchors, paint-then-settle-empty, out-of-area cells, a foreign goal);
`cargo fmt --check` clean. `scripts/smoke_animation_settings.py` **18/18 pass** —
the vacuum's `·` appears in the byte stream with animations on, and not with
`NO_ANIMATIONS=1` or `ui.animation.clear: false`.

## Definition of done

- [x] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [x] Registered in `:settings` under `ui.animation.clear` (DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## References

- 097 (framework), `src/app.rs:2268` (the feed tap), `src/terminal/state.rs`
  (`feed`, `term`), `src/terminal/render.rs` (cell → `Buffer`), DC-072.
