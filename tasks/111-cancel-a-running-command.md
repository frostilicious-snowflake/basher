# 111 — Stop means stop: Esc must cancel the command, not just the thinking

- **Type**: bug + feature (turn cancellation)
- **Phase**: Phase 3 — turn lifecycle and the terminal service.
- **Status**: **Open**.
- **Origin**: owner — *"I can't cancel a turn if the agent is running a command.
  Will this card also fix that issue for me? Like, I can say 'stop the
  command' or something like that? Or at least kill it with an esc or ctrl-c
  as I can interrupt the reasoning."*

## Description

The stop works for the *thinking* and not for the *work*. Concretely:

- `Esc` sets `turn.stop` (`src/app.rs` 7688) and paints nothing else. The agent
  checks the flag **inside the model stream** (task 086/DC-073, `agent/mod.rs`
  692) and **before each tool call** (767) — never *during* one.
- A `run_command` call is a blocking HTTP round trip: `POST /execute?wait=15`
  (`MAX_INLINE_WAIT`) and then a long-poll loop
  (`STATUS_POLL_WAIT = 15` s per poll) until the budget ends — default 30 s,
  **max 300 s**, chosen by the model (`src/tools/open_terminal.rs` 28-38,
  156-182, 380-400).
- Nothing in the stop path talks to the service, so the command **keeps
  running** after the turn eventually ends. Only afterwards does the app say
  `turn stopped — :kill lists anything still running` (app.rs 8103-8114) —
  true, but it arrives up to five minutes late, which reads as "Esc does
  nothing".
- `Ctrl+C` during a turn is worse than useless: `handle_turn_key` ignores it.

So the owner's calibration is exact: the reasoning interrupts, the command does
not. The fix is not a bigger timeout — DC-015 is right that a timeout must
never kill a command — it is an explicit, immediate, visible cancel.

## Architecture

- **Stop flag** — `ActiveTurn.stop: Arc<AtomicBool>`, checked at 692 (mid
  stream), 767 (before each tool), 652 (before the round).
- **Tool execution** — `Tool::execute(args, ctx)`; `run_command` →
  `OpenTerminalApi::execute` → `OpenTerminalClient::execute` (inline POST +
  `poll_to_completion`).
- **The service API already has the verbs**: `DELETE /execute/{id}`
  (`kill_process`, SIGTERM/SIGKILL) and `POST /execute/{id}/input` with
  `\u{3}` (`send_input`); `:kill` already drives them for the *user*
  (`kill_commands`, app.rs 6223-6282, task 087).
- **The missing link is the pid**: today it reaches the app only in the tool's
  final text (`format_outcome`). The agent knows it at the first response —
  it must publish it as an event.
- **Esc is overloaded** — it denies an approval (`classify_approval_key`), and
  a quote/exit choice declines. The cancel must slot into that table, not
  shadow it.
- **The surface** — card 105's running glyph and the strip's turn segment
  (`src/hud/strip.rs` 240, 644) are where "cancellable" becomes visible.

## Design

**One new fact, one new verb.**

- Fact: `AgentEvent::CommandStarted { call_id, process_id, command }`, emitted
  as soon as the inline response carries an id — before any polling. The app
  records it on the turn (`ActiveTurn.running: Vec<RunningCommand>`) and the
  head shows `> ran: cargo build (pid 4821, 12s)` (card 105 animates it).
- Verb: `App` owns a `CancelHandle` for the turn — session id, the pids it
  started, an `AtomicBool`, and the client it needs. `Esc` (or `Ctrl+C`) while
  a command is running: set the flag, then **from the UI thread** issue
  `kill_process(pid, force: false)`; the tool's poll loop checks the flag every
  poll and returns the truthful result. If the process ignores SIGTERM, a
  second `Esc`/`Ctrl+C` (or a 2 s grace) escalates to SIGKILL. Reaction target:
  ≤ 250 ms to the first sign on screen (`stopped: cancelling 'cargo build'…`),
  ≤ 2 s to the process being gone.

**Esc semantics, made explicit** (the table belongs in the card and in the
strip's hint):

| State | `Esc` does |
|---|---|
| approval pending | deny the command (unchanged) |
| choice open (quote/exit) | decline (unchanged) |
| turn running, command running | stop the turn **and** cancel that command |
| turn running, model streaming | stop the turn, keep the partial answer (task 086) |
| turn running, no command (between steps) | stop the turn |

`Ctrl+C` during a turn is the same verb, so terminal muscle memory works; it is
never forwarded to the shell while a turn runs (card 108 owns the
passthrough rules). `:kill` stays the explicit escape for anything left behind.

**The model is told the truth**: a cancelled command yields a tool result like
`stopped by the user: SIGTERM after 3.2s (exit 143). Output so far: …` so the
next round does not blindly retry the same command. And cancel is matched on
the pid — a cancel that arrives after a command finished is a no-op, never a
phantom kill of a later process.

## Requirements

1. `AgentEvent::CommandStarted { call_id, process_id, command }` emitted before
   polling; the head shows the pid and elapsed time of the running command,
   wrapped and animated (cards 105/106).
2. `ActiveTurn.running` tracks every live command of the turn; the app can name
   and kill them without the agent thread's cooperation.
3. `Esc` during a running command: stop the turn **and** cancel the command
   (SIGTERM, escalate to SIGKILL after a grace period of 2 s or on a second
   press), with a visible acknowledgement within 250 ms.
4. `Ctrl+C` during a turn means the same thing, and never reaches the shell
   mid-turn.
5. The Esc table above is implemented exactly; no state loses its current
   meaning (approval deny, choice decline).
6. A cancelled command's tool result is truthful (kind of signal, elapsed time,
   exit status, output so far) and marked stopped, so the model can react
   correctly.
7. No orphans, ever: when a turn ends for any reason, each command it started is
   either finished, killed, or reported by pid and log path in the transcript
   and the notice; `:kill` remains the manual escape.
8. Cancel is pid-matched and idempotent: a late cancel does nothing; a double
   cancel does not kill twice.
9. The 15 s long-poll cannot delay the reaction: the kill is issued by the app
   thread, and the poll loop additionally aborts on the flag between polls.
10. If the terminal service is unreachable, the cancel falls back to the stop
    flag plus a notice naming the pid (the turn still ends promptly).
11. Trace: stop requested → kill issued → outcome, with timings (forensics for
    "I pressed Esc and nothing happened").
12. No setting for the grace period unless the owner asks; the constant lives
    next to `STATUS_POLL_WAIT`.

## Implementation plan

1. Events: add `CommandStarted` to `src/agent/events.rs`, emit it from the
   `run_command` tool path (the tool needs a sink — `ToolContext` gains an
   optional event channel, or the tool returns a `Started` marker before the
   wait; pick the one that keeps `Tool::execute` unchanged).
2. `CancelHandle` in `src/app.rs`: built at turn start with the service client,
   the session id and a shared flag; stored on `ActiveTurn`.
3. `run_command`: publish the id as soon as it exists, then poll with a flag
   check each iteration; on cancel, return the stopped result.
4. App: `Esc`/`Ctrl+C` in `handle_turn_key` (the early-return branch) and in the
   panel's Approval routing (card 108) call `cancel_turn()`: set the flag, kill
   each pid, set the notice, request a repaint.
5. Escalation: a small timer in the main loop (2 s) issuing the SIGKILL for a
   still-listed pid; second press escalates immediately.
6. Head/strip: running pid + elapsed (105), `cancelling…`, and the turn-end
   line (`> stopped: cancelled 'cargo build'`).
7. Truthful tool results + tests with a fake `OpenTerminalApi` that records
   `kill_process` calls (no kill for a finished pid, escalation on the second
   press, result text).
8. PTY smoke: stub a turn that calls `sleep 45`; press `Esc`; assert the
   transcript shows the cancel in ≤ 1 s, the fake service saw the SIGTERM, and
   the turn committed with `> stopped`.
9. Version bump (fix + capability → minor); CHANGELOG Fixed/Added; ADR if the
   Esc table grows a new state (it does: "turn running, command running"), so
   DC-073 is extended rather than contradicted — record it.

## Open questions

- **Does `Esc` kill, or only stop the thinking?** Recommendation: kill. The
  owner's report is exactly that Esc feels broken because the command keeps
  running; a stop that leaves the work running is not a stop. A gentler
  "detach" is `:kill`'s job only if the owner wants it (then: `s`).
- **One press or two?** Recommendation: one press cancels (SIGTERM), a second
  press escalates to SIGKILL; the grace timer does the escalation if the user
  does not.
- **`Ctrl+C` alias?** Recommendation: yes, identical, and never forwarded
  mid-turn (it is the muscle memory the owner named).
- **Should a cancelled turn still commit a transcript?** Yes — `> stopped` with
  the output so far, so the work is not erased (task 086's precedent).
- **Does a queued prompt start after a cancelled turn?** Card 110 decides the
  queue; recommendation: yes, the queue survives and drains, because a cancel
  means "not this", not "nothing".

## Definition of done

- [ ] Running commands are visible with pid and elapsed time before they finish
- [ ] `Esc` and `Ctrl+C` cancel the running command and stop the turn in ≤ 250 ms
- [ ] SIGTERM → SIGKILL escalation with a 2 s grace, idempotent and pid-matched
- [ ] The model receives a truthful "stopped by the user" tool result
- [ ] No orphaned process can outlive a turn silently; `:kill` still works
- [ ] The Esc table is implemented and documented (approval, choices, streaming,
      running command)
- [ ] Trace records the stop → kill → outcome path
- [ ] PTY smoke with a long `sleep` proves the reaction time and the kill
- [ ] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary in CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (minor: a new capability)
- [ ] ADR: DC-073 extended — stop cancels work, not only thinking
- [ ] Task card moved to `tasks/done/`

## References

- `src/agent/mod.rs`: stop checks 652/692/767, `FinishReason::Stopped`, task
  086/DC-073, `AgentEvent` emission; `src/agent/events.rs`.
- `src/tools/open_terminal.rs`: `MAX_INLINE_WAIT` 15, `DEFAULT_WAIT_SECONDS` 30,
  `MAX_WAIT_SECONDS` 300, `STATUS_POLL_WAIT` 15, `execute` 156-182,
  `poll_to_completion` 380, `kill_process` 216, `format_outcome` 569.
- `src/app.rs`: `handle_turn_key` 7666-7720 (Esc sets stop, everything else
  ignored), `resolve_approval` 7723, `kill_commands` 6223, the stopped-turn
  notice 8103-8114, `commit_transcript` 8213, `stopped_line` 1418, panel
  `stopped` 6929.
- `src/hud/strip.rs` 240, 644 (the turn segment is the stop affordance).
- DC-015 (no timeout ever kills a command — a user cancel is not a timeout),
  DC-073 (turn state/stop), DC-084/105 (glyph), DC-108 context via cards
  108/110.
- Cards 105 (running glyph), 108 (gate precedence), 110 (human lane and queue)
  — the `CancelHandle` here is the same handle 110's lease must respect.
