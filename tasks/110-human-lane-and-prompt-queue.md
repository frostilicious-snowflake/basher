# 110 — Work while the agent works: a human lane and a prompt queue

- **Type**: feature (turn model + input routing)
- **Phase**: Phase 3 — routing, with the turn lifecycle.
- **Status**: **Open**.
- **Origin**: owner — *"when the AI agent runs a command, i'm locked out of the
  terminal, meaning I can't type anything. Is there any reasonable way to let
  the agent to run commands in the background, so that the user can keep in
  running commands or adding new prompts (in queue or otherwise)?"*

## Description

The lockout is not a resource conflict — it is a UI policy, and the one thing
the design already got right is the *execution* side:

- The agent's `run_command` never types into the user's shell. It is an HTTP
  tool against the Open Terminal sidecar (`src/tools/open_terminal.rs` 595-680):
  a child process in the conversation's cwd, with `wait_seconds` (default 30,
  max 300), a log path, a process id, and `list_commands` / `read_file` /
  `send_input` / `kill_command` for whatever outlives the wait. A long build
  already returns `status: running` and stops blocking the turn.
- So during a turn the user's shell sits **idle at its prompt**, and the very
  next branch in the key loop (`src/app.rs` 2620-2660, `turn.is_some()` →
  `handle_turn_key`, 7666) throws away every key except `Tab` (expand the
  reasoning) and `Esc` (stop). No notice, no buffer, no queue: typed text
  vanishes silently. That is the whole "lockout".

Why the fix is not a one-liner. Three concrete hazards make "just let the keys
through" unsafe:

1. **The commit paints over the prompt row.** `commit_transcript` (8213-8295)
   computes the cursor row, moves up `rows_to_erase_above`, emits
   `\r\x1b[J` (erase to end of screen) and then a bare `b"\n"` to make bash
   print a fresh prompt. If the user has a half-typed line at that row, the
   erase destroys it and the newline submits it.
2. **The mirror cannot see those keys.** `LineWatcher` (src/input/builtins.rs)
   is fed only in the shell branch; keys taken by `handle_turn_key` never reach
   it, so after the turn the shell's line and the mirror's idea of it diverge —
   the exact class of bug card 107 fixes from the other side.
3. **Two writers on one working tree.** The agent's sidecar commands and the
   user's shell commands are different processes; they do not collide on the
   terminal, but they do collide on files, the git index and ports. Ordering
   must be a decision, not a race.

The `run_command` context also snapshots `cwd` at turn start, so a `cd` typed
mid-turn would not move the agent's next command — predictable, but it must be
visible.

## Architecture

- **Turn state** — `App.turn: Option<ActiveTurn>` (src/app.rs), `turn.stop`
  (Esc), `turn.approval_pending`, `turn.activity`, `turn.notes`,
  `turn.compaction`; `commit_transcript` at turn end.
- **The key loop** — order at 2507-2665: `app_owns_screen` → `!shell_foreground`
  → … → `turn.is_some()` → shell path. During a turn an **idle** shell never
  reaches the shell path.
- **The shell path** — `watcher.observe` → `take_submitted_line` → `intent::route`
  → execute (card 107 reworks the confidence half; card 108 the gate half).
- **Execution** — sidecar tools (`run_command`, `kill_command`, `send_input`,
  `list_commands`), `OpenTerminalApi`, `format_outcome` (status `running` when
  the wait expires), journal `record_ai` (origin `ai`), `take_snapshot`.
- **The overlay** — the live transcript is drawn at the prompt row every frame
  (DC-019), re-anchored from the grid (`cursor_viewport_row`,
  `rows_to_erase_above`); shell output that arrives mid-turn moves the cursor
  and therefore the overlay.
- **The precedent for a Basher-owned buffer** — the panel prompt
  (`panel_input_line`), the compaction steering prompt (`handle_compact_key`),
  the palette: all take keys and draw their own line, writing nothing to the
  PTY until commit.
- **The strip** — `assistant: working… · N steps · Esc stops` (src/hud/strip.rs
  146-172) is the natural home for `N queued` and `waiting for you`.

## Design

**Two lanes, one shell.** The agent's lane stays as it is (sidecar, out of
band). The human lane is a Basher-owned buffer — *not* raw keystrokes into
bash — because bash's line discipline and the commit paint cannot share a row
safely (hazards 1 and 2). The lane is painted in the head, under the prompt:

```
> install the toolchain and make the build pass
> you: git status▌
```

- `Enter` in the human lane routes with the same `intent::route` as always:
  - **shell command** → write `KILL_LINE` (the lane never put bytes in the
    shell, so this is a no-op that guarantees an empty line) + the line +
    `\n`; journal it as `human`; push it to the shell log. It runs *now*, which
    is the point.
  - **assistant intent** → pushed onto the queue, not started: one turn at a
    time is a property of the conversation and the overlay, not a resource
    limit, and pre-empting a running turn would corrupt both.
- The queue is visible (`working… · 1 queued`), inspectable in the head
  (`> queued: …`), and drains FIFO at commit. A stop, a denial or an error
  keeps it and offers it (`2 queued — Enter runs the next, Esc drops`).
- **Step lease.** Before the agent's `run_command` executes, it takes a lease
  that a human shell command holds until the shell is back at its prompt
  (`shell_owns_foreground`). The agent waits (`waiting for your command…` in
  the strip) instead of racing the same tree. The lease expires if the human's
  command never returns, so a stuck `sudo` cannot wedge the turn. The lease
  covers the **user's** command only: `Esc` cancels the agent's own command
  (card 111) and must never kill the line the user is running.
- **Approval and the lane coexist.** A pending approval stays the only key
  consumer for `y/n/d/a`; `Enter` in the lane submits the lane and never
  answers the gate; the strip says `approval waiting — y/n` so the two prompts
  cannot be confused.
- **Commit safety.** With the lane owning the text, the shell's line is always
  empty at commit, so `\r\x1b[J` and the trailing `\n` are exactly as safe as
  today. Add a `debug_assert!(mirror_line_is_empty())` at the commit and, in
  release, skip the newline if the mirror is non-empty (defence in depth).
- **What does not change**: one conversation, one turn, one shell; no parallel
  turns, no second PTY, no `&`-in-the-user's-shell. Queued prompts run in
  order after the current turn ends.

## Requirements

1. While a turn runs, typing opens the human lane and is echoed by Basher; no
   keystroke reaches the PTY while the lane is being edited.
2. `Enter` in the lane routes through `intent::route` with the live
   `Context { ai_enabled, after_ai }`; a shell command runs immediately and is
   journaled as `human`; an assistant line is queued, capped at
   `QUEUE_MAX = 5` with a notice when full.
3. The queue is visible (strip count + head list), drains FIFO after the
   current turn commits, survives stop/deny/error, and can be dropped
   explicitly (`Esc` on the offer, or a documented key).
4. A shell command typed in the lane holds a lease; the agent's next
   `run_command` waits for it (bounded, with a strip message) instead of
   running concurrently.
5. The pending approval keeps priority for `y/n/d/a`; lane `Enter` never
   resolves it; the strip disambiguates.
6. `Esc` still stops the turn (and, per card 111, cancels the agent's running
   command); the queue is not lost. `Tab` still expands the reasoning when the
   lane is empty.
7. The commit is byte-identical to today whenever the lane is empty; with a
   non-empty lane nothing is erased, neither on screen nor in the shell line.
8. A human command's output arriving mid-turn keeps the overlay anchored to the
   live cursor and does not corrupt the commit (the `cursor_viewport_row` /
   `rows_to_erase_above` path must be re-derived, not assumed).
9. The head composer renders the lane (wrapping per card 106) and the queue in
   both the overlay and the panel; no ellipsis on the user's own text.
10. Trace + journal: lane submissions are traced (length and class, not text)
    and journaled like any human line; the queue drain is traced.
11. If the queue cap or the lease timeout become settings, they obey DC-050.

## Implementation plan

1. `HumanLane { buffer, cursor, queue: VecDeque<QueuedLine> }` on `App`; key
   handling in the `turn.is_some()` branch (`handle_turn_key`) that currently
   returns early for anything but `Tab`/`Esc`/approval keys. Reuse the existing
   editor key model (the panel editor's is the closest).
2. Draw: extend `head_lines`'s caller (or the head builder) with the lane and
   the queue; the panel path gets it from the same composer.
3. Submit path: a function shared with the shell path for "run this line now"
   (kills the line, writes it, journals, pushes the log, sets `last_was_ai`),
   so the two entry points cannot drift.
4. Queue: push/drain/peek, drained where today a new turn would start
   (`start_turn`), with a guard that a drained line does not pre-empt an
   approval.
5. Lease: an `App`-owned `AtomicBool`/`Mutex` plus the prompt-return poll
   (`shell_owns_foreground`); `ToolContext` carries a handle the sidecar tool
   checks before `execute` (bounded wait, trace on timeout).
6. Commit guard: assert/skip on a non-empty mirror line; a unit test for the
   assembly with a lane present.
7. Strip: `N queued`, `waiting for your command`, `approval waiting`.
8. Tests: lane editing and routing (shell vs AI), queue order and cap, drain
   after commit, survival across stop, lease blocking, approval disambiguation,
   commit byte-equality with an empty lane, overlay anchor with mid-turn output.
9. PTY smoke: stub a turn that waits on a slow tool; type `ls⏎` (output
   appears, lease held), then `now explain that⏎` (queued), then finish the
   turn and assert the queued prompt starts and the transcript is intact.
10. Version bump for a new capability; CHANGELOG Added; ADR required (the
    turn model gains a second input lane and a lease — a decision, not a
    detail).

## Open questions

- **Should a human shell command *pause* the agent's turn, or only the next
  `run_command`?** Recommendation: only the command call (the lease), not the
  model call — a human typing must not freeze the LLM stream. A stronger
  "pause after this step" (`s` or `Ctrl+.`) could be a follow-up.
- **Should the lane accept shell commands at all mid-turn, or only queue
  prompts?** Recommendation: yes — running a `git status` while the agent works
  is the most-requested form of "not locked out", and the lease makes it safe.
- **Does the lane need bash completion/history?** No. It is a Basher buffer;
  completion would mean writing bytes into the shell, which is exactly the
  hazard. `↑/↓` can walk Basher's own queue and recent human lines instead.
- **Should queued AI lines be reorderable?** Not in v1; FIFO with a drop.

## Definition of done

- [ ] Typing during a turn never vanishes: a visible human lane accepts text
- [ ] `Enter` runs shell commands immediately (journaled) or queues AI prompts
- [ ] Queue visible, capped, drained in order, survives stop/deny/error
- [ ] Step lease prevents agent/human command races, bounded and traced
- [ ] Approval keys stay unambiguous next to the lane
- [ ] Commit is unchanged when the lane is empty; never erases lane text
- [ ] Overlay stays anchored when shell output arrives mid-turn
- [ ] Head/panel render the lane and queue (per card 106's wrapping rules)
- [ ] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary in CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (feature → minor)
- [ ] ADR: the two-lane turn model and the step lease
- [ ] Task card moved to `tasks/done/`

## References

- `src/app.rs`: `handle_turn_key` 7666 (the silent swallow), key order
  2507-2665, `commit_transcript` 8213 (erase + newline), `start_turn`,
  `head_lines` 1098, `ActivityEntry` 355, `toggle_afk` 8383 (session flag
  precedent), `strip_state` 3788.
- `src/input/builtins.rs` (`LineWatcher`), `src/input/intent.rs` (`route`,
  `Context`), `src/tools/open_terminal.rs` 595-680 (`run_command`,
  `format_outcome`, `MAX_WAIT_SECONDS`), `src/hud/strip.rs` 146-172.
- DC-019 (overlay pinned at the prompt), DC-038 (streaming skipped while
  scrolled back), DC-073 (turn state/stop), DC-080 (`after_ai`), DC-083
  (foreground passthrough), DC-024 (journal snapshots), DC-050 (settings
  parity).
- Cards 105 (liveness), 106 (panel/head rendering), 107 (unmirrored lines),
  108 (gate precedence), 109 (go mode) — same session.
