# 085 — A full-screen app owns its screen; the assistant never paints over it

- **Type**: bugfix
- **Phase**: Phase 2
- **Origin**: owner report — "En gång råkade jag aktivera en 'explain' när hade
  opencode uppe (alltså en helskärmsapp). Och det blev 'bråk' på skärmen om vem
  som renderade. Såg helt kaosigt ut. Jag trodde att vi hade en lösning där
  basher överlät allting åt en app om den var i helskärm. Är det inte så? Vi ska
  förstås INTE någonsin låta bashers AI skriva på skärmen när det finns en
  helskärm (men gärna i panelen som vi har byggt)."

## Description

The keyboard half of "the app owns the screen" was solved long ago (task 057,
DC-047): in app mode every key is the app's, with `Ctrl+Alt+B` as the one
reserved chord. The **painting** half was not, and that is what the owner saw:

1. `compose_overlay` guarded only on `panel_open`, so a running turn's live
   transcript, spinner and streamed answer painted straight over the app's grid.
2. The 127 seam (`on_command_not_found`) had no app-mode guard, so a
   `command not found` line in the app's **own** output started an assistant
   turn — which then painted over the app (the seam's "log line becomes a
   question" failure mode).
3. The 127-line display filter dropped that same line out of the app's screen:
   Basher deleted a line the app had printed.
4. The rolling output capture collected the app's cursor-addressed frames, so a
   later `Ctrl+X` explain would attach a garbled app frame as "the last
   output".
5. The topbar's clickable `AI(A)` segment toggled AI mode in app mode — whose
   `KILL_LINE` write is the **app's input** (Ctrl+U in opencode) and whose
   editor row paints over the app.

The window that makes this easy to hit is the app's *startup*: opencode spends
seconds on capability queries before it sends `ESC[?1049h`, and until then
Basher's keys and surfaces are its own. That is exactly how the owner fired an
explain "while opencode was up".

Acceptance: while a full-screen app owns the screen, nothing the assistant
produces reaches the app's grid, the app's own output is untouched, and the
panel is the AI's surface (the user's "gärna i panelen").

## Architecture

- `src/app.rs` — `App::app_owns_screen` (kept in sync with
  `TerminalState::app_owns_screen()` by `sync_app_mode`), `compose_overlay`,
  `on_command_not_found`, `start_turn_inner`, `activate_topbar_action`,
  `end_turn`'s `turn.pending_app_action`, the PTY drain loop (seam + filter +
  capture).
- `src/ai/filter.rs` (the 127-line filter), `src/ai/seam.rs` (the seam).
- `src/terminal/state.rs` — where the alternate-screen bit comes from.
- Decisions: DC-047 (the app owns the keyboard), DC-048 (the side panel),
  DC-019 (the 127 filter), DC-072 (the new rule).

## Requirements

1. No assistant surface paints while `app_owns_screen`: no transcript,
   spinner, streamed answer, choice or ghost text. Basher's own surfaces
   (topbar, notices, palette, settings, panel) keep working by design.
2. A turn already running when the app takes the screen keeps running and ends
   up in the side panel, with a notice saying where.
3. In app mode the app's output is neither filtered, captured, nor a turn's
   trigger.
4. Assistant requests that need the screen wait for the app to exit (quit) or
   are refused with a notice (settings, AI mode).
5. The keyboard policy is unchanged (DC-047): exactly one chord belongs to
   Basher, everything else is the app's byte for byte.

## Implementation plan

1. E2E first: extend `scripts/smoke_app_mode.py` with a second session that
   proves the holes (the app's own `command not found` line vanishes / starts a
   turn; an explain started in the app's startup window paints over the app),
   and run it against the previous release binary: 5 checks fail.
2. `compose_overlay`: return `None` while `app_owns_screen`, placed after the
   modal branches and before the panel/choice/turn branches.
3. The drain loop: bypass the seam, the 127 filter and the capture in app mode
   (the app's bytes are not the shell's).
4. `on_command_not_found`, `start_turn_inner` (non-panel),
   `activate_topbar_action(ToggleAi)`: refuse in app mode.
5. `end_turn` + `sync_app_mode`: park a quit in `App::deferred_action` and
   apply it when the app exits; refuse settings with a notice; notice a turn
   that was running when the app took the screen.
6. ADR (DC-072), README, CHANGELOG, version bump `0.2.1` → `0.2.2`, smoke runs.

## Open questions

- None outstanding. (Considered and rejected: auto-opening the panel for a
  running turn — it resizes the app's PTY with a `SIGWINCH` unasked; killing a
  running turn — it is answering a question the user asked.)

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-072)
- [x] Task card moved to `tasks/done/`

## References

- DC-072 (this fix), DC-047 (the app owns the keyboard), DC-048 (the side
  panel), DC-019 (the 127 filter), DC-071 (the assistant's `basher` tool).
- `scripts/smoke_app_mode.py` (task 057, extended here),
  `scripts/smoke_split_panel.py` (task 058).
