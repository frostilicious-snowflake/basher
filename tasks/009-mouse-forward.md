# 009 — Forward mouse events to apps that request mouse reporting

- **Type**: bug (UX parity with a regular terminal)
- **Phase**: standalone fix; can run between task-008 follow-ups and the chat-UX task
- **Reported**: 2026-11-06 — wheel scroll works for basher's own scrollback, but inside
  apps that enable mouse reporting (nano, htop, vim with mouse, …) scrolling does
  nothing; the same apps scroll fine in the user's regular terminal.

## Why

Task 008 enabled `EnableMouseCapture` on basher's outer terminal and consumes every
mouse event for its own purposes (viewport scroll, hover, topbar). But full-screen
shell apps turn on their own mouse tracking via DECSET `1000`/`1002`/`1003` and pick
an encoding via `1006` (SGR) / `1015` (urxvt) / `1005` (UTF-8). A real terminal
forwards mouse events to the app in the encoding the app requested; basher swallows
them instead.

## Requirements

1. Detect when the shell app has mouse tracking active. alacritty's `Term` already
   tracks these modes internally — expose them via `TerminalState` (e.g.
   `mouse_mode()` returning the relevant `term::Mode` bits: MOUSE_REPORT_CLICK /
   MOUSE_REPORT_DRAG / MOUSE_MOTION / SGR_MOUSE / UTF8_MOUSE).
2. When mouse reporting is active in the app, encode mouse events the way the app
   asked and write them to the PTY:
   - Wheel up/down = buttons 64/65; clicks = button bits (0/1/2 press, release 3);
     motion events add +32 (only when 1002/1003 drag/motion tracking is on).
   - SGR when mode `1006` on: `\x1b[<{b};{x};{y}{M|m}` (release = `m`).
   - X10 fallback `\x1b[M` + `(b+32)(x+32)(y+32)`, coords 1-based, clamp ≤ 223.
     Honor `1005`/`1015` only if alacritty's `Term` actually tracks those bits —
     verify against the vendored alacritty_terminal 0.26 source; if it does not,
     X10 fallback is acceptable (nano/htop/vim all request 1006).
   - Coordinates: translate from basher's terminal area origin (term_area.x/y),
     1-based, clamped to the grid size.
3. Routing rules in the `Event::Mouse` arm:
   - App mouse mode ON: topbar-row clicks still belong to basher (segments keep
     working over full-screen apps); `Shift`+wheel scrolls basher's own viewport as
     an escape hatch; ALL other mouse events are forwarded to the PTY.
   - App mouse mode OFF: today's behavior unchanged (wheel = viewport scroll, hover,
     topbar).
4. Keep the `turn.is_some()` guard (mouse ignored during AI turns) and the AI-mode
   editor path untouched.
5. Unit tests: encoding (SGR + X10 + clamps + motion/release), mode detection by
   feeding DECSET/DECRST sequences through `TerminalState::feed`, routing table
   (on/off × wheel/click/motion/shift-wheel/topbar-row).
6. E2E: run `nano` in a PTY, send wheel events, assert nano's viewport moved (nano
   with mouse enabled responds by scrolling); verify no escape leakage into scrollback
   and that leaving nano restores basher's own wheel scrolling.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected (no unwrap/expect, small commits `[tui] …`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed (mouse-routing priority rule)
- [ ] Task card moved to `tasks/done/`

## Files

`src/terminal/state.rs` (mode exposure), `src/input/mod.rs` (mouse encoding),
`src/app.rs` (routing in the mouse arm), `src/hud/mod.rs` (topbar hit-test reuse).
