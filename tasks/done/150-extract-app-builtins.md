# 150 — Extract built-in dispatch into `app/builtins.rs`

- **Type**: refactor (impl move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #8).
- **Status**: Done (0.23.9) — `src/app/builtins.rs`.

## Description

Move the `:`-built-in command dispatch and the handlers it dispatches to out of
the two `impl App` blocks in `src/app.rs` into **`src/app/builtins.rs`**. A Rust
**inherent impl may live in any module of the crate**, so `app/builtins.rs` holds
`impl App { … }` with `use super::App;` — no `impl` merge, no trait, no
`App` restructure is needed. `App`'s private fields stay accessible because a
child module (`app::builtins`) may read its parent's private fields.

## Architecture

Seam: the built-in command surface (DC-011) — the `Basher`/palette actions that
run in-process instead of the shell.

Symbols to move (methods of `impl App` in `src/app.rs`, post-142):

| Method | Lines | Notes |
|---|---|---|
| `apply_builtin` | 8181–8207 | |
| `run_builtin` | 8208–8462 | the dispatch table |
| the handlers it calls: `toggle_ai_mode` (5938), `open_settings` (7171), `toggle_read_only` (7312), `open_undo` (7474), `open_history` (7676), `open_resume` (7826), `toggle_afk` (12237), `start_new_conversation` (12294), `export_session` (12339), `open_compaction` (11427), `compress_now` (11533), `open_info` (12745), `open_palette` (12793), `explain_last_output` (10165) | — | move as a group |

If this card feels too broad, split it: 150a = `run_builtin`/`apply_builtin` only
(keeping the `open_*` handlers where they are), 150b = the `open_*`/toggle
handlers. **Default: one card**, the dispatch and its direct handlers together —
they are one reason to change (the command table).

Dependencies: `crate::input::builtins`, the modal views (card 146), the settings
page, `crate::ai::persistence`, `crate::journal`. **Coupled to `App`.**

## Requirements

1. Moved methods become **`pub(crate)` (or `pub(super)`)** — a private `fn` in a
   child module is *not* visible to `app.rs` (the parent), so the visibility
   must be widened for the remaining `impl App` and the neighbors to call them.
2. No logic change: `run_builtin`'s match arms and return semantics are
   identical; `apply_builtin`'s side effects are identical.
3. `impl App` is split, not duplicated: exactly one definition of each method.

## Implementation plan

1. Create `src/app/builtins.rs` with `use super::App;` + the moved
   `impl App { … }` block(s).
2. `app.rs`: delete the moved methods; add `mod builtins;`.
3. `cargo test` (builtin/dispatch tests, e.g. `a_lane_builtin_is_dispatched_before_the_router_br_009`)
   + full + `fmt`.

## Why behaviour-preserving

Moving an inherent method to another module in the crate does not change
call resolution or semantics; the method bodies are copied verbatim. The only
change is the visibility keyword needed for cross-module calls.

## Risk

**Medium.** App-coupled, but mechanical: copy methods, widen visibility. The
danger is picking a wrong method grouping and dragging half of `impl App` along;
keep to the table above.

## Visibility / test fallout

- Moved methods: `fn` → `pub(crate)`/`pub(super)`.
- No test edits (tests call `App` methods and free items via `super::*`; the
  methods remain reachable).
- No free `pub` item moves.

## Open questions

- Grouping (see above). Also: whether `toggle_ai_mode` belongs here or with
  `app/input.rs` (card 151) — it is a dispatch *target*, so default to here.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.9)

- `mod builtins` collided with the `crate::input::builtins` import (E0255),
  resolved as card 143 did: the import lost `builtins` and its 25 remaining uses
  in `app.rs` are fully qualified.
- Nine methods widened to `pub(crate)` because their callers stayed in `app.rs`:
  `apply_builtin`, `run_builtin`, `toggle_ai_mode`, `open_settings`,
  `toggle_read_only`, `open_history`, `open_compaction`, `open_palette`,
  `explain_last_output`. The other seven are private to the child module.
- Pruned from `app.rs`: `format_explain_input` (its test use moved into
  `mod tests`'s imports) and `use crate::settings;`.
- All 16 bodies are token-identical to `HEAD:src/app.rs`; `impl App` exists once
  per module and `app.rs` keeps its original two blocks.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-011 (built-ins), DC-050 (config parity), DC-106 (proposal)
