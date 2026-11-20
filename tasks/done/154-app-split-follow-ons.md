# 154 — App-split follow-ons: `app/state.rs`, and the two second-opinion nits

- **Type**: refactor (pure move) + a doc-comment fix
- **Phase**: cross-cutting — maintainability
- **Origin**: the app-extraction sprint's 151/152 second opinion (`glm-cloud`,
  2026-11-20 — verdict *ship*, two nits), and `plans/readability-audit.md` §5
  (the optional `app/state.rs` follow-on) and §8 (the sprint outcome).
- **Status**: Done (0.23.12) — `src/app/state.rs` + the two nits.

## Description

Three small follow-ons the sprint deliberately left behind. None changes
behaviour.

1. **`src/app/state.rs`** — the transcript state types still live in
   `src/app.rs`: `TLine`, `TKind`, `ActivityEntry`, `DescribeState`, `ActiveTurn`,
   `CompactionNote`, `RunningCommand` (and any constant they own). Move them into
   a new `src/app/state.rs`, `pub(crate)`, re-exported from `app.rs`. Pure move —
   the audit's §5 note.
2. **The misplaced `draw()` doc comment** in `src/app/draw.rs`: the block that
   reads "Draw the terminal grid (below the HUD) plus the HUD row…" sits above
   `modal_transition`, and it described `draw()` in `app.rs` too (it came across
   verbatim with the move). Put the doc on `draw()` — now `pub(crate)`, the
   module's real entry point — and leave `modal_transition` with its own one-line
   doc (or none, if it had none).
3. **Absolute-path reaches in the modal children**: `src/app/modal/info.rs` and
   `src/app/modal/undo.rs` import from `crate::app::…` while their siblings use
   `use super::{…}`. Make the two consistent with the siblings.

## Architecture

- `src/app.rs` — the state types listed above, and the `pub(crate) use` block
  (`builtins, draw, input, lane, modal, overlay, panel, recovery, terminal,
  turn_render`) that `state` joins (alphabetically after `recovery`).
- `src/app/draw.rs` — `modal_transition` (~126) and the doc block above it.
- `src/app/modal/info.rs` and `src/app/modal/undo.rs` — the `crate::app::`
  imports (info.rs:7, undo.rs:8).
- DC-106 (one concern, one module — the rule this card applies to `state.rs`).

## Requirements

1. The `state.rs` move is token-identical apart from indentation and
   `pub(crate)` — the same standard cards 143–152 were held to.
2. The doc fix moves a comment only: no code, attribute or signature change.
3. The import tidy must not change resolution — the same items by the same
   paths, just spelled `super::`.
4. `cargo test` stays 1549 passed / 0 failed / 4 ignored; `cargo fmt --check`
   clean; the touched smokes (panel, modal/picker, turn) pass.

## Implementation plan

1. Create `src/app/state.rs`; move the state types verbatim; `pub(crate)` each;
   `app.rs` gains `mod state;` + `pub(crate) use state::*;`; widen only what the
   compiler demands and report it.
2. Fix the doc placement in `draw.rs`.
3. Normalise the two modal imports to `super::`.
4. `cargo test`, `cargo fmt --check`, the touched smokes; bump `z` (a refactor
   bumps `z`); CHANGELOG `[Unreleased]` session summary; move the card to
   `tasks/done/`.

## Open questions

- None blocking. If the `state.rs` move drags in more than the listed types (for
  example the recall helpers, or the spinner/activity constants), **stop and
  report** rather than widening the card's scope.

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## Implementation notes (landed 0.23.12)

- The seven types moved token-identically; nothing else dragged in, so the
  card's stop-and-report clause never triggered. `app.rs` 11 696 → 11 482;
  `state.rs` 232 lines.
- Visibility, all compiler-demanded: every field of `ActivityEntry` (5), `TLine`
  (2), `CompactionNote` (4, plus `CompactionNote::line`), `RunningCommand` (4)
  and `ActiveTurn` (all 33) → `pub(crate)`. The one non-moved item touched:
  `CancelState` → `pub(crate)`, to clear a new `private_interfaces` warning on
  `ActiveTurn.cancel: Option<CancelState>`.
- Stayed in `app.rs` as card 149 left them: `HEAD_INDENT`, `APPROVAL_INDENT`,
  `MAX_ACTIVITY`, `SPINNER_FRAMES`, `SPINNER_TICK`, `PROMPT_SETTLE_LIMIT`,
  `SHELL_EXITED_POLL`, the recall helpers (`RecallDir`, `recall_push`,
  `recall_step`), `CancelState`, `StopVerb`, `stop_key_verb`, `cancel_kill_plan`.
- Three intra-doc links in the moved types (`Agent::run`, `SPINNER_FRAMES`,
  `MAX_ACTIVITY`) no longer resolve from `state.rs`. Importing the constants for
  them would raise an `unused_imports` warning (doc links are not uses), so the
  comments were left verbatim; the repo already carries unresolved intra-doc
  links and `cargo doc` is not part of the DoD.
- Doc fix: the "Draw the terminal grid…" block moved from above
  `modal_transition` onto `draw()`; `modal_transition` keeps its own doc.
- Modal imports: `info.rs` and `undo.rs` now spell the parent
  `super::super::…` — needed because they are grandchildren of `app` (same items,
  same resolution).
- Verified by the reviewer: 9/9 moved items token-identical to `HEAD`; `cargo
  test` 1549/0/4; `cargo fmt --check` clean; release built (only the pre-existing
  `Vendor::Apple` warning); `smoke_split_panel` 30/30, `smoke_selection` 10/10,
  `smoke_notes` 15/15.

## References

- `plans/readability-audit.md` §5, §8
- `DECISIONS.md` DC-106
- Cards 149 (which left the state types behind), 151/152 (the second opinion)
