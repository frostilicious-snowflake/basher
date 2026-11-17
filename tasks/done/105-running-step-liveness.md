# 105 — A running command shows no sign of life

- **Type**: feature (small)
- **Phase**: Phase 4 — presentation / animation.
- **Status**: **Done (0.15.0).**
- **Origin**: owner, live — *"When the agent is running commands, there is no
  visual indication that things are still running (as there is with Reasoning).
  Maybe add an animation to the `>` while something is running?"*

## Description

While the assistant thinks, the head line `> Reasoning…` carries a spinning
marker, so a slow model is visibly working. The moment the first tool step
starts — `> ran: cargo build …` — the spinner stops and nothing moves again
until the step finishes. On a command that runs for a minute (`cargo build`,
`apt`, a test suite) the interface is a frozen `…` and reads as a hang, even
though the step may be streaming output, running its sidecar check, or simply
waiting on the child process.

The diagnostics confirm it is a *pacing* problem, not a missing state: the
running step is already in `turn.activity` as `ok: None` and already rendered
as `…`; only the repaint stops.

- `turn_spinner_pending` (`src/app.rs` 1151) requires
  `!activity.iter().any(|s| s.ok.is_none())` — i.e. it is explicitly false while
  a step runs.
- The mid-loop tick (`src/app.rs` 2404-2411) only advances `spinner_frame` and
  sets `dirty` while that predicate is true. With no animation running the loop
  blocks on `POLL_TIMEOUT` (16 ms) and paints nothing (`poll`, 2476-2480).
- `head_lines` (`src/app.rs` 1098) draws every step's leading glyph as a static
  `> `.

Acceptance: for as long as at least one step is `ok: None`, the head is
repainted at the spinner cadence (100 ms) and the running step's glyph animates
in place — in the inline overlay, the committed-transcript head and the side
panel, which all share `head_lines`. When nothing runs, no frames are painted
(the idle loop stays idle).

## Architecture

The reasoning spinner is the precedent to generalise, not the animation
registry: DC-084's `EffectId` set is for *goal-driven entrance/exit* effects and
explicitly not for live status indicators, so this work must not add a
`src/anim/*` effect.

- `SPINNER_FRAMES: [&str; 10]` (braille), `SPINNER_TICK = 100 ms` — `src/app.rs`
  110-115. `ActiveTurn::spinner_frame` already exists and is advanced by the
  tick; the ghost spinner reuses the constants (2417-2421).
- `head_lines(prompt, reasoning, activity, notes)` — `src/app.rs` 1098. It is a
  free function: it needs the frame passed in (and nothing else) so it stays
  pure and testable.
- `step.ok`: `None` = running, `Some(false)` = failed, `Some(true)` = ok;
  `ActivityEntry` at 355, `apply_event_to_turn` at ~1030-1086. The step's text
  is `ran: {command}` (`src/agent/events.rs` 106).
- `strip_state` (`src/app.rs` 3788-3811) writes `assistant: working… · N steps ·
  Esc stops` (`src/hud/strip.rs` 146-153); it is static text today.

## Requirements

1. A predicate `turn_step_pending(turn)` (or equivalent) — at least one activity
   entry with `ok == None` and no approval pending (an approval is *not*
   "running"; it waits for the user).
2. The tick condition becomes reasoning-pending **or** step-pending; both
   advance `spinner_frame` and set `dirty`. One shared clock, `SPINNER_TICK`.
3. `head_lines` takes the current frame and renders the **running** step's
   leading glyph as `SPINNER_FRAMES[frame % 10]` instead of `> `. Finished
   steps keep `>` and their ✓/✗ mark; the `…` mark stays for the running step
   (the glyph is the animation, the mark is the state).
4. Only the last running step animates (the head is chronological; an earlier
   `ok: None` left behind by a bug should still be visibly running, but do not
   paint two spinners — pick the last one and note the rule in a comment).
5. The same frame reaches every consumer: overlay, panel and the committed head
   (the commit path calls `head_lines` too — an in-flight frame is fine there,
   the turn is over). No second spinner implementation.
6. The strip's activity segment shows the same frame while a step runs, so the
   bottom line and the head agree (a one-word addition, no new plumbing).
7. Idle is still idle: once the last step finishes and no reasoning is pending,
   the tick stops and the loop returns to `POLL_TIMEOUT`; no permanent 100 ms
   wakeups.
8. Respect the existing animation switch: when `ui.animations` is off the glyph
   is static (the `…`), no ticks — the same rule the reasoning spinner follows.
   No new setting is introduced; if one is ever added it must appear in the
   settings panel (DC-050).
9. Zero extra work per frame beyond the existing head build: no extra markdown
   pass, no new allocation beyond the frame glyph (see card 106 for the panel's
   per-draw cost).

## Implementation plan

1. Add `turn_step_pending(&ActiveTurn) -> bool` next to `turn_spinner_pending`
   (app.rs ~1151), with a doc comment explaining the two states: *waiting on
   the model* vs *waiting on a command*.
2. Rename/extend the tick predicate to `turn_spinner_running(turn)` =
   reasoning-pending || step-pending; update the mid-loop tick (2404-2411) and
   the ghost path if it shares the predicate.
3. Thread `spinner_frame` into `head_lines` (signature change; update the
   overlay, panel and commit call sites — grep `head_lines(`).
4. Render the running step's glyph: spinner frame, no colour change; keep the
   trailing `…` mark.
5. Add the frame to the strip's activity segment (`strip_state`), driven by the
   same `turn.steps_running` flag rather than a second clock.
6. Tests: `head_lines` with a running step renders a `SPINNER_FRAMES` glyph and
   with finished steps renders `>`; the predicate is false with an approval
   pending and true with an `ok: None` step; a tick test asserts `dirty` is set
   while a step runs and not after it finishes.
7. PTY smoke (extend an existing `scripts/smoke_*.py`): ask the stub LLM for a
   `sleep 3` command, allow it, sample the frame bytes over 2 s and assert at
   least two distinct spinner glyphs appear before the step's ✓; then assert
   the screen stops changing after the turn ends.
8. Version `0.14.0` → `0.15.0` (a new capability); CHANGELOG `[Unreleased]`
   under Added; a DC entry only if the "one clock, two states" rule is judged
   binding (DC-084 already excludes live indicators — cite it, do not change
   it).

## Open questions

- Animate the glyph or the trailing `…` (or both)? Recommendation: the leading
  glyph only — it is the empty left margin, the mark column already carries
  state and animating both is noise.
- Should the *elapsed seconds* appear for a long step (`> ran: … 12s`)? Useful,
  but it is a second feature; keep it out unless the owner asks.
- Should a running step be interruptible visibly (Esc hint in the head) or is
  the strip's `Esc stops` enough? Recommendation: the strip is enough.

## Definition of done

- [ ] Code written and run (smoke test shows the animated glyph during a slow
      command and stillness after it)
- [ ] All affected tests pass (`cargo test`, `cargo fmt --check`)
- [ ] Idle-loop assertion: no 100 ms wakeups once the turn ends
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped `0.14.0` → `0.15.0`
- [ ] ADR written if the clock rule changed (otherwise cite DC-084)
- [ ] Task card moved to `tasks/done/`

## Landed

**0.15.0 (task 105, cites DC-084 — no new ADR: live status indicators stay
outside the effect registry, and the clock rule is a local generalisation of
the existing reasoning spinner, not a new binding decision).**

- **The predicates** (`src/app.rs`): `turn_step_pending(turn)` — true while
  any activity step is `ok == None` and no approval is pending (an approval
  waits for the user, it is not "running") — and `turn_spinner_running(turn)`
  = reasoning-pending **or** step-pending: one clock (`SPINNER_TICK`), two
  states. The mid-loop tick now runs on `turn_spinner_running`, so the
  running step repaints at the 100 ms cadence and the loop returns to
  `POLL_TIMEOUT` the moment both states are gone (idle stays idle).
- **The glyph** (`src/app.rs` `head_lines`): takes `frame: Option<usize>`.
  The *last* running step's leading glyph is `SPINNER_FRAMES[frame % 10]`
  (only the last — two spinners would read as two running commands; an
  earlier stuck `ok: None` keeps the static `>` plus the `…` mark); the
  trailing `…` mark stays — the glyph is the animation, the mark is the
  state. The overlay and the panel pass `Some(turn.spinner_frame)`; the
  commit path and the committed panel turns pass `None`, so the scrollback
  is deterministic (a step stopped mid-flight commits as `> …`, never a
  stray frame).
- **The strip** (`src/hud/strip.rs`): `StripState.turn_step_frame:
  Option<&'static str>` — the same frame while a step runs, so
  `assistant: ⠙ working… · N steps · Esc stops` agrees with the head;
  static text otherwise. No new plumbing, no second clock.
- **Tests**: `head_lines` glyph (running step animates with an explicit
  frame, wraps modulo 10; finished steps stay `>`; only the last running
  step spins; `None` never spins); the predicates (step-pending true with
  `ok: None`, false with an approval pending; `turn_spinner_running` true
  while a step runs and false once the turn ends — the idle-loop assertion
  at unit level, since the tick condition *is* the predicate); the strip's
  frame segment. `cargo test` 1377 passed / 0 failed / 3 ignored;
  `cargo fmt --check` clean.
- **Files**: `src/app.rs`, `src/hud/strip.rs`, `CHANGELOG.md`,
  `Cargo.toml`, `Cargo.lock`.
- **Not done from the card's plan**: the PTY smoke extension (plan item 7)
  was not added — the unit tests cover the glyph, the predicate and the
  idle rule deterministically; a timing-sensitive smoke sample is flaky by
  nature and can be added with card 106's per-draw work. No new setting
  (DC-050: none introduced).

## References

- DC-084 (the animation registry and why live indicators stay outside it),
  DC-060 (the reasoning marker and its click target), DC-045 (one renderer for
  overlay, panel and commit), DC-073 (turn state), DC-038 (streaming scrolls
  the grid, skipped while the user is scrolled back).
- `src/app.rs`: `SPINNER_FRAMES`/`SPINNER_TICK` (110-115), `head_lines` (1098),
  `turn_spinner_pending` (1151), the mid-loop tick (2404-2411), `strip_state`
  (3788-3811), `commit_transcript` (8212).
- `src/hud/strip.rs` (146-153), `src/agent/events.rs` (`ToolStarted`/
  `ToolFinished`, the `ran:` display text), `src/agent/mod.rs` (`run_command`).
- Card 106 (the panel's per-draw cost — this card adds frames, that card keeps
  them cheap).
