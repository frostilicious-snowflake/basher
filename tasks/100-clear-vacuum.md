# 100 — Animation: `clear` vacuums the characters into the centre

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Scoped — no implementation. Depends on 097.**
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

## Definition of done

- [ ] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [ ] Registered in `:settings` under `ui.animation.clear` (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Card moved to `tasks/done/`

## References

- 097 (framework), `src/app.rs:2268` (the feed tap), `src/terminal/state.rs`
  (`feed`, `term`), `src/terminal/render.rs` (cell → `Buffer`), DC-072.
