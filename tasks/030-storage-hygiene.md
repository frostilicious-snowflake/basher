# 030 — Storage hygiene: memory compaction + snapshot-dir budget

- **Type**: bug-prevention (owner-raised 2026-11-07: "file growth and huge-file backups")
- **Verified gaps** (2026-11-07 code audit):
  1. `journal/memory.jsonl` is append-only with delete-tombstones — **no compaction,
     no retention**; grows indefinitely.
  2. `retention.rs` prunes **only commands.jsonl by age**. The snapshots dir has
     **no size budget enforcement** — DC-024's "200 MB" figure is unimplemented.
     A few large blobs (up to 100 MB/command) can accumulate forever.

## Requirements

1. **Memory compaction**: when `memory.jsonl` exceeds a threshold (e.g. > 1 MiB or
   > 10 000 records — pick one, document), rewrite it compacted (live entries only —
   last-record-wins semantics preserved) atomically: write `memory.jsonl.tmp`, fsync,
   rename over. Trigger on startup and after appends; never on the keystroke path.
2. **Snapshot-dir budget**: default 200 MB (config `tools.journal.retention_mb`,
   matching DC-024). Enforced at startup and after async snapshot appends:
   - compute live-referenced blobs = every blob hash referenced by any
     `commands.jsonl` record still within the retention window (14 d);
   - delete unreferenced blobs oldest-first until the dir fits the budget;
   - **never delete a blob referenced by a live record** (that would break `:undo`);
   - if live references alone exceed the budget, keep them all and surface the
     overage in the `:journal` stats notice (honest, config-tunable).
3. **Huge-file policy**: keep the 1 MiB sync bound and the 100 MB per-command cap,
   but make the per-command cap config-tunable (`tools.journal.max_snapshot_mb`,
   default 100) and document in the CHANGELOG the interaction: with dedup, blob
   churn of huge files can dominate the budget — the per-file cap is the lever.
4. **Disk-full hygiene**: every snapshot/blob write failure must degrade to
   journal-only with the record still written (verify existing behavior with a test
   that fills a tiny tmpfs-sized dir or injects a write error via a stub).
5. Tests: compaction preserves live entries + drops tombstoned ones (round-trip),
   atomic-rename behavior on crash-point, budget prune keeps referenced blobs and
   evicts unreferenced oldest-first, overage reporting, disk-full degrade.
6. E2E: grow memory.jsonl past the threshold → compaction fires, entries survive,
   `:memory` unchanged; create large tracked-file churn → budget prunes
   unreferenced blobs, referenced restore still works.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR: DC-024 consequences appended (compaction + budget enforcement mechanics)
- [ ] Task card moved to `tasks/done/`

## Files

`src/journal/memory.rs` (compaction), `src/journal/retention.rs` (budget prune),
`src/config/` (tunables), `src/input/builtins.rs` (`:journal` stats overage line).
