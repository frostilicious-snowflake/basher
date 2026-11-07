# 023 — NL→command memory (local, instant, gets smarter)

- **Type**: feature (research pick #9, effort M)
- **Phase**: after 018 (ghost-text) + 013 (journal); mostly a join
- **Context**: turns the most expensive operation (NL→command model call) into a
  local lookup after first use — zero cost, zero latency, and the "gets smarter
  over time" effect no AI terminal ships.

## Requirements

1. When a ghost-text suggestion (task 018) is **accepted**, store the pair:
   `{normalized phrase, command, cwd, ts}` in `journal/memory.jsonl` (or the
   journal store — pick a home and document).
2. On a similar phrase (normalized match first — lowercase, whitespace-collapsed;
   then fuzzy via the 019 scorer — cwd-weighted), show the remembered command as
   ghost text **instantly**, tagged `· remembered`, with no model call. The model
   is only consulted on misses.
3. `:memory` lists entries (phrase → command, cwd, age) with `d` to delete an
   entry; deletes are immediate and journaled.
4. Stale entries: entries unused for N days rank below fresh ones; the list view
   shows age. (No auto-expiry yet.)
5. Memory lookups must add no perceptible latency to typing (in-memory index at
   startup, like the journal).
6. Tests: normalization, hit/miss paths, ghost rendering with tag, :memory
   listing/deleting, index rebuild from disk.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## Files

`src/journal/` (memory store) or `src/history/`, `src/input/mod.rs` + `src/app.rs`
(ghost source), `src/input/builtins.rs` (:memory).
