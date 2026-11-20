# 131 — `smoke_app_mode.py` fails three checks in the startup explain chain

- **Type**: test triage + fix (a suite we trust is red)
- **Phase**: Phase 4 — presentation / verification.
- **Severity**: S3 — a rough edge: the product's invariant holds, but a trusted
  suite reports red, which costs trust and hides real regressions. (Report
  labelled it S2; triage downgrades it because the app is not misbehaving.)
- **Status**: Done (harness-only — no version bump).
- **Origin**: `BR-006` (2026-11-17, while verifying cards 106-111) —
  "3 of 20 checks fail today; the same three fail on the pre-sprint build
  (0.14.0)".

> **Post-sprint note (2026-11-20).** The `src/app.rs` line references below
> predate the app-extraction sprint (cards 143–152), which split that file into
> `src/app/*.rs`. The code is all still there — grep by symbol name — but the
> `src/app.rs:NNNN` numbers no longer point at it.

## Description

Reproduced in the bug-triage worktree against the 0.21.2 release build:

```
$ python3 scripts/smoke_app_mode.py
… 20 checks, FAILURES   (17 PASS, 3 FAIL)
[FAIL] an explain started in the app's startup window never paints over the app
[FAIL] the deferred answer is in the side panel
[FAIL] closing the panel leaves the app intact and focused
```

All three are the second-session (task 085 / DC-072) checks. **Root cause found
and traced** — none of the three is a product regression, and the invariant the
checks exist to protect ("the assistant never paints over a full-screen app")
still holds:

- The check launches the mock app with a **4.0 s startup delay** and then sends
  `Ctrl+X` inside that window, expecting an explain turn to start
  (`wait_for("Reasoning" in text or "> explain" in text)`).
- But `python3 mock_app.py 4.0` is a **foreground job**. `sync_foreground`
  (src/app.rs:5772) now flips `shell_foreground` to false and the event loop's
  `!app.shell_foreground` branch (src/app.rs:4053) forwards the key
  **byte-for-byte to the program**. `BASHER_TRACE=1` shows exactly this:

  ```
  +    9.706s  foreground: shell_owns_foreground true → false
  +    9.706s  forward: foreground program Char+KeyModifiers(CONTROL) (1 bytes)
  ```

- So no explain starts (`started == false`, 0 LLM calls), and — because `Ctrl+X`
  is **the mock's own exit key** — the app leaves the alternate screen at once,
  so `APP_MARKER` is gone and the two dependent checks ("the deferred answer is
  in the side panel", "closing the panel leaves the app intact and focused")
  fail for the same reason.

This is **DC-083 / task 098 (foreground passthrough)**, which shipped after task
085 wrote the checks. The checks' precondition — that Basher's keys reach the
explain gate during the app's startup window — is no longer true: while a
foreground program owns the tty, every key is the program's (which is the
password rule, DC-083). The CHANGELOG already recorded the drift
(`17/20 — the same failures on the pre-fix build`, 0.16.0 / task 108).

Acceptance criteria:

1. The three checks assert the behaviour that is actually correct today, or set
   up the scenario so an explain *can* start (start the turn before the app takes
   the screen — which the app-mode reading elsewhere already does).
2. No check relies on Basher's keys being live in a foreground program's window.
3. The task-085 invariant is still proven: a turn that is running when a
   full-screen app takes the screen ends up in the panel and never paints over
   the app.

## Architecture

- `scripts/smoke_app_mode.py` — the session-2 block (lines ~370-475): the
  startup-window step at ~428-449, the panel check at ~454-465, the close check
  at ~466-475. `APP_MARKER`/`MOCK_SOURCE` at 64/74.
- `src/app.rs` — `sync_foreground` (5772), the foreground passthrough branch
  (4053-4084), `input::key_ownership` (consulted first, 3910), `tty_owner`
  (5818); `explain_last_output` (9929) and its gates; `input::explain_key_gate`
  (src/input/mod.rs:658).
- `src/terminal/pty.rs` — `shell_owns_foreground` (508) is the signal that now
  fires for the mock.
- DC-083 (foreground passthrough), DC-072 (the app owns the screen), DC-093
  (key ownership precedence), task 085 (the checks), task 108 (the same red).

## Requirements

1. Decide the intended behaviour for the startup window explicitly: DC-083 makes
   it "the program's keys"; task 085 assumed "Basher's keys". Record the answer
   in the card/hand-off.
2. Rebuild the three checks around the correct setup:
   - start a turn **before** `python3 mock_app.py` (e.g. type a prose line at the
     shell, confirm `Reasoning` is on screen), then launch the delayed mock and
     assert it still holds the screen and the transcript left the grid;
   - or, for the startup-window case, assert the *new* truth: `Ctrl+X` in the
     window is forwarded (the mock records `EV:18`) and nothing of Basher's
     paints.
3. Keep the two checks that pass today (the app's own `command not found` line
   survives; the app's output starts no turn) untouched.

## Implementation plan

1. Re-read the session-2 block and split the three failing checks into their
   intent: (i) an explain in the startup window, (ii) the parked answer in the
   panel, (iii) the app intact after the panel closes.
2. Replace the startup-window step with a start-then-launch sequence that
   produces a live turn (`RecordingStub` with `pause_before_done`, as the card
   already does for the park checks) before the mock takes the screen.
3. Update the assertions so (ii) and (iii) depend on that turn, not on the
   forwarded `Ctrl+X`.
4. Re-run `python3 scripts/smoke_app_mode.py` to `20/20`, and re-run
   `smoke_split_panel.py` to confirm no cross-dependency.
5. Note the DC-083 interaction in CHANGELOG and, if it is a rule, a short DC
   refinement.

## Open questions

- Should Basher have *any* key in a foreground program's window (today: only the
  panel chord, `Ctrl+Alt+B`, per DC-083)? The owner reported the original chaos
  as an *accidental* explain while opencode was up; DC-083 already prevents it
  by taking the key away. Recommendation: keep DC-083 and fix the harness.

## Definition of done

- [x] Code written and run (the suite is green: 20/20)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bump only if product behaviour changes (a harness-only fix does
      not need one — say so explicitly if so)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## Implementation notes (landed — harness-only, no version bump)

- Only `scripts/smoke_app_mode.py` changed (+55/−14); no `src/`, no test seam.
- Check 10 is rebuilt as **`a turn running when the app takes the screen never
  paints over it`**: a `pause_before_done=14.0` stub holds the turn open; the mock
  launches with a 7.0 s delay; during that window (a foreground program that owns
  every key, DC-083) the panel is opened — the one Basher chord DC-083 keeps live
  — a prose turn is submitted there, and the panel is closed again *before* the
  app takes the grid. The check asserts `bool(stub2.calls)`, `MOCK-APP-READY` on
  screen, and neither `ANSWER` nor `Reasoning` painted. Checks 11 and 12 and the
  two already-green checks are unchanged; the count stays 20.
- The literal card suggestion (start a shell turn, then launch the mock in the
  *background*) was tried and rejected: with the shell still at its prompt, the
  panel open resizes the PTY, the shell repaints its prompt over the app's
  alternate screen, and `MOCK-APP-READY` is lost — breaking checks 11/12. The
  panel-started-then-closed turn reproduces the product state the invariant is
  about (a turn running with no surface on screen when the app takes the grid,
  exercising the `app_owns_screen → None` path of task 085 / DC-072).
- Teardown now exits the mock with its own `Ctrl+X` before `quit`, so the suite no
  longer stalls on the app-mode focus timeout.
- **DC-083 restated** (the decision the card asked for): a foreground program owns
  the keyboard byte-for-byte; the only Basher key live in that window is the panel
  toggle. DC-083 was **not** weakened to make the harness green.
- Observed, not chased: one intermediate run (under load, other commands running)
  went red on a **session-1** check — the pre-existing, load-dependent timing
  sensitivity this suite has always had; session 1 is untouched by this change.
  Five runs (two by the author, three here) were all 20/20.

## References

- `BR-006` (the report), DC-083 (foreground passthrough — the cause), DC-072
  (the app owns the screen), DC-093 (key ownership precedence).
- `scripts/smoke_app_mode.py` (session 2, ~370-475),
  `src/app.rs` (`sync_foreground` 5772, passthrough 4053),
  `src/terminal/pty.rs` (`shell_owns_foreground` 508).
- Cards 085 (the checks), 098 (DC-083), 108 (the same red already noted),
  CHANGELOG 0.16.0 (`smoke_app_mode.py 17/20`).
