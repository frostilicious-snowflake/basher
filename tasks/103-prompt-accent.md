# 103 — Animation: a prompt accent when a line is submitted

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Scoped — no implementation. Depends on 097.**
- **Origin**: owner request (the "tasteful bells and whistles" list).

## Description

A one-beat accent on the surfaces Basher already owns when something starts: the
prompt row gives a brief highlight/flash as a submitted line is handed off, and
the status strip carries a short accent when a turn starts. Purely decorative
feedback that "the machine heard you", ≤ ~120 ms, no layout shift, no text
change.

## Requirements

1. A submitted shell line: a brief accent on the prompt row (the row Basher
   already tracks — `prompt_capture`, DC-070). An AI turn start: a subtle accent
   on the status strip's `assistant: working…` (which already carries a spinner).
2. No text added or moved; the accent is colour/intensity only, and it never
   delays echo, the turn, or the shell.
3. Reduced motion / non-tty / `NO_COLOR` → nothing. Registered under
   `ui.animation.prompt`.
4. Never over a full-screen app (DC-072), and never on the AI-mode toggle /
   settings refusals (those are notices, not submissions).

## Implementation plan

1. Add `src/anim/prompt.rs`; `App` calls `start` where a line is routed to the
   shell/assistant and where a turn begins.
2. Paint: a decaying tint of the theme's accent on the prompt-row `Rect` and,
   for a turn, on the strip's right segment.
3. Test: a pure decay test; a smoke check that a submitted line still echoes in
   the same frame and the accent is gone by the settle window.

## Open questions

- Accent on the prompt row, the whole strip, or a one-cell caret flourish?
  (Recommend: the prompt row + a strip tick — two tiny, coherent hints.)
- Tie it to the DC-080 "ask" gate's own animation? (Recommend: no — the gate
  must stay instant and legible.)

## Definition of done

- [ ] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [ ] Registered in `:settings` under `ui.animation.prompt` (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Card moved to `tasks/done/`

## References

- 097 (framework), DC-070 (cursor/prompt tracking), DC-073 (the running turn's
  strip), `src/app.rs` (`prompt_capture`, `strip_state`), DC-072.
