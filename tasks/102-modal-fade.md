# 102 — Animation: modals fade or slide in instead of popping

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Scoped — no implementation. Depends on 097.**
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

- [ ] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [ ] Registered in `:settings` under `ui.animation.modal` (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Card moved to `tasks/done/`

## References

- 097 (framework), DC-073 (modals never hide a gate), `src/settings/mod.rs`,
  `src/app.rs` (palette, history, undo views), `src/wizard/mod.rs`.
