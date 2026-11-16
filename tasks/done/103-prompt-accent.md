# 103 — Animation: a prompt accent when a line is submitted

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Done (0.14.0).**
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

- [x] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [x] Registered in `:settings` under `ui.animation.prompt` (DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## Landed

**0.14.0 (task 103, DC-090).** The sixth and last effect on DC-084's registry.

- **The effect** (`src/anim/prompt.rs`): a one-beat, colour-only accent.
  `DURATION = 120 ms`; the strength is a pure quadratic ease-out
  `intensity(t) = 1 − t²` (brightest the instant it fires, then a soft
  decay — never a pulse) and `accent_blend` is pure. `paint` blends each
  target row's **background** toward the theme accent (`theme::ansi(4)`);
  the symbol and the foreground are never touched, so nothing moves and no
  contrast is lost; the settled paint writes nothing (the composed frame is
  already right) and every write is clipped by `area.contains`. Nine tests.
- **The two hand-offs** (`src/app.rs`): (1) the shell line, started inside
  the `if !intercepted` branch *after* intent routing has decided the line
  is the shell's — the AI turn, the `Ask` quote-choice and a notice can
  never fire it — with the rect = the grid cursor row (`grid_cursor_row`,
  DC-070) across the app pane; (2) the turn start, with the rect = the
  strip's `assistant: working…` segment. Both gate on `!app_owns_screen`
  (DC-072) and `animations.wants(EffectId::Prompt)`.
- **Never delays anything:** the effect starts *after* the hand-off (the
  echo and the turn are written regardless), and a keypress mid-beat
  cancels it via the existing `cancel_all()`.
- **Never on a notice or a gate:** the AI-mode toggle, the settings
  refusals and the ask gate (DC-080/DC-073) are not submissions and do not
  start it.
- **Verification:** `cargo test` 1372 passed / 0 failed / 3 ignored (nine
  new `anim::prompt` tests), `cargo fmt --check` clean, `cargo build
  --release` clean, `scripts/smoke_animation_settings.py` **27/27**.
- **Honest note:** the accent is colour-only, so after ANSI stripping it
  has **no byte-level signature** in the PTY harness. The smoke check is
  therefore a *differential control* — a submitted line still echoes and
  the next prompt appears (with animations on, under `NO_ANIMATIONS=1`, and
  with `ui.animation.prompt: false`) — not a direct presence assertion.

With 103 landed, the animation series (097–103) is complete: the framework,
the panel wipe, the transcript hand-off, the `clear` vacuum, the output
cascade, the modal entrance and the prompt accent.

## References

- 097 (framework), DC-070 (cursor/prompt tracking), DC-073 (the running turn's
  strip), `src/app.rs` (`prompt_capture`, `strip_state`), DC-072.
