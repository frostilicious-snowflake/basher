# 010 — Fix the long-conversation hang and overlay garbage

- **Type**: bug (investigate-first)
- **Phase**: top priority — blocks user trust
- **Reported**: 2026-11-06. In a longer conversation the app stopped taking input, the
  topbar disappeared, and after exiting, the terminal was left with garbage: repeated
  overlay-like fragments ("control marks command not found", "(stream blocked by
  404s)") across many rows.

## Hypotheses to investigate (in order)

1. **Overlay anchor desync**: the overlay is anchored at the shell cursor row + 1;
   if the anchor math is wrong while scrollback is long (display offset, alternate
   screen, wide-char rows), the paragraph can paint over scrollback repeatedly.
2. **Main-loop wedge**: a deadlock or a stalled channel (approval gate, turn
   receiver, sidecar call on the UI thread) makes input dead and the HUD stop
   ticking while a draw keeps running.
3. **Teardown failure**: a panic/error during draw or cleanup skips the
   alternate-screen leave + mouse-capture disable, dumping overlay content into the
   outer terminal. (Garbage visible *after* exit suggests this is involved.)

## Requirements

1. Reproduce first: an E2E PTY driver that runs a long AI session (many turns, tool
   steps, 404s) and watches for input-dead state; capture the raw stream. If it
   cannot be reproduced deterministically, build a stress driver (rapid bogus
   commands + y/N + long answers) that can run in a loop.
2. Add defensive anchors: overlay lines must never exceed the grid bottom; when the
   anchor row is out of range, draw nothing (degrade) rather than paint past bounds.
3. Whatever root cause is found, fix it with a regression test where possible.
4. Verify teardown: force an abnormal exit path (e.g. a panic hook or a deliberate
   error) and confirm the terminal is restored (alternate screen left, capture
   disabled, cursor shown). Consider a panic hook that runs the same cleanup.
5. Document findings in the card + CHANGELOG.

## Definition of done

- [ ] Root cause identified and fixed with regression test
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## Files

`src/app.rs` (loop, overlay anchor, teardown, panic hook), `src/terminal/render.rs`,
new E2E driver in /tmp/opencode.
