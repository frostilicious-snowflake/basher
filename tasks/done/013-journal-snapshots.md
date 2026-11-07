# 013 — Journal + snapshot engine (terminal-undo foundation)

- **Type**: feature (foundation for :undo, fuzzy history, AI memory)
- **Phase**: medium priority; the differentiating capability
- **Reported**: 2026-11-06 owner idea: "an undo feature FOR the terminal" — destructive
  commands (rm/mv/editors/redirects) are tracked AND their pre-change content saved,
  so a bad `nano` edit can be rolled back later from basher's own config.

## Design (agreed with owner)

Basher sees every line **before** the shell does (the Enter-forwarding point, already
intercepted for quote detection) and knows the cwd (`/proc/<pid>/cwd`). At submit
time it can journal the line and snapshot files the command is about to touch —
before they change. AI commands snapshot at the same point via `run_command`
(sidecar `/execute`). One journal, both authors.

## Storage (no database — append-only JSONL + content-addressed blobs)

```
~/.config/basher/
  journal/commands.jsonl   # {ts, session, cwd, line, author: human|ai, tracked: [...], partial: bool}
  snapshots/ab/ab12…ef     # sha256 content-addressed blobs (dedup for free)
```

## Requirements

1. **Command journal**: append one record per executed line (human at the prompt,
   AI via run_command). Torn last line tolerated on crash; index rebuilt in memory
   at startup, bounded by retention.
2. **Snapshot coverage (v1)**: `rm`, `mv`, `cp`, `truncate`, `shred`, `ln -sf`,
   editors (`nano`, `vim`, `emacs -nw`, `joe`, `micro`), and `>`/`>>` redirect
   targets. Resolve `$VARS` for the current cwd only where trivially safe; anything
   with pipes/`&&`/subshells/globs → journal with `tracked: []` (untracked, but
   journaled). `mv`/`cp` snapshot BOTH ends.
3. **Limits & privacy**: per-command snapshot size cap (e.g. 100 MB → `partial`
   flag, still journal the line); default privacy excludes (`.env`, `*.pem`,
   `.ssh/`, credentials patterns) — snapshot their *names* but never contents,
   flagged `redacted`; config dir already 0700.
4. **Retention**: default 14 days / 200 MB, pruned at startup (config-tunable).
5. Journaling/snapshotting must never delay the keystroke→shell path noticeably
   (< 5 ms typical); on any error, degrade to journal-only.
6. Feature flag `tools.journal.enabled` (default on) + `:journal` shows size/stats.
7. Tests: arg parsing per command class, glob behavior, redirect detection, dedup
   (same content → one blob), torn-line tolerance, retention pruning, privacy
   redaction, latency sanity.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-024)
- [x] Task card moved to `tasks/done/`

## Files

new `src/journal/` (parsing, store, retention), `src/app.rs` (submit hook),
`src/tools/open_terminal.rs` or agent-side hook (AI commands), `src/input/builtins.rs`.
