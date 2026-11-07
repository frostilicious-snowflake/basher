# 024 — Transcript export as a shareable Markdown artifact

- **Type**: feature (research pick #10, effort S)
- **Phase**: quick win
- **Context**: Warp's block sharing is top-praised; agent CLIs produce JSONL dumps
  nobody can read. A 20-line readable artifact is a demo killer and a debugging gift.

## Requirements

1. `:export` renders the current session as clean Markdown to
   `~/basher-session-<yyyymmdd-hhmmss>.md` (configurable dir later):
   - `## 14:02 ask: "fix flaky test"` per AI turn, followed by tool steps
     (`$ pytest tests/auth -x` + `✗ 3 failed`), approvals
     (`⚙ approved: pytest --last-failed`), and the AI answer paragraph.
   - Outputs trimmed to a bounded number of lines (e.g. 20 with `… N more`).
2. `:export clip` writes the same content to the clipboard via OSC 52 (no
   external binary dependency).
3. Human shell commands appear in chronological interleave (from the journal when
   available; otherwise the input audit).
4. The written file path is shown as a notice; the export never includes privacy-
   redacted snapshot contents (aligns with task 013's exclusions).
5. Tests: markdown shape from a fixture session, trimming, OSC52 payload (stub),
   notice, journal interleave.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none: no DC made or
      changed — the implementation-level choices (start-time turn anchor,
      100 KiB OSC 52 cap, OSC 52 on the app's own stdout) are recorded in
      the CHANGELOG entry)
- [x] Task card moved to `tasks/done/`

## Files

new `src/export.rs`, `src/input/builtins.rs`, `src/ai/persistence.rs` (read side).
