# 014 — :undo — terminal undo UX + AI-usable undo tool

- **Type**: feature (builds on task 013)
- **Phase**: after 013 ships
- **Reported**: 2026-11-06 owner decision: `:undo` for humans, AND the AI can undo on
  request — "shit, I made a mistake, can you undo my edit?" must work in natural
  language, backed by a native tool.

## Requirements

1. `:undo` opens an inline list of recent destructive ops, grouped per command,
   newest first (from the journal): `1. nano /etc/app.conf  14:02  (3 saves)` —
   including AI-authored commands (marked).
2. Selecting an op shows a **before-vs-current preview** (diff, bounded to ~20
   lines; for deletions, show the file list).
3. Restore semantics: before restoring, take a **fresh safety snapshot** of the
   current state (undo is itself undoable). `rm` → recreate files; editor/mv/cp →
   restore pre-change content. Untracked ops are listed greyed with "no snapshot".
4. The AI gets a native **`undo` tool** in the registry (list operations, restore)
   — subject to the same approval flow (it is a mutating action) and the session's
   read-only policy. Natural-language undo then just works via the agent.
5. Every restore is journaled (author: human|ai, kind: undo) so undo chains are
   auditable.
6. Keys inside the list: arrows/j/k, Enter = preview, r = restore, Esc/q close.
7. Tests: list building from journal records, grouping, restore paths (recreate,
   revert, safety snapshot ordering), undo tool (approval-gated, read-only guard),
   redacted/partial entries handling.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## Files

`src/journal/` (query/restore), `src/input/builtins.rs` (:undo),
`src/tools/` (undo tool + registry), `src/app.rs` (list/preview UI).
