# 147 — Extract grid recovery and prompt capture into `app/recovery.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #5).
- **Status**: Scoped — ready.

## Description

Move the "read the user's line back out of the grid" machinery — `PromptCapture`,
`RecoveredLine`, `recover_line_from_grid`, `prompt_prefix_len`,
`prompt_capture_plausible` — out of `src/app.rs` into **`src/app/recovery.rs`**.
This is the DC-092 stale-line reconcile path: when the shell line mirror is
`Stale`, Basher reconstructs the typed line from the rendered grid.

## Architecture

Seam: grid → typed-line recovery (DC-064, DC-083, DC-092).

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbol | Lines | Notes |
|---|---|---|
| `PromptCapture` struct + `impl` | 9007–9016, 9018–9063 | two-draw settle |
| `prompt_capture_plausible` | 9075–9078 | |
| `RecoveredLine` | 9104–9114 | |
| `recover_line_from_grid` | 9129–9213 | the grid walk |
| `prompt_prefix_len` | 9219–9233 | |

Dependencies: `crate::terminal::state::TerminalState` (the grid snapshot),
`crate::brand`/`crate::i18n` for the prompt anchor. **No `App`.**

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod recovery;` +
   `pub(crate) use recovery::*;`.
2. The settle/plausibility timing and the wrapped-row walk are unchanged.
3. `RecoveredLine` keeps the shape `App::recover_prompt_line` consumes.

## Implementation plan

1. Create `src/app/recovery.rs`; move the symbols verbatim; `pub(crate)`.
2. `app.rs`: replace the region with `mod recovery;` + `pub(crate) use recovery::*;`;
   `App::recover_prompt_line`/`grid_cursor_row` keep calling through it.
3. `cargo test` (`prompt_capture_*`, `*_recovered_*`) + full + `fmt`.

## Why behaviour-preserving

Free functions plus two plain structs over `TerminalState`; no `App`. The
`App`-side wrappers (`recover_prompt_line`, `grid_cursor_row`) are untouched and
call the moved functions through the re-export.

## Risk

**Low–medium.** Depends on `TerminalState` (a `crate::terminal` type, already a
named seam) but not on `App`.

## Visibility / test fallout

- All items → `pub(crate)`; re-export in `app.rs`.
- Tests (no edits needed): `a_stale_line_is_recovered_from_a_single_grid_row`,
  `a_stale_line_is_recovered_across_wrapped_rows`,
  `a_two_hundred_column_line_is_recovered_whole`,
  `the_prompt_character_fallback_finds_the_anchor`,
  `a_grid_without_a_prompt_anchor_is_not_recovered`,
  `the_prompt_capture_requires_two_matching_draws`,
  `the_prompt_capture_plausibility_follows_the_cursor`,
  `the_prompt_capture_is_frozen_after_a_commit`,
  `the_prompt_capture_settles_at_the_deadline`,
  `the_prompt_capture_keeps_non_ascii_prompt_text`.
- No `pub` items move.

## Open questions

- None.

## Definition of done

- [ ] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [ ] No behaviour change
- [ ] Crate version bumped (`z`)
- [ ] CHANGELOG `[Unreleased]` session summary
- [ ] Task card moved to `tasks/done/`

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-092 (stale-line reconcile), DC-064, DC-083, DC-106 (proposal)
