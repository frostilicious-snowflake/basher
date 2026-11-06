# 008 — Full-width topbar: uniform background, clickable items, hotkeys, mouse

- **Type**: feature
- **Phase**: Phase 3 (polish/interaction) per roadmap phases
- **MODEL**: implementation delegated to `swift` (one local instance at a time — never parallel); orchestration/review on the cloud model
- **Origin**: owner request, 2026-11-06 (the topbar has a black background behind the emblems but dark grey elsewhere; owner wants a bar that looks like one bar all the way across, clickable icons, mouse support, and keyboard hotkeys — inspired by opencode and Midnight Commander)

## Description

Turn the top HUD row into a real interactive topbar:

1. **Uniform bar**: the entire top row is painted with one background color
   (today the spans carry `bg(theme::BG)` but empty cells keep the buffer's
   black, so the row looks patchy).
2. **Clickable items**: `Settings`, `AI on/off`, `Read-only` rendered as
   interactive segments. Hover highlights a segment (invert bg/fg); click
   activates. Mouse-wheel scrolling over the terminal area keeps working.
3. **Hotkeys** (Alt+letter scheme, owner decision): `Alt+S` = settings,
   `Alt+A` = AI on/off, `Alt+R` = read-only. The bar shows the hotkey letters
   so the affordance is discoverable.
4. The actions are thin adapters over existing machinery — `:settings`
   builtin (wizard already runs on Basher's own terminal), `:ro` toggle,
   Ctrl+Space AI-mode toggle. No new backend work.

Acceptance criteria:

- The top row is one uniform background from edge to edge, in all states
  (idle, AI turn running, read-only, AI-mode on, not-found modal open).
- Clicking `Settings` opens the wizard; clicking `AI on/off` toggles AI-mode
  (disabled AI shows the existing "AI is not configured" notice instead);
  clicking `Read-only` toggles read-only mode with its existing notice.
- Hovering a clickable segment inverts its colors; moving away restores.
- `Alt+S`/`Alt+A`/`Alt+R` do exactly what their segments do, in all keyboard
  states where the topbar owns the action (see Requirements 4).
- The PTY is never polluted: mouse-report escape sequences never reach the
  shell, and terminal mode changes (mouse capture) are paired setup/teardown.
- All tests + clippy + fmt green; PTY E2E verifies click + hotkey + uniform
  background.

## Architecture

- `src/hud/mod.rs` — `line()` composes spans; `draw()` renders a right-aligned
  `Paragraph` into the 1-row HUD area (`Layout::vertical([Length(1), Min(0)])`
  in `app.rs` `draw()`). Today's spans carry `bg(theme::BG)`; empty cells fall
  back to the buffer default (black) — the patchiness. Fix: paint the row's
  full background first (e.g. `Clear` + a full-area background widget or a
  `Block::default().style(...)` behind the paragraph), then draw spans.
- **No mouse capture is enabled anywhere today** — `input::from_mouse` handles
  `ScrollUp/ScrollDown` wheel events, but `crossterm::event::EnableMouseCapture`
  is never executed, so mouse events never arrive. Mouse support requires:
  `execute!(stdout, EnterAlternateScreen, EnableMouseCapture)` paired with
  `DisableMouseCapture` in EVERY cleanup path (normal exit, shell-exited,
  error paths, wizard modal teardown — study `app.rs` cleanup() and the
  splash/wizard teardown for the "pair every mode change" pattern; the
  type-ahead "doom" fixes are the precedent). Mouse-move events require
  capture mode 1003 or motion mode 1002 — verify which crossterm 0.29 enables
  and whether hover events arrive as `MouseEventKind::Moved`.
- `src/input/mod.rs` — `from_mouse` (wheel only today) gains click/hover
  translation; `from_key` gains the Alt+letter actions. Existing patterns:
  `InputAction::{Quit, Raw, ScrollUp, ScrollDown, None}` — extend with
  topbar actions (e.g. `OpenSettings`, `ToggleAi`, `ToggleReadOnly`) rather
  than routing raw bytes.
- **Click mapping**: the topbar must expose each clickable segment's column
  range so the app can map `MouseEventKind::Down(column, row=0)` → action.
  Compose the bar as positioned segments (a pure `hud::segments(read_only,
  ai_enabled, ...) -> Vec<Segment{label, col_range, action}>` used by both
  the renderer and the click mapper, so they can never drift).
- `src/wizard/mod.rs` `run_modal` — already runs on `app.terminal` without
  terminal re-setup (the `:settings` path proves it); reuse directly.
- `src/app.rs` — new key routing (Alt+letter), mouse routing (click → action,
  hover → dirty repaint), AI-disabled guard for the AI toggle (same notice as
  Ctrl+Space today), and the wizard-open path.
- DC-021 (AI-mode) and DC-020/DC-017 semantics must not regress: the AI toggle
  segment/hotkey behaves exactly like Ctrl+Space (guards against open
  not_found modal and running turn), read-only applies to new turns as today.

## Requirements

1. Every `crossterm` terminal-mode enable/disable is paired in all paths
   (mouse capture is NOT dropped on any exit path, incl. shell-exited and
   wizard aborts).
2. Mouse-report escape sequences must never leak into the PTY or scrollback;
   crossterm parses them as events, not bytes — verify in E2E.
3. Hover repaint must not cause visible latency for typing (the fixes from
   task 007 must not regress; mouse-move events trigger `dirty` only when the
   hover target changes).
4. Hotkeys and segments share one mapping (the `segments()` table) so keys
   and clicks cannot diverge in behavior.
5. AI-disabled builds: the AI segment renders greyed (not clickable, no
   hover) and `Alt+A` shows the "AI is not configured" notice.
6. The bar renders correctly at narrow widths (segments truncate from the
   right; clock/RAM always visible; the click map adapts to what is actually
   rendered).
7. Wheel scrolling keeps working over the terminal area; clicks inside the
   terminal grid area are forwarded to the shell? — NO: clicking in the grid
   area is a no-op in this task (shells don't receive mouse reports; only
   wheel scroll is honored, as today). Scope note: do not implement
   click-to-place-cursor in the shell prompt row.

## Implementation plan

1. **Investigate & fix the uniform background** (small, independent commit):
   full-row background in `hud::draw`; verify against all states.
2. **Mouse capture plumbing**: enable/disable paired with terminal setup/
   teardown in every path; wheel scroll verified unchanged; add a guard test
   that cleanup paths call the teardown (unit-testable via a teardown helper).
3. **Segment model**: `hud::segments()` pure function returning label+range+
   action per segment (Settings, AI, Read-only, plus non-clickable: version,
   RAM, clock, ring); renderer consumes it; unit tests for ranges at narrow
   widths.
4. **Click/hover routing**: extend `from_mouse` (`Down` on HUD row → action,
   `Moved` over HUD row → hover state on App, hover → dirty only on change);
   render hover as inverted colors; E2E PTY test for click → wizard opens.
5. **Alt+letter hotkeys**: extend `from_key` with Alt+S/Alt+A/Alt+R mapped
   through the same segment actions; guard states (turn running, modal open)
   reuse the existing ownership rules; unit tests.
6. **AI toggle semantics**: wire the segment/hotkey to the same code path as
   Ctrl+Space (incl. the KILL_LINE clear on toggle-in and the disabled-AI
   notice); verify no regression of AI-mode E2E.
7. Polish: narrow-width truncation, focus states, CHANGELOG, tokens, PTY smoke
   of the full matrix (idle/AI/read-only/modes × click/hover/hotkeys).

## Open questions

- None blocking — owner decisions already taken (2026-11-06): Alt+letter
  hotkeys; clickable = Settings + AI on/off + Read-only; hover + click.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none needed — owner
  decisions recorded in `plans/008-topbar.md`)
- [x] Task card moved to `tasks/done/`

## References

- DECISIONS.md DC-017 (read-only), DC-018 (input mirror), DC-020 (choice
  flow), DC-021 (AI-mode) — the toggle semantics the segments reuse.
- `plans/007-ai-mode.md` — AI-mode design; task 007 latency fixes must not
  regress (Requirement 3).
- `src/hud/` (badges, clock, ram, ring), `src/input/mod.rs` (`from_mouse`,
  `from_key`), `src/app.rs` (`draw()`, `cleanup()`, Event routing),
  `src/wizard/mod.rs` (`run_modal`).
