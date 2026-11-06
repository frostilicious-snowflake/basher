# Plan 008 — Full-width interactive topbar

Owner request, 2026-11-06: the topbar should look like one bar all the way
across (today: black behind the emblems, dark grey elsewhere), support mouse
interaction (inspired by opencode / Midnight Commander), and keyboard hotkeys.

## Owner decisions (question tool, 2026-11-06)

1. **Hotkey scheme**: `Alt+letter` (Alt+S settings, Alt+A AI on/off, Alt+R
   read-only) — avoids F-key terminal variance.
2. **Clickable items**: Settings, AI on/off, Read-only.
3. **Hover UX**: hover highlights (invert bg/fg) + click activates.

## Investigation findings (2026-11-06, cloud model)

- **Patchy background root cause**: `hud::draw` renders a right-aligned
  `Paragraph` of spans each carrying `bg(theme::BG)`; the row's *empty cells*
  keep the buffer's default black background → two-tone bar. Fix: paint the
  full HUD row background before drawing the spans.
- **Mouse is dead today**: `input::from_mouse` handles wheel scroll events,
  but `EnableMouseCapture` is never executed — crossterm never receives mouse
  events at all. Real mouse support needs capture enabled at terminal setup
  and disabled in EVERY teardown path (the type-ahead "doom" fixes are the
  precedent for pairing mode changes). Hover requires motion reporting
  (crossterm capture mode) — verify `MouseEventKind::Moved` arrives in 0.29.
- **Existing actions to reuse** (no new backend): `:settings` builtin already
  opens the wizard on Basher's own terminal (`wizard::run_modal(&mut
  app.terminal, ...)` — no re-setup); `:ro` toggles read-only; Ctrl+Space
  toggles AI-mode (DC-021, with its guards + disabled-AI notice).
- **Click mapping needs a shared model**: a pure `hud::segments()` returning
  each clickable segment's `{label, column range, action}` used by BOTH the
  renderer and the click mapper, so visuals and hit-testing cannot drift.
  Must degrade gracefully at narrow widths (segments truncate from the right,
  clock/RAM always visible, hit map matches what is rendered).
- **Grid-area clicks are out of scope**: shells do not receive mouse reports;
  only wheel scrolling is honored over the terminal area, as today.

## Scope

- F1: uniform full-width bar background (all states).
- F2: paired mouse-capture plumbing (setup + every teardown path).
- F3: `hud::segments()` model + renderer + hit-testing.
- F4: click + hover routing (hover repaint only on target change — must not
  regress task 007's typing-latency fixes).
- F5: Alt+S/Alt+A/Alt+R hotkeys sharing the segment actions.
- F6: AI toggle via segment/hotkey = same code path as Ctrl+Space (guards,
  KILL_LINE clear on toggle-in, disabled-AI notice, greyed segment when AI
  is disabled).

## Risks

- Mouse capture changes terminal behavior for full-screen shell apps (less,
  htop): must verify they still work and that `DisableMouseCapture` always
  runs (incl. crash/error paths, shell exit, wizard aborts).
- Hover repaints could re-introduce typing latency if they force full
  redraws on every mouse-move; only mark dirty when the hovered segment
  changes.
- Mouse-report escapes must never leak into the PTY as raw bytes (crossterm
  parses them as events; verify in the E2E capture).

## Verification

- Unit: segment ranges at narrow widths, hotkey mapping, AI-disabled
  behavior, hover-change-only dirty.
- E2E PTY: uniform background in all states; click Settings → wizard opens;
  Alt+R → read-only notice; Alt+A → AI-mode on/off; wheel scroll unchanged;
  full-screen app (less) with mouse capture on; no escape-sequence leakage.
