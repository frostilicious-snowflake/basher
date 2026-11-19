# 151 — Extract key/mouse routing into `app/input.rs`

- **Type**: refactor (impl + free-fn move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #9).
- **Status**: Scoped — ready; second of the three `impl App` pulls.

## Description

Move the input *routing* — the free classification helpers and the `impl App`
key/mouse dispatchers — out of `src/app.rs` into **`src/app/input.rs`**. This
group currently straddles both regions: the pure helpers sit at ~5150–5276 and
the `App` handlers are spread across the two `impl App` blocks.

## Architecture

Seam: routing a raw `KeyEvent`/`MouseEvent` to the right surface (DC-057,
DC-097, DC-104's ↑/↓, DC-093's modal precedence).

Symbols to move (line ranges in `src/app.rs`, post-142):

Free helpers:

| Symbol | Lines |
|---|---|
| `MouseRoute` enum | 5150–5161 |
| `TopbarOutcome` enum | 5166–5171 |
| `route_mouse` | 5185–5224 |
| `is_selection_gesture` | 5229–5236 |
| `grid_point` | 5241–5253 |
| `forwards_to_a_running_turn` | 5261–5263 |
| `key_class` | 5270–5276 |
| `GhostKeyAction` enum | 180–187 |

`impl App` handlers:

| Method | Lines |
|---|---|
| `handle_turn_key` | 10821–10974 |
| `handle_ai_mode_key` | 8080–8180 |
| `handle_panel_key` / `edit_panel_line` | 6498–6583 |
| `handle_undo_key`, `handle_history_key`, `handle_resume_key`, `handle_palette_key`, `handle_info_key`, `handle_info_key`'s `info_scroll_by` | 7525, 7726, 7874, 12847, 12756, 12784 |
| `handle_compact_key`, `handle_compact_note_key` | 11449, 11651 |
| `handle_go_choice_key`, `handle_quote_choice_key`, `handle_exit_choice_key` | 12195, 7386, 7423 |
| `handle_topbar_mouse`, `handle_selection_mouse`, `handle_panel_selection_mouse` | 5687, 5791, 5859 |
| `recall_key`, `prompt_lane_owns`, `handle_prompt_lane_key`, `lane_escape`, `ghost_key_action` | 11139, 11260, 11278, 11290, 6905 |

**Not in scope**: the lane's pure key policy (card 144); the mouse geometry
(`split_areas`, `terminal_area`, `grid_rect` — pure, may ride along or stay).

Dependencies: `crossterm` events, the modal views, the lane, `App`. **Coupled to
`App`.**

## Requirements

1. Free helpers → `pub(crate)`; `App` methods → `pub(crate)`/`pub(super)` for the
   reasons in card 150.
2. Exact precedence preserved: the modal/gate keys are consumed before the
   prompt, the lane before the shell, ↑/↓ never stolen over a full-screen app /
   running turn / AI mode (DC-104).
3. No signature change.

## Implementation plan

1. Create `src/app/input.rs` (`use super::App;` + free helpers + `impl App`).
2. `app.rs`: delete the moved items; add `mod input;`.
3. `cargo test` (mouse-routing, key-policy, lane-key tests) + full + `fmt`.

## Why behaviour-preserving

Free functions are pure; inherent methods relocate without semantic change. The
decision tree is copied verbatim.

## Risk

**Medium–high.** The largest surface of behaviour in the app (it is where DC-093,
DC-097 and DC-104 all meet), so a mis-split risks a subtle precedence change.
Mitigated by copying verbatim and by the existing unit tests
(`the_mouse_routes_*`, `only_the_wheel_forwards_while_a_turn_runs`,
`any_tracking_bit_forwards_grid_events`, `the_strip_row_never_forwards`,
`grid_point_maps_only_inside_the_pane`, `only_the_left_buttons_…`).

## Visibility / test fallout

- Free helpers and methods → `pub(crate)`/`pub(super)`.
- No test edits (via `super::*`).
- Consider splitting into 151a (free helpers + mouse) and 151b (App key
  handlers) if the single card proves large in review.

## Open questions

- Whether the pure geometry helpers (`terminal_area`, `grid_rect`, `panel_width`,
  `split_areas`) move here too or stay in `app.rs` / go to `app/draw.rs` (152).
  Default: `terminal_area`/`grid_rect`/`panel_width`/`split_areas` stay in
  `app.rs` (they are layout, used by both input and draw), re-exported.

## Definition of done

- [ ] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [ ] No behaviour change
- [ ] Crate version bumped (`z`)
- [ ] CHANGELOG `[Unreleased]` session summary
- [ ] Task card moved to `tasks/done/`

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-093 (modal precedence), DC-097 (app mode keys), DC-104 (↑/↓), DC-106 (proposal)
