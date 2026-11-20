# 132 — `smoke_split_panel.py`'s `:copy` check fails on a panel-turn mis-setup

- **Type**: test triage + fix (a suite we trust is red)
- **Phase**: Phase 4 — presentation / verification.
- **Severity**: S3 — a rough edge: one trusted check is red; the product's `:copy`
  itself works (see below), but the suite hides that behind a fragile setup.
- **Origin**: `BR-007` (2026-11-17, while verifying cards 106-111) —
  "27 of 30 checks pass; the same three fail on the pre-sprint build".

> **Post-sprint note (2026-11-20).** The `src/app.rs` line references below
> predate the app-extraction sprint (cards 143–152), which split that file into
> `src/app/*.rs`. The code is all still there — grep by symbol name — but the
> `src/app.rs:NNNN` numbers no longer point at it.

## Description

Reproduced in the bug-triage worktree against the 0.21.2 release build, twice:

```
$ python3 scripts/smoke_split_panel.py
… 30 checks, FAILURES   (29 PASS, 1 FAIL)
[FAIL] `:copy` in the panel copies the panel's selection
       payloads 1 -> 1
```

The BR's "three fail" is **stale**: at 0.14.0 three failed, but the panel rework
(cards 106 / 108 / 110) fixed two of them; today only the `:copy` check fails —
deterministically (two identical runs).

**Root cause found** (probe that replays checks 12a-12d):

- The check's setup line `printf 'grid copy target\n'` (sent after the `Esc` at
  the start of 12b) **does not reach the shell** — it is submitted to the
  **panel** as a turn. The probe's panel screen shows `> printf 'grid copy
  target\n'` with `> Reasoning…` and the second stub answer (`PARK-ANSWER-77`)
  streaming into it, and the strip reads `assistant: working… · Esc stops`.
- Because a turn is running, `:copy` is refused by `submit_panel_line`'s guard
  (`if self.turn.is_some() { notice "a turn is already running — wait for it to
  finish"; return }`, src/app.rs:6364) and copies nothing → `payloads 1 -> 1`.
- The trigger is the check-11b step: `Ctrl+Alt+B` (close) → `F12` → `Ctrl+Shift+B`
  → `Ctrl+Alt+B` (reopen). With that step, the probe reproduces the failure
  (`payloads 1 -> 1`); a probe that skips it passes (`:copy` → `payloads 1 -> 2`,
  notice `copied 12 chars · 1 line`). So the close-and-reopen sequence leaves the
  panel owning the keyboard (and, in the runs observed, AI mode on), and the
  `Esc` meant to hand the shell back does not.

So `:copy` is **not** the bug: the failing check is a fragile harness sequence
whose precondition (the setup line is a *shell* command, no turn running) is not
met. The card's first job is to decide whether the focus/AI-mode state after the
panel is closed and reopened is a product bug (then fix the app) or a harness
sequencing bug (then fix the check).

Acceptance criteria:

1. `scripts/smoke_split_panel.py` is green (30/30) and the `:copy` check is not
   racy — it asserts `:copy` with a *known* panel selection and *no* running
   turn.
2. If the close-and-reopen sequence is found to leave the shell unfocused (a
   product bug), that is fixed and covered by its own check; the `:copy` check
   then becomes deterministic.

## Architecture

- `scripts/smoke_split_panel.py` — check 11b (F12 / `Ctrl+Shift+B`, ~555-590),
  the 12a-12d block (~592-675); `payload_count` (284), `press`/`drag`/`release`
  (258-268), `row_of` (270).
- `src/app.rs` — `submit_panel_line` (6363) and its "a turn is already running"
  guard (6364-6371); the panel `Builtin::Copy` arm (6398) → `copy_selection`
  (5685) → `panel_selection_text` (5631); `handle_panel_selection_mouse` (5639);
  `toggle_panel` and the focus handling in the mouse branch (~4497).
- `src/input/mod.rs` — the panel chord / `is_panel_key`.
- DC-077 (panel selection and copy, task 090), DC-078 (the platform chord
  policy), DC-076 (the panel at the prompt), DC-093 (key ownership).

## Requirements

1. Diagnose the 11b interaction: does `Ctrl+Alt+B` → `F12` → `Ctrl+Shift+B` →
   `Ctrl+Alt+B` leave `panel_focus == Panel` and/or toggle AI mode? Trace
   `BASHER_TRACE=1` for the focus/AI transitions across that step.
2. Make the `:copy` check independent of that ambiguity: after reopening the
   panel and posing the question, explicitly return the keyboard to the shell
   (assert the prompt is the shell's, e.g. `PROMPT>` and no `assistant: working`)
   before typing the `printf` setup line, and assert the line reached the grid
   (it did before the rework).
3. Keep the other 29 checks intact, including the OCS 52 drag copy (which
   passes).
4. If step 1 finds a product bug, split it into its own card (the orchestrator
   will number it) rather than folding a product change into a smoke fix.

## Implementation plan

1. Replay 11b-12d under `BASHER_TRACE=1` and read the focus / AI-mode
   transitions; state the answer in the card.
2. Harden 12b's "give the keyboard back" so it is robust after a reopen (assert
   the shell prompt and no running turn before the setup line; re-issue `Esc` or
   click the grid if needed).
3. Re-run `python3 scripts/smoke_split_panel.py` to 30/30; re-run once more to
   confirm determinism.

## Open questions

- Is the post-reopen focus state a real product bug (worth its own card) or a
  harness artefact? The card must answer this before fixing.

## Definition of done

- [x] Code written and run (the suite is green: 30/30, run twice)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bump only if product behaviour changes (a harness-only fix does
      not need one — say so explicitly if so)
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed — harness-only, no version bump)

**The open question is answered: harness artefact, not a product bug.**
`BASHER_TRACE=1` on the exact 11b sequence shows `open_panel` focuses the panel
(by design), `Esc` returns the keyboard (`PanelKeyAction::BackToApp`, now in
`src/app/input.rs`), and AI mode stays **off** (`ai:OFF` in every capture); a
close-and-reopen *without* the unbound keys runs the setup line fine. The real
mechanism is task 107 / DC-092's stale-Enter gate: 11b deliberately sends the
platform's unbound keys (`F12`, `Ctrl+Shift+B`) into the shell, which leaves the
line mirror `Stale`; the old check then sent the setup line and its `Enter` in
one burst, and at a stale Enter Basher reads the line back off the grid *before
the shell has echoed it* — `recovered 0 chars` — so the line was withheld and
`:copy` had nothing to copy.

**Fix (12b only, `scripts/smoke_split_panel.py`):** after the `Esc`, assert the
shell owns the line (`PROMPT>` on screen, no `assistant: working`); send the
setup line *without* `\r`, wait for it on the grid, then send `Enter` separately;
assert again that no turn is running before 12c's `:copy`. All 30 checks keep
their names and meanings — only 12b's precondition is now enforced.

**Verified:** 30 checks / ALL PASSED, twice by the author and twice by the
reviewer, plus `smoke_app_mode.py` 20/20 to show no cross-dependency.

**Spun off as a captured observation, not a card:** with a stale mirror a bursted
line + `Enter` recovers 0–1 chars (`BR-020`); the gate's policy is intentional
and a human typing before `Enter` is unaffected, so it is filed for the owner to
judge rather than carded here.

## References

- `BR-007` (the report), DC-077 (panel copy), DC-078 (chords), DC-076 (the panel
  at the prompt), DC-093 (key ownership).
- `scripts/smoke_split_panel.py` (11b ~555-590, 12a-12d ~592-675),
  `src/app.rs` (`submit_panel_line` 6363, `copy_selection` 5685,
  `panel_selection_text` 5631).
- Card 106 (the panel rework), card 090/DC-077 (the copy), CHANGELOG 0.16.0
  (`smoke_split_panel.py 27/30` — now 29/30).
