# 146 — Extract the modal/picker views into `app/modal/`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #4).
- **Status**: Done (0.23.5) — `src/app/modal/`.

## Description

Move the five modal/picker *views* and their pure line composers out of
`src/app.rs` into an **`src/app/modal/`** tree (one file per surface) or, if the
owner prefers fewer files, a single `src/app/modal.rs`. Each view is a plain
struct plus `…_view_lines(&view, width, capacity) -> Vec<Line>` free functions —
no `App`, no state beyond the view.

## Architecture

Seam: the picker/overlay *content* — the undo list, input history, the info
listing, the command palette, and the session resume list.

Symbols to move (line ranges in `src/app.rs`, post-142):

| Surface | Symbols | Lines |
|---|---|---|
| undo | `UNDO_LIST_LIMIT`, `UndoView`, `UndoWarning`, `UndoAction`, `preview_to_lines`, `undo_warning_header`, `truncate_line`, `truncate_keep_tail`, `undo_warning_lines`, `undo_confirm_press`, `undo_view_lines` | 624–860 |
| history | `HistoryView` (+ impl), `history_view_lines` | 866–885, 1014–1081 |
| info | `InfoView`, `info_view_lines` | 893–921 |
| palette | `palette_view_lines` | 926–1007 |
| resume | `ResumeView`, `filter_resume_entries`, `resume_view_lines`, `resume_banner` | 1087–1232 |

Proposed tree: `app/modal/mod.rs` (re-exports + the shared
`truncate_line`/`truncate_keep_tail`), `undo.rs`, `history.rs`, `info.rs`,
`palette.rs`, `resume.rs`. A single `app/modal.rs` is acceptable if the owner
prefers; state the choice in the commit.

Dependencies: `crate::journal::restore` (`PreviewKind`, `Op`, `DriftReport`),
`crate::input::palette::Palette`, `crate::ai::persistence::SessionListItem`,
`ratatui` (`Line`/`Span`/`Style`), `crate::theme`, `crate::i18n`. **No `App`.**

## Requirements

1. Moved items become `pub(crate)`; `app.rs` adds `mod modal;` +
   `pub(crate) use modal::*;` (or named re-exports per submodule).
2. `undo_confirm_press` keeps its double-press/drift semantics exactly (it is
   the one function here that mutates the view under a fingerprint check).
3. No change to composer output (wrap/cap/head behaviour).

## Implementation plan

1. Create `src/app/modal/`; move each surface; `pub(crate)` the items.
2. `app.rs`: replace the region with the module declaration(s) + re-export(s).
3. `cargo test` (`undo_*`, `history_view_lines_*`, `resume_*`) + full + `fmt`.

## Why behaviour-preserving

Pure data + pure composers; the `App` methods that *open* these views
(`open_undo`, `open_history`, `open_resume`, `open_palette`, `open_info`) keep
constructing the same structs through the re-export.

## Risk

**Low–medium.** Large (~600 lines) and five sub-concerns, but every item is pure
and free of `App`; the volume, not the coupling, is the only reason it is not
#1.

## Visibility / test fallout

- All items → `pub(crate)`; re-exports in `app.rs`.
- Heavily unit-tested pure composers (no edits needed, via `super::*`):
  `undo_view_lines_*` (3), `undo_confirm_press_*` (4), `history_view_lines_*` (3),
  `resume_filter_*` (2), `resume_view_lines_*` (3), `resume_banner_*`.
- No `pub` items move.

## Open questions

- Tree vs single file (see above). **Recommended:** the tree — it matches the
  "one surface, one file" grain and the settings module precedent
  (`settings/{mod,layout,subflow}.rs`).

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change
- [x] Crate version bumped (`z`)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.5)

Took the card's recommended option: the **tree**, not a single file, matching the
`settings/` precedent.

| File | Lines | Contents |
|---|---|---|
| `modal/mod.rs` | 44 | `truncate_line`, `truncate_keep_tail` (shared — `app.rs` still calls `truncate_line`) + the submodule re-exports |
| `modal/undo.rs` | 223 | `UNDO_LIST_LIMIT`, `UndoView`, `UndoWarning`, `UndoAction`, `preview_to_lines`, `undo_warning_header`, `undo_warning_lines`, `undo_confirm_press`, `undo_view_lines` |
| `modal/history.rs` | 110 | `HistoryView` (+ `refilter`), `history_view_lines` |
| `modal/info.rs` | 47 | `InfoView`, `info_view_lines` |
| `modal/palette.rs` | 93 | `palette_view_lines` |
| `modal/resume.rs` | 160 | `ResumeView`, `filter_resume_entries`, `resume_view_lines`, `resume_banner` |

- 18 struct fields + `HistoryView::refilter` widened to `pub(crate)` (`app.rs`
  and its tests read them): `UndoView` 5, `UndoWarning` 2, `HistoryView` 5,
  `InfoView` 2, `ResumeView` 4.
- Descendant privacy did the rest: `undo.rs` reads `crate::app::{style_for,
  TKind}` and `info.rs` `crate::app::wrapped_reasoning_lines` with no widening.
- Only deviation: `cargo fmt` re-wrapped the `history_view_lines`,
  `info_view_lines` and `resume_view_lines` signatures (`pub(crate)` pushed them
  past 100 columns). Every other body is byte-identical to `HEAD`.
- No `E0255` collision; no `app.rs` imports pruned.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-104 (listings as overlays), DC-046 (palette), DC-106 (proposal)
