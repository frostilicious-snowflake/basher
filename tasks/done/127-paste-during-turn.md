# 127 — A bracket-paste during a turn lands in the lane, or says it was refused

- **Type**: bugfix (input routing)
- **Phase**: Phase 3 — routing and the turn lifecycle (the human lane is
  task 110 / DC-095).
- **Severity**: S3 — a rough edge: the paste is silently swallowed, which costs
  the user trust and a re-copy, but nothing is corrupted or lost from disk.
- **Origin**: `BR-002` (2026-11-17, during the card 110 review) — "a bracketed
  paste (Ctrl+Shift+V) while a turn is running does nothing at all, and no
  notice explains it. The branch only handles `turn.is_none()`; the human lane
  has no paste path."

## Description

`Event::Paste` (src/app.rs:4391) handles every state **except** a running turn:
an open choice / deferred gate (4392), then `else if app.turn.is_none()` (4402)
covers panel focus, app mode, a foreground program, AI mode and the shell line.
When `app.turn.is_some()` no branch matches, the paste is read from the input
stream and discarded — no text lands anywhere and no notice is shown.

Task 110 (DC-095) added the human lane: a typeable input line (`App::human`,
src/app.rs:3264; `struct HumanLane` at 2586, with `.editor` and `.queue`) that
exists exactly so the owner can type while a turn runs, and `prompt_lane_owns`
(10937) routes keys into it. The paste path never learned about it.

Acceptance criteria:

1. During a turn, a bracketed paste lands in the surface that owns the keyboard
   — the panel's prompt when the panel is focused (`app.panel_editor`), else the
   human lane (`app.human.editor`) — with newlines collapsed to spaces (the
   existing `LineEditor::insert_paste` behaviour).
2. When nothing can accept it (no lane, the panel not focused), the paste is
   refused with a notice. Never silence.
3. No regression in the existing `Event::Paste` paths: choice/deferred gates
   still swallow (task 084/108, DC-093), app mode / a foreground program still
   forward raw bytes, and the shell line still mirrors the paste (task 064).

## Architecture

> **Post-split note (2026-11-28):** `src/app.rs` was split into `src/app/`
> (cards 143–152). Locate symbols by name — the module paths below are current.

- `src/app.rs` — the `Event::Paste` branch (`~:1979`): the gate list
  (`exit_choice` / `go_choice` / `quote_choice` / `approval_deferred`), then
  `app.turn.is_none()` and the panel/editor/lane branches. **There is no
  `app.turn.is_some()` arm — that is the bug.** The turn key path is
  `handle_turn_key` (`src/app/input.rs:210`).
- `src/app/lane.rs` — `HumanLane` (`:99`) and `lane_display` (`:332`); the lane's
  editor (the `App::human` field) is the paste target.
- `src/app/input.rs` — `prompt_lane_owns` (`:1282`) is the key-routing analogue
  of the paste decision.
- `src/input/editor.rs` — `LineEditor::insert_paste` (`:80`) is the shared
  newline-collapse path.
- `src/app.rs` — `App::notice` (the `notice: Option<(String, Instant)>` field,
  `:513`) is the notice mechanism used throughout this branch.
- DC-095 (the human lane), DC-021 (AI mode), DC-083 (a foreground program owns
  the tty), DC-093 (a deferred gate swallows text), DC-047 (app mode).

## Requirements

1. Add a paste arm for `app.turn.is_some()`: panel-focused → panel editor;
   else the lane → `human.editor.insert_paste`; else a notice.
2. Keep the gate branches (choice / deferred / app mode / foreground) ahead of
   it, unchanged — a paste under a gate must still not land anywhere.
3. The decision must be observable in a test that types into the real Paste
   event path (a unit test on the branch, or the existing PTY harness).

## Implementation plan

1. Read the current branch and the lane's API (`HumanLane`, `LineEditor`).
2. Insert the turn arm after the `turn.is_none()` chain (or fold the lane into
   it): `if app.turn.is_some() { … }`.
3. Route: `if app.panel_open && app.panel_focus == PaneFocus::Panel {
   app.panel_editor.insert_paste(&text); } else if lane is available {
   app.human.editor.insert_paste(&text); } else { notice }`.
4. Test: a unit test that flips `turn` on and feeds `Event::Paste`, asserting
   the lane buffer / panel editor holds the collapsed text; a second asserting
   the notice when nothing can accept it.
5. Optional PTY step in `scripts/smoke_human_lane.py` (or the paste coverage in
   `scripts/smoke_interactive.py`) that pastes mid-turn.

## Resolved (2026-11-28)

- **The focused surface wins.** Panel focus present → the panel editor
  (`app.panel_editor`); else the human lane (`app.human.editor`); else a notice.
  This mirrors the key routing in `prompt_lane_owns`.
- **A refused paste carries no text.** The notice is one generic line ("nothing
  can take the paste right now"); the user re-pastes.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected (no `unwrap`)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped (bugfix)
- [x] Task card moved to `tasks/done/`

## Implementation notes (as built, 2026-11-28)

- **One pure policy.** The `Event::Paste` branch is now a single decision,
  `input::paste_target(gates_open, panel_focused, owner, turn_running, ai_mode)`
  → `PasteTarget`, added in `src/input/mod.rs` beside `from_paste` and
  `key_ownership`. It mirrors the key router's precedence: an open gate
  (`Swallowed`), the focused panel (`Panel`), then the tty's owner — an app or a
  foreground program gets raw bytes (`Raw`, no mirror), the shell line gets raw
  bytes + a mirror (`ShellLine`), AI mode its editor (`AiEditor`), and during a
  turn the human lane (`Lane`). The event loop in `src/app.rs` matches on it.
- **The turn target.** During a turn Basher owns the prompt row, so the paste
  lands in `app.human.editor` (task 110). A turn running over a full-screen app
  or a foreground program has no surface that can take the paste, so it is
  **refused with a notice** (`app-nothing-can-take-a-paste-right-now`, en + sv)
  rather than written into a program the user is not interacting with — the
  card's `## Resolved` choice ("else a notice"), and never silent (`BR-002`).
- **No regression.** The gate list is unchanged (exit/go/quote/approval-deferred
  swallow); app mode, a foreground program and the shell line behave exactly as
  before (the tests spell out the whole table).
- **Tests.** `input::tests::the_paste_target_mirrors_the_key_ownership` covers
  every row. `scripts/smoke_human_lane.py` gained session E (`run_session_paste`):
  a bracketed paste (`ESC [ 200 ~ … ESC [ 201 ~`) mid-turn lands in the lane with
  its CRLF collapsed to one space, and never reaches the shell's line — 18/18
  checks pass on Linux (no sidecar needed; the turn is a plain prose ask).
- **Pre-existing, not chased:** `scripts/smoke_interactive.py`'s tab-completion
  check fails on this environment on the clean tree too (the harness runs against
  the real shell, whose completion differs from `PROMPT>`).


## References

- `BR-002` (the report), DC-095 (the human lane), DC-093 (the deferred gate),
  DC-083 (foreground passthrough), DC-021 (AI mode), DC-047 (app mode).
- `src/app.rs` (`Event::Paste` 4391, `HumanLane` 2586, `prompt_lane_owns` 10937).
- Cards 110 (the lane), 108 (the deferred gate), 064 (paste mirroring).
