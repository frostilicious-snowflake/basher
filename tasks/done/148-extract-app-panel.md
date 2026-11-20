# 148 — Extract the panel and AI-mode render helpers into `app/panel.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #6).
- **Status**: Done (0.23.7) — `src/app/panel.rs`.

## Description

Move the side-panel and AI-mode *render* helpers out of `src/app.rs` into
**`src/app/panel.rs`**: the AI row editor/composer and its paints, the ghost
preview paint, the display-cell selection helpers, and the panel body composer
plus `paint_panel`. All are pure functions over view structs — no `App`.

## Architecture

Seam: the two Basher-owned right-hand surfaces (the `Ctrl+Alt+B` split panel and
AI mode) — their line composition and painting (DC-058, DC-085, DC-089, DC-105).

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbols | Lines |
|---|---|
| `AiRow` (+ impl) | 9084–9099 |
| `ai_prefix_style` / `ai_cursor_style` / `ai_prefix`, `AiEditorLayout` | 9285–9310 |
| `ai_editor_layout`, `ai_editor_rows`, `editor_scroll_deficit`, `compose_ai_rows` | 9318–9481 |
| `paint_ai_row`, `paint_ai_row_buf` | 9486–9517 |
| `GhostView`, `paint_ghost_buf` | 9522–9559 |
| `panel_prompt_style` | 9563–9574 |
| `LineSelection` (+ impl), `line_chars`, `cell_range_to_chars`, `line_selection_text`, `selected_line` | 9579–9724 |
| `panel_body_window`, `panel_body_point`, `push_panel_turn`, `truncated_line`, `LivePanelTurn` (+ impl), `compaction_note_lines`, `push_live_panel_turn`, `push_panel_answer`, `push_panel_window`, `panel_input_line` | 9735–10069 |
| `paint_panel`, `context_usage` | 10083–10151 |

Dependencies: `ActiveTurn`, `PanelTurn`, `PanelView`, `CompactionNote`,
`AiEditor`, `crate::ai::markdown::OverlayWindow`, `ratatui`, `crate::theme`,
`crate::i18n`, and `truncated_marker` (which owns `app/turn_render.rs`, card 149
— import it from there, or from `app.rs` if 149 has not landed). **No `App`.**

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod panel;` +
   `pub(crate) use panel::*;`.
2. `debug_assert_fit`'s invariant and the DC-105 inner-rect geometry are
   unchanged; `paint_panel` still draws the frame and lays content in
   `block.inner(area)`.
3. `LineSelection`'s display-cell maths is unchanged (wide-char correctness).

## Implementation plan

1. Create `src/app/panel.rs`; move the symbols verbatim; `pub(crate)`.
2. `app.rs`: replace the region with `mod panel;` + `pub(crate) use panel::*;`;
   the `App` callers (`compose_ai_row_view`, `compose_panel_view`,
   `compose_ghost_view`) keep resolving through the re-export.
3. `cargo test` (panel + AI-row + selection tests) + full + `fmt`.

## Why behaviour-preserving

Every moved item is a free function or a plain view struct; none takes `App` or
`&mut App`. The `App` methods that *build* the views are untouched.

## Risk

**Medium.** Large (~1150 lines) and depends on several state types, but the move
is lexical; the real risk is a botched merge with cards 130/132, hence the
sequencing note.

## Visibility / test fallout

- All items → `pub(crate)`; re-export in `app.rs`.
- Heavily unit-tested (no edits needed): `the_ai_row_*` (9),
  `the_shell_log_*`, `the_panel_input_line_keeps_the_caret`,
  `the_panel_header_keeps_the_title_and_shortens_the_label`,
  `the_panel_paint_never_overlaps_at_a_degenerate_height`,
  `a_selection_uses_display_cells_for_wide_characters`,
  `the_panel_renders_*` (4), `a_line_selection_covers_exactly_its_characters`,
  `a_selected_line_inverts_exactly_its_range`,
  `the_panel_body_window_is_the_tail_shifted_by_the_scroll`,
  `the_panel_pointer_maps_into_the_body`, `compose_ai_rows_*` (6),
  `the_editor_*` (6), `paint_ai_row_*` (3), `paint_ghost_buf_*` (3),
  `context_usage_hides_an_unset_context_and_reports_used_over_total`.
- No `pub` items move.

## Open questions

- `truncated_marker` home: `app/turn_render.rs` (card 149) by default; this card
  imports it. Resolve at implementation time by whichever of 148/149 lands first.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.7)

- **The card's central assumption held**: none of the 31 listed symbols is an
  `impl App` method — the nearest `impl App` block begins after the whole moved
  region. No method was left behind, and the `impl App` blocks are untouched.
- Two **non-listed** free functions sit between the moved chunks and stay in
  `app.rs`: `replay_splash_input` and `push_shell_log_entry`.
- `truncated_marker` stays in `app.rs` (card 149 owns it; not yet landed) and is
  imported as `super::truncated_marker`.
- Struct fields widened: `AiRow` (`row`/`lines`/`cursor`), `GhostView`
  (`row`/`col`/`text`/`spinner`), `LivePanelTurn` (all 9 — two tests construct it
  literally). `LineSelection` and `AiEditorLayout` fields stayed private (only
  their methods cross the seam).
- Six types still defined in `app.rs` widened to `pub(crate)` because they appear
  in `pub(crate)` signatures/fields: `DescribeState`, `CompactionNote`,
  `TurnHead<'a>`, `ActiveTurn`, `PanelTurn`, `PanelView`.
- `Paragraph` was `paint_panel`'s last production user, so the prod import was
  pruned; two overlay tests use it unqualified, so it moved into the tests
  module's import (`#[cfg(test)]`-scoped in effect). No test bodies edited.
- No `E0255`: `panel.rs` imports `super::{…}` explicitly rather than relying on
  a glob that would shadow a module name.
- Drift-free: moved bodies verified byte-identical to `HEAD` after
  stripping the module header and `pub(crate)` (890 lines), independently
  re-checked here symbol by symbol (31/31 token-identical).
- Smokes run by the reviewer, not the mover: `smoke_selection.py` 10/10;
  `smoke_split_panel.py` 29/30 with only the pre-existing `:copy` failure
  (card 132/BR-007).

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-058 (split panel), DC-085 (app mode), DC-105 (frame), DC-106 (proposal)
- cards 130 (panel compose cache), 132 (split-panel `:copy`)
