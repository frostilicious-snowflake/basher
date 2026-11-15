# 089 — The side panel is the assistant's surface everywhere, and a turn parks into it

- **Type**: feature
- **Phase**: Phase 2 of `plans/086-ai-surfaces-and-terminal-control.md`
- **Origin**: owner request — "Kom ihåg att 'Panel (ctrl+alt+b)' måste synas
  även när inte en helskärmsapp visas. Med det sagt, bara fortsätt med fas 2 och
  fas 5 också." (following the earlier report where `F1` during a running turn
  hid the turn and made it look aborted).

## Description

The panel was app-mode only on purpose (DC-048): `Ctrl+Alt+B` refused at the
shell prompt with a pointer, and its topbar segment existed only while a
full-screen app owned the screen. Meanwhile phase 1 (DC-073) had made a running
turn *visible* as state (a visible stop, `assistant: working… · Esc stops`, the
modal owning the screen) but the turn still disappeared behind the palette.

This card widens DC-048 (DC-076):

1. The `Panel(Ctrl+Alt+B)` topbar segment is **always** in the bar (first in the
   left group, so it is the last survivor of a narrow row).
2. The chord opens/closes the panel at the shell prompt, in AI mode and while a
   turn runs (so a turn can be watched in it); in app mode the app-mode branch
   still owns the keyboard (DC-047).
3. Opening the command palette over a running turn **parks** the turn in the
   panel (opened unfocused, with a notice) instead of letting it vanish.
4. The surface is decided by the panel at the turn's end: with the panel open
   the transcript stays there and is never injected into the shell's PTY; the
   `panel_app` flag preserves DC-048's app-split behaviour exactly.

Acceptance: the item is always visible, the panel works at the prompt, a turn
asked in the panel is answered in the panel, and `F1` during a turn keeps the
transcript on screen.

## Architecture

- `src/app.rs` — `open_panel` (the app-mode gate removed, `panel_app` recorded),
  `collapse_panel` (clears it), `sync_app_mode` (an existing panel becomes the
  app's), `end_turn`'s transcript routing (`panel_open` decides, `panel_app`
  separates the app split), `open_palette` (the one parking site — every palette
  path funnels through it), the key routing (the chord in front of the turn
  branch), `compose_panel_view` (the header names the mode).
- `src/hud/mod.rs` — the unconditional panel segment; `TopbarState::
  app_owns_screen` became unused and was removed (the HUD layout tests were
  rewritten for the new order and widths).
- Decisions: DC-076 (new), amending DC-048 and generalizing DC-073; DC-047 and
  DC-072 unchanged.

## Requirements

1. The panel segment is in the bar with no app anywhere (owner's explicit ask).
2. `Ctrl+Alt+B` toggles the panel at the prompt/in AI mode/during a turn; the
   shell reflows into its (resized) pane.
3. A question asked in the panel is answered *inside* the panel.
4. `F1` during a running turn opens the palette *and* parks the turn in the
   panel; the transcript is visible beside the palette and after it closes.
5. A finished turn with the panel open stays in the panel (one surface).
6. In app mode every prior behaviour is unchanged (DC-047/DC-048/DC-072).

## Implementation plan

1. E2E first: nine new checks in `scripts/smoke_split_panel.py` (a second
   session at the shell prompt) — 7 of 9 fail against the previous build.
2. Lift the gate, record `panel_app`, route `end_turn`, park in `open_palette`.
3. The always-present segment; the HUD tests for the new order/widths.
4. ADR (DC-076), README, CHANGELOG, version bump `0.4.0` → `0.5.0`, smokes.

## Open questions

- The slide animation the owner floated ("flyttas dit med en animation ... Jag
  vet inte") is **not** built: it needs a per-frame interpolated draw path
  between the inline anchor and the panel pane, and the notice plus the panel
  header carry the same information. Revisit only if the move feels abrupt.
- Phase 5 (selection inside the panel/overlay transcripts) is the follow-up.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-076)
- [x] Task card moved to `tasks/done/`

## References

- DC-076 (this change), DC-048 (the original app-mode-only panel), DC-073 (the
  one-surface rule), DC-047 (app mode owns the keyboard), DC-072 (nothing paints
  over an app).
- `scripts/smoke_split_panel.py` (now 24 checks), `smoke_app_mode.py`,
  `plans/086-ai-surfaces-and-terminal-control.md`.
