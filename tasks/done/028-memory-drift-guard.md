# 028 — Memory drift guard: validate remembered commands against reality

- **Type**: bug-prevention (owner-raised 2026-11-07)
- **Owner concern, verbatim intent**: memories recorded in one session must never
  drift from reality — if the files/directories a remembered command depends on were
  moved/deleted outside basher, a new session must NOT confidently suggest the stale
  command.
- **Current gap (task 023 as shipped)**: `journal/memory.jsonl` entries are global
  (persistent across sessions), cwd-**weighted** but not cwd-restricted, and carry no
  validation — a remembered command whose targets vanished is still suggested
  instantly.

## Requirements

1. **Path-existence validation at suggestion time** (on the suggestion thread —
   post-debounce, NEVER on the keystroke path): before rendering an instant
   remembered ghost, check the stored command's embedded absolute paths and the
   record's cwd with a cheap `exists()` probe:
   - the record's cwd missing → treat as a miss (fall through to the model call or
     nothing);
   - every embedded absolute path missing → miss;
   - some missing → render the ghost tagged `⚠ stale?` instead of plain, and rank it
     below fresh entries.
2. **Failure feedback**: when an accepted memory command FAILS with a known exit
   code (AI commands today; human commands when shell integration lands), record
   `last_failed` on the entry; an entry with a recent failure renders the `⚠ stale?`
   tag and scores below non-failed entries. Never delete automatically — the human
   decides via `:memory rm`.
3. **Strict cwd scoping (config)**: `tools.memory.same_cwd_only` (default `false`) —
   when on, memory hits only fire for entries whose cwd matches the current cwd
   exactly. Document in DC-027 consequences (append, don't rewrite).
4. **Integration**: reuse the journal's tracked-path parsing where possible (task
   013's tokenizer already extracts paths from commands); validation lives in the
   journal memory module, invoked from the ghost pipeline (task 023's seam).
5. **Tests**: cwd-missing → miss; all-paths-missing → miss; some-missing → stale
   tag + demotion; failed-exit demotion; same_cwd_only strictness; no regression of
   the instant-hit path (validation cost never reaches the keystroke path).
6. **E2E**: seed a memory whose target dir is deleted → new session, typed phrase →
   no instant ghost from that entry (model call or nothing), `:memory` still lists it
   (human cleanup), with the stale mark.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-027 consequences appended (strict-scoping flag + failure semantics)
- [x] Task card moved to `tasks/done/`

## Files

`src/journal/memory.rs` (validation + demotion), `src/input/ghost.rs` (lookup gate),
`src/config/` (flag), `src/app.rs` (failure hook where known), tests + E2E driver.
