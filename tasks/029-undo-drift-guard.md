# 029 — Undo external-change guard: never silently clobber edits made outside basher

- **Type**: bug-prevention (owner-raised 2026-11-07, companion to task 028)
- **Owner requirement, verbatim intent**: "we can't afford silent failures" — a file
  snapshotted by basher and *further edited outside basher* must never be restored
  over without the user knowing what they are about to discard.

## Current gap (tasks 013/014 as shipped)

The journal snapshots the **pre-change** content; restore writes it back over the
current content. The fresh safety snapshot (restore is itself undoable) means
external edits are *recoverable*, but the clobber itself is **silent** — the user is
not warned that the current content differs from what basher's command last produced.

## Design

1. **Post-state fingerprint**: after a tracked command's effects are observable,
   hash the tracked files (`sha256`, same ≤1 MiB sync bound as the sync snapshot) and
   record `post_hash` per tracked path on the journal record:
   - **AI commands**: hook at `run_command` completion (we know when it finished) —
     async, best-effort.
   - **Human commands**: basher cannot observe command completion directly; the
     sound proxy is the **next Enter** — when the next line is submitted (or `:undo`
     opens, whichever first), the previous op has finished; hash its tracked files
     then (async on the journal thread, best-effort). A record without `post_hash`
     (never fingerprinted) degrades to preview-only visibility (point 3).
2. **Restore guard**: at `:undo` restore time, compare the current content hash with
   the record's `post_hash`:
   - match → restore silently (nothing external happened);
   - mismatch or missing file → **hard warning in the preview**: `⚠ edited outside
     basher since 14:02 — restoring discards those changes`, restore requires a
     second confirmation (`r` again on the warning view); the fresh safety snapshot
     always still applies (nothing lost either way).
3. **Preview already shows the truth**: the before-vs-current diff (task 014) is the
   visibility floor — surface it on the warning view.
4. **Config**: `tools.journal.verify_external` (default **on** — the safe default);
   turning it off restores old behavior for users who want zero friction.

## Requirements

1. `post_hash` on journal records (serde-defaulted — old files load as `None` and
   degrade to preview-only visibility, never a crash).
2. Fingerprint hooks: AI completion + next-Enter for the previous op (bounded cost,
   async journal thread, never on the keystroke path).
3. Restore guard + warning view + double-confirm; safety snapshot unchanged.
4. Tests: hash-match silent restore; mismatch warning + double-confirm; missing
   post_hash degradation; next-Enter fingerprint timing (including an interactive
   editor that finishes before the next submit).
5. E2E: `echo v1 > f.txt` → external edit (hostile actor writes v1.5) → `:undo` →
   warning view names the drift → first `r` does nothing (warning stays), second
   `r` restores v1 → safety snapshot lets a subsequent `:undo` recover v1.5.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR: DC-024 consequences appended (post-state fingerprint + external-change guard)
- [ ] Task card moved to `tasks/done/`

## Files

`src/journal/` (records, fingerprint hooks, restore guard), `src/app.rs`
(next-Enter hook), `src/tools/open_terminal.rs` (AI completion hook), tests + E2E.
