# 086 — A turn is state: one surface, a visible stop, modals that never hide a gate

- **Type**: bugfix (phase 1 of plan 086)
- **Phase**: Phase 2
- **Origin**: owner report — "Om AI:n har börjat arbeta och funderar över något och
  jag trycker på t ex F1 och får upp menyn, så blir det konstigt med rendering
  och vad som egentligen pågår. När jag tar bort menyn så har AI:n avbrutits."
  Plus: "Om jag trycker Esc … verkar inte funka."

## Description

Opening a modal while the assistant worked left the modal and the turn sharing
the screen, and closing it looked like the assistant had been aborted. Three
real defects underneath (all measured on a PTY, see plan 086):

1. `F1` was a **silent no-op** during a turn (the turn branch is above the F1
   check) while a topbar **click** on `Commands(F1)` opened the palette *over*
   the turn, hiding its transcript.
2. `Esc` set the stop flag, which the agent honoured only between rounds and
   before each tool call — **never inside a streaming round**. A plain answer is
   one round, so `Esc` did nothing at all until the whole answer had arrived.
3. A turn stopped before the answer ended as `Stopped` with **no marker**
   (`error_of(Stopped) == None`), committing a bare head — the "the AI was
   aborted" the owner saw.

Acceptance: the user can always see that the assistant is working and how to
stop it; a stop lands immediately and is visible; a modal never hides a running
turn silently and never hides an approval prompt.

## Architecture

- `src/agent/mod.rs` — the streaming round (`while let Some(event) =
  source.next_event()`): the stop check belongs here, per streamed event.
- `src/app.rs` — `handle_turn_key` (the stop), `compose_overlay` (the transcript
  and the tail line), `commit_transcript`, the key routing around the turn
  branch, `open_palette`/`open_settings`/`activate_topbar_action`,
  `drain_turn_events` (an approval closes the palette), `strip_state`,
  `PanelTurn`.
- `src/hud/strip.rs` — the live-turn segment.
- Decisions: DC-073 (new), DC-060 (Basher's surfaces stay live during a turn),
  DC-047/DC-072 (screen ownership), DC-019 (the transcript tail).

## Requirements

1. `Esc` stops a streaming answer immediately; the partial answer stays and the
   history keeps no half-recorded round (no dangling tool calls).
2. A stopped turn is marked: a dim `> stopped` line, inline and in the panel.
3. The strip carries `assistant: working… · N steps · Esc stops` for the whole
   turn, so a modal cannot make the turn invisible.
4. `F1` (keyboard) and the topbar click agree; the palette may open during a
   turn; the settings pane and the AI-mode toggle refuse with a notice (they
   would hide the turn).
5. An approval always wins: the palette refuses while one is pending, and an
   approval arriving while the palette is open closes it.
6. Hover matches clickability.

## Implementation plan

1. E2E first: write `scripts/smoke_turn_control.py`, run it against the previous
   release binary (5 of 7 checks fail).
2. The agent's per-event stop check (partial answer kept, buffered tool calls
   dropped, `Finished(Stopped)`).
3. `stopped_line` + the committed/overlay/panel markers; `PanelTurn.stopped`.
4. The strip's turn segment (`StripState.turn_steps`).
5. The routing (`F1`/`Alt+S` ahead of the turn branch) and the guards
   (`open_palette`, `open_settings`, `ToggleAi`, the approval closes the
   palette); hover during a turn.
6. Tests, ADR (DC-073), README, CHANGELOG, version `0.2.2` → `0.2.3`, smokes.

## Open questions

- None outstanding for phase 1. Phase 2 (park the running turn in the side
  panel with the slide animation, and make the panel available at the shell
  prompt) is the owner's chosen end state and is tracked in
  `plans/086-ai-surfaces-and-terminal-control.md`.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-073)
- [x] Task card moved to `tasks/done/`

## References

- `plans/086-ai-surfaces-and-terminal-control.md` (the full investigation and
  the phasing: 1 this card, 2 panel parking, 3 terminal control, 4 selection).
- `scripts/smoke_turn_control.py` (new), DC-073, DC-060, DC-072.
