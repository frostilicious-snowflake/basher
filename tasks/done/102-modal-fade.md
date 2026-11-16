# 102 — Animation: modals fade or slide in instead of popping

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Done (0.13.0).**
- **Origin**: owner request (the "tasteful bells and whistles" list) — this card
  is the catch-all for the non-terminal surfaces.

## Description

Give the full-screen Basher surfaces a brief entrance and exit — the settings
panel, the command palette (`F1`), the fuzzy-history picker, the wizard steps,
the `:undo`/`:resume` views — so they fade or slide in (~120 ms) rather than
appear frame-instant. Exit plays in reverse where the surface stays on screen
long enough to see it.

## Requirements

1. Entrance fade/slide for every Basher-owned modal surface; a keypress mid-
   animation snaps to the settled frame (never swallows the input).
2. The surfaces that *own* the alternate screen (settings, wizard) animate their
   own first/last frames; the overlay pickers (palette, history) animate within
   the grid.
3. Reduced motion / non-tty / `tmux` → instant. Registered under
   `ui.animation.modal`.
4. Never animate an **approval gate** (`allow? [y/N/d/a]`) or any screen whose
   job is to catch a decision faster than the eye — those stay instant
   (DC-073's "a modal never hides a gate").

## Implementation plan

1. Add `src/anim/modal.rs`; `App`/wizard call `start` when a surface opens and
   closes.
2. Paint a fade (blend toward the chrome background) or a small upward slide on
   the surface's `Rect`.
3. Test: pure fade tests; smoke checks that the palette is fully painted by the
   time a filtered keypress lands.

## Open questions

- Fade, slide-up, or scale-in? (Recommend: a short fade + a 1–2 row slide-up —
  reads as depth without moving text far.)
- Which surfaces opt out (approval gates certainly; anything else?).

## Definition of done

- [x] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [x] Registered in `:settings` under `ui.animation.modal` (DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## Landed

**0.13.0 (DC-089).** A fade + 2-row slide-up over ~120 ms, re-painting the
surface's own cells (snapshotted at the transition); the settle is the
composed frame itself.

- **In-grid pickers** — the command palette (`F1`), the fuzzy history
  (`Ctrl+R`), `:undo` and the session picker (`:resume`) — animate in the
  app's frame: the app detects the open/close transition between draws
  (`modal_rect` / `picker_rect` / `modal_transition`, the rect from
  `overlay_area`) and starts the effect inside the draw (open: a snapshot of
  the just-composed frame; close: a per-frame cache — ratatui 0.30 exposes
  no previous-frame buffer).
- **Alternate-screen surfaces** — the settings panel and the wizard own
  their frame loops, so each `run_modal` runs a *local* `Animations` from the
  config it already has: entrance on the surface's first frame, poll-while-
  animating, `cancel_all()` on input, paint in the render. **Entrance only** —
  no reverse exit: the owning frame repaints the screen the instant the
  surface closes. The wizard's *step changes* are deliberately not animated
  (only the surface's entrance) — animating each step switch would thread the
  effect through the flow machines for a surface the user is actively
  driving.
- **Never animated (DC-073), by construction:** the approval gate
  (`allow? [y/N/d/a]`), the quote-choice, the exit-choice, the compact
  editor and the live transcript — the transition detector fires only for
  the four pickers, so a decision surface can never start the effect.
- **Input is never swallowed:** a keypress (or mouse) cancels the effect
  through the existing `cancel_all()`, snaps to the settled frame, and
  reaches the surface unchanged.
- No new config field, settings row or i18n key (the `ui.animation.modal`
  switch shipped in 097).

## References

- 097 (framework), DC-073 (modals never hide a gate), DC-089 (this card),
  `src/settings/mod.rs`, `src/app.rs` (palette, history, undo views),
  `src/wizard/mod.rs`.
