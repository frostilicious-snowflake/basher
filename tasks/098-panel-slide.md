# 098 — Animation: the side panel slides in and out

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Scoped — no implementation. Depends on 097** (the animation
  framework); do not start until the registry lands.
- **Origin**: owner request — *"can we add animations for the panel (ctrl+alt+b)."*

## Description

Give `Ctrl+Alt+B` (and the `Panel(…)` topbar item) a short, tasteful
open/close: the side panel reveals with a horizontal wipe/slide (~120–180 ms)
instead of snapping to its full width.

The honest constraint (see the owner conversation): the split resizes the
**PTY and the grid** the instant the panel opens (`App::apply_layout`,
`src/app.rs:3959`) so a full-screen app can never draw under the panel. That
resize stays instant; what animates is the panel's own **surface** — the gap
column and the composed panel view are revealed left-to-right (a gradient wipe
with a bright leading edge, reusing the splash's wipe idiom), and the app pane
is already at its final width from frame one. Closing plays the reverse.

## Requirements

1. Opening reveals the panel surface with a wipe; closing reverses it. The
   grid/PTY resize itself is **not** animated (it happens on the first frame).
2. Reduced motion / `NO_ANIMATIONS` / non-tty / `tmux` → instant, as today.
3. The effect is registered in 097's registry under `ui.animation.panel`, and
   obeys the surface's own refusals (too narrow → no panel, so no animation).
4. The hardware cursor and panel focus behave exactly as today once it settles;
   a keypress mid-animation does not get eaten.

## Implementation plan

1. Add `src/anim/panel.rs` implementing `Effect`: on `start(Open{width})`, record
   the panel `Rect` and a start `Instant`; `paint` masks the column range to
   `progress` of the panel's width with the theme gradient.
2. `App::open_panel` / `collapse_panel` call `animations.start(…, Goal::…)` after
   `apply_layout`.
3. Test: a pure test that `paint` reveals `0 → width` monotonically; a smoke
   check (task 097's harness) that the first frame after open is partially
   covered and a later frame is not.

## Open questions

- Wipe, slide (translate the content), or a gradient curtain? (Recommend: a wipe
  with the splash's leading-edge gradient — same visual language, cheapest.)

## Definition of done

- [ ] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [ ] Registered in `:settings` under `ui.animation.panel` (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Card moved to `tasks/done/`

## References

- 097 (framework), `src/app.rs` (`open_panel`, `collapse_panel`, `split_areas`,
  `PANEL_GAP_COLS`), `src/splash/mod.rs` (the wipe + gradient helpers), DC-048,
  DC-076.
