# 149 — Extract turn-transcript rendering into `app/turn_render.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #7).
- **Status**: Done (0.23.8) — `src/app/turn_render.rs`.

## Description

Move the turn-transcript renderers out of `src/app.rs` into
**`src/app/turn_render.rs`**: the agent-event → transcript reducer
(`apply_event_to_turn`), the head composer and its wrapper, the ANSI/width
helpers, the approval/gate lines and the panel head. This is the biggest pure
cluster in `app.rs` (~1180 lines). It is `App`-free but **state-typed** —
`TLine`, `TKind`, `ActivityEntry`, `ActiveTurn`, `RunningCommand` — which is why
it ranks below the purely-`App`-free-coupling cards.

## Architecture

Seam: the transcript's pure composition (DC-019, DC-070, DC-091, DC-101, DC-102).

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbols | Lines |
|---|---|
| `truncated_marker` | 174–176 |
| `trim_activity` | 1236–1240 |
| `apply_event_to_turn` | 1338–1399 |
| `head_lines`, `turn_spinner_pending`/`_step_pending`/`_running` | 1426–1543 |
| `reasoning_head_line`, `wrapped_reasoning_lines` | 1548–1586 |
| `wrap_ansi_line`, `strip_ansi_text`, `display_len`, `consume_escape`, `flush_wrapped_word` | 1593–1735 |
| `error_of`, `write_clipboard`, `last_raw_lines`, `tail_line`, `stopped_line` | 1741–1818 |
| `auto_tag`, `afk_tag`, `GO_MARKER`, `auto_tag_style`, `head_line_to_line` | 1822–1867 |
| `approval_marker`, `approval_deferred_marker`, `approval_line` | 1870–1938 |
| `cell_width`, `str_cells`, `line_display_width`, `line_text`, `cells_to_spans`, `wrap_head_line` | 1965–2092 |
| `TurnHead` (+ impl), `compose_turn_head` | 2097–2226 |
| `compose_gate_lines`, `debug_assert_fit`, `truncate_with_marker`, `compact_count`, `context_label_for`, `compose_panel_header` | 2291–2448 |
| `empty_state_lines`, `style_for`, `death_reason` | 2455–2517 |

**Not in scope** (other cards): the overlay geometry (145);
`lane_head_lines`/`queue_offer_line` (144); the modal views (146).

Dependencies: `TKind`, `TLine`, `ActivityEntry`, `DescribeState`, `ActiveTurn`,
`RunningCommand`, `CompactionNote` (all stay in `app.rs`, re-exported — or move
to `app/state.rs` per the audit §5 follow-on), `crate::ai::markdown::BlockContext`,
`crate::theme`, `crate::i18n`, `ratatui`. **No `App`.**

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod turn_render;` +
   `pub(crate) use turn_render::*;`. The state types they consume are imported
   from `super` (or from a future `app::state`).
2. `debug_assert_fit` keeps its invariant; `wrap_head_line` and the ANSI
   helpers are byte-for-byte unchanged.
3. `apply_event_to_turn` keeps its event semantics (DC-101's block context,
   DC-102's lane color).

## Implementation plan

1. Create `src/app/turn_render.rs`; move the symbols verbatim; `pub(crate)`.
2. `app.rs`: replace the region with `mod turn_render;` +
   `pub(crate) use turn_render::*;`; the loop and `commit_transcript` keep
   calling through the re-export.
3. `cargo test` (turn/head/approval/tag tests) + full + `fmt`.

## Why behaviour-preserving

Every moved item is a free function or a plain `struct`/`enum`; none takes
`App`. The types they take (`TLine`, `ActivityEntry`, `ActiveTurn`, …) stay in
`app.rs` and are re-exported into the submodule.

## Risk

**Medium.** Pure but the largest cluster, and it pulls the transcript state
types into its signatures — a follow-on `app/state.rs` (audit §5) would tidy
that but is not required.

## Visibility / test fallout

- All items → `pub(crate)`; re-export in `app.rs`.
- Heavily unit-tested (no edits needed, via `super::*`): `the_head_*` (2),
  `head_lines_*` (5), `the_approval_*`, `a_deferred_gate_line_*`,
  `the_committed_*` (5), `wrap_ansi_line_*` (2), `wrapped_reasoning_lines_*`,
  `the_reasoning_head_line_*`, `style_for_maps_kinds_to_theme_colors`,
  `death_reason_only_for_a_dead_thread_without_a_reason`,
  `error_of_extracts_only_error_messages`, `stopped_line_*`,
  `a_stopped_turn_commits_a_dim_stopped_line`, `the_panel_header_*`,
  `the_compaction_note_*`, `a_clipped_answer_tail_says_so`,
  `the_activity_list_is_capped`, `afk_tag_renders_as_a_dim_span`,
  `head_lines_tag_auto_approved_steps_with_the_dim_tag`.
- No `pub` items move.

## Open questions

- Optional follow-on `app/state.rs` for the shared types (audit §5). Default:
  leave them in `app.rs`, re-exported; do not card until 148/149 exist.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.8)

- The card's `turn_spinner_step_pending` is really `turn_step_pending`; that is
  the symbol moved.
- `TurnHead`'s 11 fields widened to `pub(crate)` (struct literals in `app.rs`,
  `panel.rs` and the tests); the `ActivityEntry` and `RunningCommand` structs
  widened to `pub(crate)` to clear two new `private_interfaces` warnings.
- `HEAD_INDENT`, `APPROVAL_INDENT`, `MAX_ACTIVITY`, `SPINNER_FRAMES` were not on
  the list; they stay in `app.rs` and are imported via `super`.
- `turn_render.rs` reaches `line_chars`/`panel_prompt_style` (from `panel.rs`)
  and `lane_head_lines` (from `lane.rs`) through the `app.rs` re-exports, which
  is why moving `truncated_marker` here did not disturb `panel.rs`'s
  `super::truncated_marker`.
- `Span` moved from the module import into `mod tests` (the treatment card 148
  gave `Paragraph`); the now-unused `UnicodeWidthChar` import left `app.rs`.
- Two rustfmt signature wraps (`wrap_head_line`, `compose_turn_head`); otherwise
  the moved code is byte-identical. No `E0255`.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-091 (one composer), DC-101 (block context), DC-102 (lane color), DC-106 (proposal)
