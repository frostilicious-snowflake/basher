# 034 — Conversation must survive real shell commands (owner complaint)

- **Type**: bugfix (owner-reported 2026-11-10: "when I interact with the AI,
  then write commands, and then return to the conversation, it seems like we're
  no longer in the same session. The AI has lost context. This is not how we
  want it! The session must continue!")
- **Origin**: owner's real sessions, where a short shell detour killed the AI
  conversation.

## Root cause (verified)

`PendingLine::submit` (src/ai/session.rs) reports the previous pending line
"expired" the second time a real line is submitted: after an AI turn, the
127-seam consumed the AI phrase via `matched()`, so the *first* real command
submits clean, but the *second* real command sees a stale pending entry and
returns `expired = true`. The main loop (src/app.rs) cleared the whole
conversation on that flag:

```rust
let expired = app.pending.submit(&line);
if expired && app.ai.is_some() {
    app.ai = None;
    app.context_usage = None;
}
```

So: AI turn → one real command (fine) → second real command → **conversation
gone**. Exactly the reported symptom. The flag was DC-016's
"a real command ends the conversation" rule, implemented one command too late.

## Design (DC-033, amends DC-016)

1. **The conversation persists for the app's lifetime.** Real shell commands no
   longer clear the AI context. `app.pending.submit(&line)` is kept (the
   pending bookkeeping and the 127-seam tests stay intact); its return value
   is no longer used to clear `app.ai`.
2. **`:new` is the explicit reset.** New builtin (`Builtin::New`, intercepted
   like the others): persists the current conversation to
   `~/.config/basher/sessions/` (so `:resume` can find it), clears the session,
   context meter, pending line, and shell-log buffer, and notices
   "new conversation started — the old one is saved (try :resume)". Guards:
   AI disabled → notice; a turn running → refuse (Esc first); no conversation →
   notice (nothing to clear).
3. **Context growth stays bounded** by DC-021's shell-log injection (the last
   ≤30 shell lines ride along as context each turn) and DC-029's compaction
   (folds the oldest turns once the context nears `context_size`).

## Verification

- `python3 scripts/smoke_persistent_conv.py` (PTY + pyte, stub LLM, zero real
  calls): code-word turn → two real shell commands → second turn **answers
  from the remembered context** (the stub only says the code word when the
  request body contains it — the agent sends full history) → `:new` resets
  (notice, not leaked to bash) → third turn is provably fresh (stub answers
  "no memory" only when the body lacks the marker) → the old conversation is
  saved as a session record. 7/7 checks.
- Full `cargo test` (941 pass), including the new `:new` interception tests in
  `src/input/builtins.rs`; clippy + fmt clean.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-033 (amends DC-016)
- [x] Task card moved to `tasks/done/`

## References

- DC-016 (sticky conversation — amended), DC-019 (127-line filter),
  DC-020/DC-032 (404 → direct AI turn), DC-021 (AI-mode + shell-log injection),
  DC-029 (compaction), task 020 (`:resume`).
