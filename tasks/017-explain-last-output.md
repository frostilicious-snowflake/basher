# 017 — One-key "explain the last output"

- **Type**: feature (research pick #3, effort S)
- **Phase**: quick win
- **Context**: research's #1 stated gap of every shell-AI tool: "must paste command
  output". Basher owns the PTY, so the last output is already on screen — one key
  turns it into context.

## Requirements

1. `Ctrl+X` (and `:explain`) starts an AI turn with input "Explain the last command
   output" plus attached context: the last N lines (bounded, e.g. 40) of stripped
   PTY output, the cwd, and — when known — the exit code.
2. Works from the shell prompt (shell mode). In AI-mode the key inserts nothing;
   AI-mode users already have the conversation.
3. Capture: maintain a rolling buffer of the last N stripped lines fed from the
   existing PTY drain (filter/seam see the stream already — reuse that tap, not a
   second one). Respect the filter's suppression (don't capture filtered 127 lines
   twice).
4. Exit code detection is **deferred** to a future shell-integration card (honest
   scope): v1 ships without exit codes unless the seam already knows one (127).
5. The turn's transcript renders like any AI turn; `Esc` closes mid-stream.
6. Tests: rolling buffer contents/caps, context formatting, key routing (AI-mode
   excluded, turn-running guard), transcript rendering.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none — key choice documented in CHANGELOG, per task 016 precedent)
- [x] Task card moved to `tasks/done/`

## Files

`src/app.rs` (buffer + key routing + turn start), `src/ai/filter.rs` (tap reuse),
E2E driver.
