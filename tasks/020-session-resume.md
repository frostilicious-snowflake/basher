# 020 — Session resume picker

- **Type**: feature (research pick #6, effort M)
- **Phase**: medium
- **Context**: `/resume` is table stakes in agent CLIs but unthinkable in shell land;
  basher bridges both. Sessions already persist at `~/.config/basher/sessions/*.json`.

## Requirements

1. `:resume` opens a picker over past sessions: `14:02  ~/dev/api  "fix the flaky
   auth test"  38 turns` (time, cwd, title = first input line, turn count). Fuzzy
   filter, arrows, Enter.
2. Resuming loads the session's messages into a fresh `ConversationState` (turn
   continuity, DC-021 sticky-context rules apply) and restores the sidecar cwd via
   `set_session_cwd`. A dim scrollback banner marks the resume:
   `↻ resumed session from 14:02 (N messages)`.
3. Read-only/policy flags stored in the session file are restored too (or surfaced
   in the picker row when they differ from current config).
4. The current session is saved/rotated first (never lost); resuming the same
   session is a no-op notice.
5. Works at the prompt; guarded during a running turn.
6. Tests: picker listing (mtime order, cwd/title extraction), resume state
   construction, cwd restore call, banner, no-op path, turn-running guard.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## Files

`src/ai/session.rs` / `src/ai/persistence.rs`, `src/input/builtins.rs`,
`src/app.rs` (picker UI), E2E driver.
