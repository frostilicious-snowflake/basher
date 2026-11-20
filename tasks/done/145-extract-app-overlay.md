# 145 — Extract the overlay model and geometry into `app/overlay.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #3).
- **Status**: Done (0.23.4) — `src/app/overlay.rs`.

## Description

Move the `Overlay` model, its `plain`/`boxed` constructors, `ModalTransition`,
and the overlay geometry/draw helpers out of `src/app.rs` into
**`src/app/overlay.rs`**. The model (DC-104's picker box, DC-019's transcript
overlay) and its pure geometry (anchor, area, screen-row mapping) are one
concern, currently split across two regions of `app.rs` (~571 and ~2528).

## Architecture

Seam: the composed inline overlay — its data (`Overlay`, `ModalTransition`) and
its pure layout (`draw_overlay`, `overlay_area`, anchor/clamp, screen-row
mapping).

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbol | Lines | Notes |
|---|---|---|
| `Overlay` struct + `impl` (`plain`, `boxed`) | 571–584, 586–607 | DC-104 |
| `ModalTransition` enum | 611–621 | DC-089 |
| `draw_overlay` | 2528–2551 | frame paint |
| `overlay_area` | 2559–2576 | |
| `overlay_anchor_row` | 2582–2584 | |
| `overlay_anchor_clamped` | 2591–2593 | |
| `overlay_reasoning_screen_row` | 2601–2607 | |
| `panel_reasoning_screen_row` | 2614–2616 | panel counterpart |

Dependencies: `ratatui` (`Frame`, `Rect`, `Buffer`, `Line`), `crate::theme`,
`crate::anim` (the modal fade). **No `App`**, no app-local type (it owns its
only type).

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod overlay;` +
   `pub(crate) use overlay::*;`.
2. `draw_overlay`'s box path (`Clear` + `theme::bar_bg()` fill + all-sides
   border) and the anchor/clamp math are unchanged.
3. `ModalTransition` stays constructible by `App::modal_transition` (same
   variants, same fields).

## Implementation plan

1. Create `src/app/overlay.rs`; move the symbols verbatim; `pub(crate)` each.
2. `app.rs`: replace both regions with `mod overlay;` + `pub(crate) use overlay::*;`.
3. `cargo test overlay` + full `cargo test` + `cargo fmt --check`.

## Why behaviour-preserving

`Overlay` and `ModalTransition` are plain data; every other moved item is a free
function over `&Overlay`/`Rect`. No `App` and no state in any signature.

## Risk

**Low.** Small and self-contained; the only coupling is to the `Overlay` type,
which moves with it.

## Visibility / test fallout

- All items → `pub(crate)`; `pub(crate) use app::overlay::*;` in `app.rs`.
- Tests reaching the geometry (no edits needed, via `super::*`):
  `overlay_area_clamps_lines_to_the_grid_bottom`,
  `overlay_area_draws_nothing_for_an_out_of_range_anchor`,
  `overlay_anchor_row_shifts_past_a_multi_row_editor`,
  `overlay_anchor_clamped_falls_back_to_the_cursor_row`,
  `overlay_reasoning_screen_row_maps_anchor_plus_index`,
  `panel_reasoning_screen_row_maps_the_body_row`, plus `modal_overlay_renders_on_the_last_grid_row`
  and `clamped_overlay_renders_into_a_small_buffer_without_panicking`.
- No `pub` items move.

## Open questions

- `app/draw.rs` (card 152) will call `draw_overlay`; whichever lands first, the
  re-export keeps the call site valid.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.4)

- Both regions moved — the model near the top and the geometry among the render
  helpers — so `app.rs` carries a single `mod overlay;` +
  `pub(crate) use overlay::*;`.
- `Overlay`'s four fields (`anchor_row`, `lines`, `reasoning_row`, `is_boxed`)
  and its `plain`/`boxed` methods widened to `pub(crate)`; the parent calls them
  through the re-export.
- The card's dependency list over-promised: `crate::anim`, `Frame` and `Clear`
  are not imported by the moved code (`Frame`/`Clear` are fully qualified in the
  bodies, `anim` is a caller-side dependency of `App::modal_transition`), so
  `overlay.rs` imports only what it uses.
- The `` [`App::compose_overlay`] `` intra-doc link in `draw_overlay`'s doc no
  longer resolves from the new module (rustdoc-only; the comment was left
  verbatim).
- No `E0255` collision.
- Token-identical apart from rustfmt wrapping `Overlay::plain`'s signature.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-104 (picker box, top anchor), DC-089 (modal fade), DC-106 (proposal)
