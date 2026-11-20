# 144 — Extract the human lane into `app/lane.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #2).
- **Status**: Done (0.23.3) — `src/app/lane.rs`.

## Description

Move the human lane — `HumanLane`, its FIFO queue policy, the pure lane key
policy and the lane line composer — out of `src/app.rs` into **`src/app/lane.rs`**.
The whole block is `App`-free: a small struct, a handful of pure classifier
functions and the lane's display helper. It is already unit-tested as pure
policy ("one pure policy, so the precedence … is a unit test rather than a chain
of `if`s"), which is exactly what makes it a clean seam.

## Architecture

Seam: the human lane (task 110 / DC-095, amended by 112) — the Basher-owned line
editor painted under the prompt while a turn runs, plus its queue.

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbol | Lines | Notes |
|---|---|---|
| `QUEUE_MAX` | 2716 | queue cap |
| `HUMAN_LEASE_FALLBACK` | 2723 | prompt-return fallback |
| `HumanLane` struct + `impl` | 2735–2740, 2742–2765 | holds an `AiEditor` |
| `should_drain_queue` | 2773 | |
| `LaneSubmit` enum | 2782–2791 | |
| `lane_submit` | 2800–2813 | built-in-first dispatch |
| `HumanLease` | 2820–2826 | |
| `LaneKey` enum + `lane_key_action` | 2832–2841, 2855–2874 | key policy |
| `is_approval_answer_key` | 2880–2886 | |
| `is_lane_edit_key` | 2897–2915 | |
| `LaneEdit` enum + `lane_edit` | 2920–2928, 2937–2957 | BR-001 chords |
| `lane_display` | 2963–2978 | |
| `LANE_CURSOR` | 2982 | |

Optional (recommended): also move `lane_head_lines` (2237–2267) and
`queue_offer_line` (2273–2284), which today sit in the turn-render region but are
lane-only. They return `TLine`/`TKind`, so either import those from `app.rs`
(until card 149 exists) or, if 149 lands first, from `app::turn_render`.

Dependencies (all importable): `crossterm` `KeyCode`/`KeyEvent`/`KeyModifiers`,
`crate::input::editor::AiEditor`, `crate::input::builtins`,
`crate::input::intent`, `crate::i18n`. **No `App`.**

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod lane;` +
   `pub(crate) use lane::*;`.
2. No logic change. `lane_key_action`/`lane_edit`/`lane_submit`/`lane_display`
   keep their exact semantics and `#[must_use]` attributes.
3. `HumanLane::push` still caps at `QUEUE_MAX`.

## Implementation plan

1. Create `src/app/lane.rs`; move the symbols verbatim; `pub(crate)` each.
2. `app.rs`: replace the block with `mod lane;` + `pub(crate) use lane::*;`;
   prune imports that only the lane used (`AiEditor` stays if `App` also uses it).
3. `cargo test lane` (the lane unit tests) + full `cargo test` + `fmt --check`.

## Why behaviour-preserving

Pure free functions, one small struct and two enums with no `App` and no
`App`-owned state in any signature; the move is lexical.

## Risk

**Low.** Slightly higher than card 143 only because the block is unit-tested, so
the re-export must cover the tests' symbols.

## Visibility / test fallout

- All items → `pub(crate)`; `pub(crate) use app::lane::*;` in `app.rs`.
- Tests reaching this block (all via `use super::*;`, so **no edits needed**):
  `the_lane_key_policy_is_the_card_table`, `ctrl_a_and_ctrl_e_edit_the_lane_and_move_the_caret_br_001`,
  `a_lane_builtin_is_dispatched_before_the_router_br_009`,
  `the_lane_mark_sits_where_the_cursor_is`, `the_queue_is_fifo_and_capped`,
  `the_drain_rule_keeps_the_queue_after_a_failure`, `the_queue_offer_names_its_keys`,
  `the_composer_paints_the_lane_under_the_prompt`.
- No `pub` items move.

## Open questions

- If cards 149 and 144 both land, decide which module owns `TLine`/`TKind` (see
  audit §5, follow-on `app/state.rs`). Default: leave them in `app.rs`,
  re-exported.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.3)

- Both optional helpers (`lane_head_lines`, `queue_offer_line`) moved too, as
  recommended; they import `super::{TKind, TLine, GO_MARKER}`.
- `HumanLane.editor`/`.queue` and `HumanLease.since`/`.seen_job` widened to
  `pub(crate)`: 26 field accesses remain in `app.rs`, and `app`-private fields
  are invisible from a sibling module.
- `TLine`/`TKind` widened to `pub(crate)` in `app.rs` (they stay there) to
  silence `private_interfaces` on `pub(crate) lane_head_lines -> Vec<TLine>`.
- No `E0255` collision: nothing in `app.rs` imports a `lane` name.
- Two rustdoc links in the moved docs (`classify_approval_key`, `App::edit_lane`)
  no longer resolve from `lane.rs`; they were left verbatim rather than adding
  import-only symbols, so rustdoc loses those two links (no build/test effect).
- Token-identical apart from rustfmt wrapping `should_drain_queue`'s signature.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-095 (the human lane), DC-106 (proposal)
- `tasks/110-human-lane-and-prompt-queue.md` (done)
