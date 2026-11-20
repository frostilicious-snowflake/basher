# 152 — Extract `draw` and the overlay/ghost composition into `app/draw.rs`

- **Type**: refactor (impl move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #10, last).
- **Status**: Done (0.23.11) — `src/app/draw.rs`.

## Description

Move `App::draw` and the per-frame composition it drives out of the second
`impl App` block in `src/app.rs` into **`src/app/draw.rs`**. `draw` repaints the
whole grid every frame and composes the overlays; it is the frame's single entry
point. As with cards 150/151 this is an inherent-impl move to a child module.

## Architecture

Seam: one frame — the grid paint plus the overlay/ghost composition `draw`
orchestrates.

Symbols to move (methods of `impl App` in `src/app.rs`, post-142):

| Method | Lines | Notes |
|---|---|---|
| `draw` | 12453–12744 | the frame |
| `modal_transition` | 12412–12439 | picker fade bookkeeping |
| `picker_rect` | 12440–12452 | |
| `capture_overlay` | 12973–12998 | |
| `compose_overlay` | 12999–13309 | the overlay builder |
| `compose_ghost_view` | 12907–12972 | |
| `compose_ai_row_view` | 8920–8993 | from `impl App` #1 |
| `show_shell_exited` | 13310–13360 | the shell-exit frame |

Dependencies: the overlay model (card 145), the panel render helpers (card 148),
`paint_*` free functions, `ratatui`. **Coupled to `App`.**

## Requirements

1. Methods → `pub(crate)`/`pub(super)` (see card 150).
2. The frame's invariants are unchanged: `draw()` repaints the whole grid every
   frame (so a closed picker needs no cleanup — DC-104) and the
   `debug_assert_fit` composer invariant holds.
3. No logic change; `compose_overlay`'s anchor/capacity rules for boxes and plain
   overlays are verbatim.

## Implementation plan

1. Create `src/app/draw.rs` (`use super::App;` + the `impl App` block).
2. `app.rs`: delete the moved methods; add `mod draw;`.
3. `cargo test` (the frame/overlay/paint tests) + full + `fmt`.

## Why behaviour-preserving

Inherent methods relocate without semantic change; bodies copied verbatim.

## Risk

**Medium–high.** `draw` is the hottest path and its helpers are the audit's
*last* concerns to become independent; land it after the pure pulls (145, 148)
so `draw.rs` calls their modules directly rather than through `app.rs`.

## Visibility / test fallout

- Methods → `pub(crate)`/`pub(super)`. No test edits (via `super::*`).
- No free `pub` item moves.

## Open questions

- Whether `reset_terminal` / `apply_layout` (frame setup) ride along — default:
  they stay in `app.rs` (they are loop/PTY concerns, not paint).

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.11)

- `src/app/draw.rs` = 903 lines, one `impl App`; `src/app.rs` 12 571 → 11 696.
- Widened to `pub(crate)` only the three methods with callers outside `draw.rs`:
  `draw` → `run_inner`; `show_shell_exited` → `run_inner`;
  `capture_overlay` → `open_panel`, `collapse_panel`. The other five
  (`modal_transition`, `picker_rect`, `compose_ghost_view`, `compose_overlay`,
  `compose_ai_row_view`) stay private to the child module — no inline test calls
  them.
- `reset_terminal` and `apply_layout` stayed in `app.rs` (loop/PTY concerns);
  `draw.rs` calls them as `self.apply_layout()` via descendant access.
- Pruned from `app.rs`: `CursorShape`, `Alignment`, `Color` and
  `use ratatui::widgets::{Block, Borders};`.
- No `E0255` — nothing imports a bare `draw` name.
- A pre-existing doc-comment anomaly was preserved verbatim: the block that reads
  like `draw`'s doc sits above `modal_transition` in the old source and keeps the
  same relative position in `draw.rs`. Fixing it would be a separate change.
- Reviewer verification: 8/8 method bodies token-identical to `HEAD`, no moved
  name left in `app.rs`; `cargo test` 1549 passed; `smoke_palette`,
  `smoke_storage`, `smoke_notes` green.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-104 (picker box, whole-frame repaint), DC-089 (modal fade), DC-106 (proposal)
