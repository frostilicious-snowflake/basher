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

## Findings (2026-11-06)

Reproduced with the PTY stress driver (`/tmp/opencode/stress_010.py`: 12
back-to-back AI turns on a 20x60 PTY, mock LLM streaming 150 chunks/turn,
mid-stream PTY resizes to 10x60/30x100, Esc-stop, Ctrl+Q, and a SIGINT
mid-turn). Three root causes, all fixed:

1. **Resize race → main-thread panic (the "stopped taking input" + frozen
   frame).** The tty winsize changes the instant the user resizes, *before*
   crossterm delivers `Event::Resize`. ratatui's `Terminal::draw` auto-resizes
   its buffers to the live backend size on every draw, so a draw in that window
   laid the 20-row grid out into a 10-row buffer and `Buffer::index` panicked
   (`index outside of buffer: area (0,0,60,10), index (0,10)` — captured in
   `basher.log`). The panic killed the process mid-turn; the frozen last frame
   (topbar included) is what the outer terminal painted over.
   **Fix:** `App::draw` now re-queries the tty size and *converges* the state
   machine + PTY to it before laying out, so buffer and grid can never desync.
2. **No teardown on abnormal death (the "garbage after exit").** A panic or an
   external SIGINT/SIGTERM skipped the alternate-screen leave, mouse-capture
   disable, and raw-mode restore — the real terminal was left raw + captured +
   on the alternate screen over Basher's frozen frame. **Fix:** a panic hook
   (main thread only) plus SIGINT/SIGTERM handlers installed before the
   terminal is taken over; both run `restore_terminal()` — escape bytes written
   straight to fd 1 (no stdout lock) and the original termios restored with raw
   `tcsetattr` (crossterm's `disable_raw_mode` deadlocks here: the main thread
   may hold crossterm's tty lock in `event::poll`). Handlers exit via
   `libc::_exit` (130/143) — glibc's `exit()` can block on a lock held by the
   agent/stream threads.
3. **Wedge if the agent thread dies without `Finished` (design gap).**
   `drain_turn_events` only polled the event channel; a thread that panicked
   mid-run would leave the turn active forever, the panel would keep owning the
   keyboard, and input would be dead. **Fix:** `AgentThread::is_finished()`
   (polled in `drain_turn_events`) — a dead thread without a `Finished` event
   ends the turn as `FinishReason::Error`.

Defensive anchors (requirement 2) added as required even though
`compose_overlay` already caps the lines: `draw_overlay` now clamps via
`overlay_area` (out-of-range anchor → draw nothing; lines capped to the grid
bottom), `paint_ai_row` skips an out-of-range row, and the cursor is only
positioned inside the area. `render::draw` takes a `&mut Buffer` now (it was
already bounds-checked) and is unit-tested against an oversized grid.

Evidence: 455 unit tests pass (9 new: buffer/overlay clamps, oversized-grid
render, thread-death detection, `death_reason`); the stress driver passes
21/21 (pre-fix: 9/21 — turn 3 died on the resize panic, SIGINT left no
teardown bytes).

## Definition of done

- [x] Root cause identified and fixed with regression test
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none — no architectural decision made)
- [x] Task card moved to `tasks/done/`

## Files

`src/app.rs` (loop, overlay anchor, teardown, panic hook), `src/terminal/render.rs`,
new E2E driver in /tmp/opencode.
