# 126 — Reminders: something time-based that surfaces itself

- **Type**: research (a design card; the implementation is a follow-on card)
- **Phase**: Phase 3 — tool integration (DC-005's registry for the assistant
  half) plus a new surface (DC-019/DC-076's delivery half) and a new store
  (DC-024/DC-027/DC-049's journal-adjacent shape).
- **Status**: **Scoped — no implementation.** The recommendation is a staged
  hybrid; three owner answers gate the code (see *Open questions*).
- **Origin**: owner request, 2026-11-18 — *"Reminders. This could work in
  various ways, but it would be nifty if basher could pop-up something in the
  panel or in the terminal, either a completely native solution (only inside
  basher) or if it could accept - I don't know - flags or something while it's
  running (sort of like using wall or \a). I want you to investigate a path
  forward for this."* The owner's own examples: *"remind me in 20 minutes to
  check the build"*, *"remind me at 15:00 to commit"*, *"remind me when this
  command finishes"*.

## Description

Make Basher able to hold a reminder — a **time (or an event) plus a short text
plus a lifecycle** — and **surface it by itself when it comes due**: a line in
the transcript at the prompt, a persistent item in the topbar, and a line in
the AI side panel when it is open. Setting one should work two ways, and both
matter:

1. **In prose, to the assistant** — *"remind me in 20 minutes to check the
   build"* is not a command, so DC-044 already routes it to the model; the
   feature is broken without a `remind` **tool**.
2. **By hand, at the prompt** — a `:remind` built-in (DC-011) for the human
   path, with `:reminders` to list, dismiss and snooze.

The owner explicitly contrasts a fully native mechanism with an **external
trigger while Basher runs** ("flags or something … sort of like using `wall` or
`\a`"). That contrast is the investigation's centre of gravity, and the answer
turns out to be more interesting than either horn (see *Options*): the store
file **is** the external trigger, and `\a` is a delivery detail, not a
primitive.

## Problem / why

Basher has two durable stores that look adjacent and are both wrong for this
(verified this session):

- **`notes.jsonl`** (DC-049, `src/notes.rs`) holds *model-written facts with
  scoped visibility*, injected into the system prompt as a bounded index. A
  note has no clock, no lifecycle and no "the user must see this now" — it is a
  truth the model reads later. A reminder is the opposite: **it is addressed to
  the human, it has a moment, and it must interrupt.**
- **`journal/commands.jsonl`** (DC-024, `src/journal/mod.rs`) records *executed
  command lines* (`Record { ts, session, cwd, line, author, tracked, … }`) and
  is **pruned at startup** by age and size (14 days / 200 MB). Retention would
  silently delete a reminder, and DC-027 already establishes that the journal's
  pruning is memory-blind by contract — a second file is the only honest home.
- The **notice** (`src/app.rs`: `notice: Option<(String, Instant)>`,
  `NOTICE_DURATION = 1500 ms`) is one line, one at a time, self-erasing. It is a
  good *flash* and a terrible *reminder*: it cannot be acknowledged, cannot
  survive a turn, and vanishes whether or not it was read.
- Nothing in Basher is **time-driven** today. The only clock-shaped things are
  the 1 s HUD tick (`HUD_TICK`) and the 16 ms loop tick; both are liveness
  pacing, not a schedule.

So the gap is precise: **Basher can remember facts and record history, but it
cannot hold a promise to the user about a moment in the future.** And the
assistant, which is where a prose reminder lands, has no way to make one.

## Options, honestly weighed

### (a) A fully native reminder store + scheduler

A `reminders.jsonl` beside `notes.jsonl`; a due-check in the event loop; a
`:remind` built-in; a `remind` tool; the due reminder painted by Basher's own
surfaces.

- **How it fits.** Exactly the house shape: a JSONL store with the notes
  store's contract (append-only, last-record-wins, torn-line tolerant,
  `append_record`, compaction past a record threshold — `src/notes.rs`), a
  built-in in `Builtin` + `palette::ENTRIES` + both FTL catalogues, a tool in
  `build_default_registry` (`src/tools/mod.rs:272`) with the "app owns the
  write" rule (card 095/113), and delivery through surfaces that already exist
  (`compose_overlay`/`commit_transcript`, `hud::strip`, `compose_panel_view`).
- **Scheduling costs nothing new.** The event loop already ticks: `POLL_TIMEOUT
  = 16 ms` is explicitly "purely the periodic-tick fallback (HUD, spinner,
  notice)" (DC-051), and the loop wakes at least that often when idle (faster
  while an animation runs, `ANIM_FRAME`). A due-check is an `O(1)` comparison
  against the nearest deadline at the top of the pass — **no timer thread, no
  new wake producer, no `libc` call.** DC-051 notes the `liveness` seam is "the
  natural home for any future producer that must wake the loop"; that producer
  is *not needed* here, which is the strongest argument for this option.
- **Cost.** One module (`src/reminders.rs`), one store file, one built-in
  family, one tool, one settings row, i18n keys, a smoke harness. All
  precedented; nothing here is new machinery.
- **What it breaks.** Nothing. The only interaction risk is *where* the text is
  painted, which is a real problem with a known answer (see *Interaction
  design*).
- **How it fails.** Basher is not running → nothing fires. That is the honest
  hole in every in-app design, and it is the reason the owner reached for
  `wall`. It is also the smallest failure: a missed reminder is *late*, not
  lost, if the store is durable and the next launch surfaces it.

### (b) An external trigger while Basher is running

The owner's `wall`-flavoured ask: `basher remind …` from another terminal, a
script, a Makefile or a cron job, landing in the instance that is already on
screen.

Two forms, and they cost wildly different amounts:

**b1 — a control channel (a socket).** Basher would bind a loopback port (or a
unix socket) and `basher remind` would connect and post.

- **Verified cost:** Basher has **no inbound IPC of any kind today** — a repo
  grep finds no `UnixListener`/`UnixStream`, no pid file and no single-instance
  lock; the only listeners are the sidecars Basher *starts*
  (`src/sidecar/mod.rs:432` binds `127.0.0.1:0`, DC-014's random 64-hex API
  key). So this would be the app's **first inbound surface**, with:
  - a **trust problem**: any local process could post text that Basher paints.
    If reminders are ever fed to the model (even a `list` action), that is a
    local **prompt-injection** channel. It needs a token file (the DC-014
    pattern) at minimum.
  - a **"which instance?" problem**: Basher is not single-instance-aware, so
    "the running Basher" is ambiguous when two are open.
  - a **portability seam** (DC-025): unix sockets are tier 1/2, Windows needs a
    named pipe or loopback TCP.
- **Verdict:** a lot of new, permanent surface for the *smaller* half of the
  value. Deferred, not rejected (see the recommendation).

**b2 — the store file *is* the IPC.** `basher remind "…"` is a second process
that **appends to the same `reminders.jsonl`**; a running Basher notices the
file changed and fires.

- **How it fits.** It reuses the append contract the notes/journal/memory
  stores already have (append-only JSONL, atomic appends), so there is no new
  protocol and no new trust surface beyond "the user ran their own binary" — the
  same trust Basher already extends to `write_file` and to the user's own shell.
- **Cost.** A stat/mtime check on the 1 s HUD tick (the tick exists:
  `if app.last_hud.elapsed() >= HUD_TICK`), plus a re-read of the tail. Cheap
  and testable without a PTY.
- **What it breaks.** Two writers on one file: the app's own writes and the
  CLI's must both be single `write_all` calls of one line (the notes store's
  rule), and the CLI must not rewrite/compact while the app holds an index —
  the honest v1 rule is **append-only from the CLI; compaction is the app's
  alone.**
- **How it fails.** An externally added reminder that is *already* past due
  fires at the next tick (correct, and worth a test). Two instances both fire
  it (an accepted, documented duplicate: the reminder is the user's, and both
  Bashers are theirs).

### (c) A hybrid (recommended — staged)

v1 = **(a) with (b2) as the external door**: one store, one due-check, one set
of surfaces, and `basher remind …` as a thin CLI that appends to the same file.
The socket (b1) stays on the table as a v2 *only* if a use case appears that a
file cannot serve — the one real candidate is a **reply path** (the CLI asking
the running instance a question, e.g. "list what is due"), which is a different
feature from "set a reminder".

This is the option that answers the owner's actual sentence — *"flags or
something while it's running"* — without inventing an IPC layer, and it keeps
the whole thing testable in the existing PTY harnesses.

### (d) `\a` / BEL / "like `wall`"

The owner named it explicitly, so it deserves a real answer rather than a
shrug. Three findings, all verified:

- **Basher already sees BEL and throws it away.** `TerminalState` builds
  `alacritty_terminal::Term` with `VoidListener` (`src/terminal/state.rs:54`).
  In `alacritty_terminal` 0.26 the state machine emits `Event::Bell` when it
  parses `0x07` (`term/mod.rs:1438-1439`), and `EventListener` has exactly one
  method, `send_event` (`event.rs:103-105`). So capturing a shell's `\a` is a
  listener swap — **and today it produces no beep at all**, because the byte is
  consumed by the state machine and Basher repaints the grid; the host terminal
  never sees the raw `0x07`.
- **But BEL carries no content and no time.** It is a *delivery* mechanism
  ("beep now"), not a *scheduling* one. `remind me in 20 minutes` still needs
  something to own the 20 minutes and the text; BEL cannot be that something.
  So `\a` is not an alternative to (a) — it is, at best, one optional extra
  signal *on top of* (a). (It is also not a free input key: `0x07` typed at the
  prompt is `Ctrl+G`, which readline binds.)
- **"Like `wall`" is the wrong model for a full-screen app.** `wall` writes
  into other users' ttys; Basher is per-user, and it **owns the alternate
  screen** and repaints every frame. An out-of-band write to Basher's tty from
  another process would be overwritten by the next frame (or garble it) — the
  same class of defect DC-047/DC-072 were written to end. The correct model is
  *write into Basher's state and let Basher paint it*, which is what (a)/(b2)
  do. (Windows also has no `wall`.)

**Verdict on (d):** rejected as a primitive; accepted as an optional *audible
cue* on the due path. And it must never be the only signal — a bell is
host-dependent (beep vs flash vs nothing), often disabled, and useless over
SSH. If it ships at all it is a configurable `false`-by-default extra, and the
visual surfaces remain the guarantee.

## Recommendation

**Option (c).** Ship (a) with (b2) as the external door in v1, and keep (b1) as
a deliberate v2 if a reply path is ever wanted.

Why this is the right shape, not just the cheap one:

- **It puts the clock where the clock already is.** DC-051's 16 ms tick means a
  due-check is free and needs no thread, no timer fd and no wake producer —
  whereas a socket listener would add a thread, a bind, a token and a
  portability seam for a capability the file already provides.
- **It reuses every contract that already exists**: the JSONL store shape
  (DC-024/DC-027/DC-049), the `Builtin`/palette/FTL surface (DC-011/DC-066), the
  tool registry's honest list (DC-005/DC-026/DC-079), the app-owns-the-write
  rule (cards 095/113), and DC-019/DC-076/DC-093's delivery surfaces.
- **It keeps the trust surface flat.** No new inbound channel, so no new way for
  a local process to put text in front of the user or into the model's context.
- **It is honest about its one hole** (Basher must be running) instead of
  papering over it with a bell nobody hears.

**Steelman for the rejected options** (the DECISIONS.md style):

- **For (a) alone:** *the smallest possible thing that works.* The user is
  already inside Basher — that is where the reminders come from, and a second
  process is a hypothetical. Rejected only because the owner asked for the
  external path by name, and (b2) costs a CLI subcommand and a mtime check:
  refusing it would be refusing the request over trivia.
- **For (b1) (a socket):** *a control channel is a capability, not just a
  feature.* It would let any local tool ask Basher things ("what is due?",
  "show this now"), and a reply path cannot be built on a file without a lock
  and a version dance. Rejected for v1 because it is a new inbound trust
  surface, Basher is not single-instance-aware, and the concrete use cases the
  owner gave are all *writes*. It stays the documented next step.
- **For (d) (`\a`):** *it is one byte, it is already in the stream, and it is
  the mechanism the owner named.* Rejected as the primitive because it has no
  content and no time, it does not reach the host terminal today, and its
  effect is not dependable — but the listener swap that makes it observable is
  small, and an optional cue is a reasonable addition *after* the visual
  surfaces exist.
- **For "just use `at`/`cron`/a systemd timer":** *the OS already schedules
  things.* Rejected: those cannot paint into Basher's screen, they are
  per-platform (and Windows has neither), they inherit none of Basher's state
  (cwd, the running turn), and the point of the feature is that the reminder
  arrives *where the user is looking*.

## Interaction design

**What is scheduled.** Three kinds, and only two of them are a clock — this
distinction is the design's load-bearing wall:

| Kind | Example | What it needs |
|---|---|---|
| `at` (wall clock) | "at 15:00" | a resolved absolute local time |
| `in` (relative) | "in 20 minutes" | `now + delay`, resolved **once**, at set time |
| `after_command` | "when this command finishes" | **no clock at all** — a one-shot hook on a signal Basher already has |

The third is not a timer and should not be built as one. Basher already knows
when a command finishes in both lanes: the **human** lane's shell job via
`sync_foreground`'s `shell_owns_foreground` transition (the signal DC-095's step
lease already trusts, with its documented builtin fallback), and the **agent**
lane via `AgentEvent::CommandStarted`/`ToolFinished` (DC-094). So
`after_command` is "arm a flag now, fire it on the next transition", it can only
be armed *while that command runs*, and it is the cheapest of the three to
implement — a genuinely pleasant finding.

**Where a due reminder appears.** One due reminder paints on up to three
surfaces, all of which already exist:

1. **The transcript** — a line committed at the prompt, in DC-019/DC-045's
   committed shape (`⏰ reminder · 15:00 · commit the sidecar work`), so it lands
   in the scrollback like any other output and stays readable.
2. **The topbar** — a persistent item (`⏰ 15:00 commit`) that survives until it
   is dismissed. The topbar is the one row that is **always Basher's**, over
   any app and any foreground program (DC-022/DC-047), which makes it the only
   surface that is correct in *every* mode. It also gets a `drop_rank` in
   `hud::strip`/`hud` — the honest place for that decision (a reminder is more
   important than the cwd, less than `basher`/the mode/AUTO).
3. **The side panel** — a line in `compose_panel_view` when the panel is open
   (DC-076), because the panel is the conversation's surface whenever it is up.

Plus a **notice flash** on arrival (the existing 1.5 s mechanism) as the "look
here" beat, never as the reminder itself.

**The hazard, and the rule that resolves it.** The inline commit path
(`commit_transcript`, `src/app.rs:11289+`) moves the cursor up, emits `\r\x1b[J`
and writes `\r\n`-joined lines, and it only sends the trailing `\n` when the
line mirror is **empty** (DC-095's guard, with its `debug_assert!` and trace
line). A reminder injected inline therefore **must not be written while a live
line exists** — it would either be erased or would submit what the user was
typing. So:

- At the prompt with an empty line → commit the transcript line (the normal
  case).
- At the prompt with a live line (the human lane, DC-095, or a half-typed
  command) → **topbar only**; the transcript line is deferred to the next safe
  point. The reminder is never lost, only quieter for a moment.
- **A turn is running** → topbar (+ the panel if open, since DC-076 makes the
  panel the turn's surface). The transcript line commits after the turn, at the
  same safe point `end_turn` already computes. A due reminder must never touch
  the grid mid-turn.
- **A full-screen app owns the screen** (DC-047/DC-072) → **topbar only.**
  `compose_overlay` returns `None` in app mode and nothing of the assistant
  paints over the app; the topbar stays Basher's, so the reminder is still
  visible, and the app's PTY receives **zero bytes** (the negative check the
  existing smokes assert).
- **AI mode** → no special case: the prompt row is Basher's own (DC-021), and
  the same "do not clobber a live line" rule applies to its editor.
- **A gate is pending** (DC-093) → the reminder never takes a key; the gate owns
  `y`/`n`/`d`/`a`, and a reminder must not be answerable with a key that could
  confirm something.
- **Basher is not running** → nothing fires. The reminder is **late, not lost**:
  at the next launch it fires with its original due time shown (`⏰ was due
  14:05`). A desktop notification from a background process is a real option
  and a real OS dependency (`notify-send`/`osascript`/a Windows toast — a new
  tier-gated seam under DC-025); it is deliberately **out of v1** and named in
  the open questions.

**Dismissing and snoozing.** v1 deliberately adds **no new keybinding**, and the
reason is the portability/chord rules rather than laziness: a global chord must
be one the platform's *default* terminal can send (DC-078), the app-mode
reserved chord is already spent (DC-047), and a new Basher key must be
classified through `input::key_ownership`/`gate_state` *before* the passthrough
branches or it will be eaten by a foreground program or an app (DC-083/DC-093).
That is a real change to the ownership model for a convenience. So:

- **`:reminders`** lists what is pending and due (`:notes`' shape).
- **`:remind done <n>`** dismisses; **`:remind snooze <n> 10m`** defers.
- **A clickable topbar item** is the mouse path — the interactive topbar already
  has hit-testing and hover (DC-022), and it is the one surface that works over
  an app and over a foreground program. (Making the *bottom* strip clickable
  would be a new routing decision; the topbar is the honest home.)
- **Palette rows** for all of the above (`palette::ENTRIES` + FTL keys).

A chord can be added later as its own decision; nothing in this design depends
on one.

## Where state lives

**A new file: `~/.config/basher/reminders.jsonl`** (next to `notes.jsonl`,
resolved through `config::config_dir()` — never an inline path, DC-025).

- **Append-only JSONL, one object per line, last-record-wins, torn-line
  tolerant** — the exact contract of `notes.jsonl` (DC-049), `journal/*.jsonl`
  (DC-024) and `journal/memory.jsonl` (DC-027). Appends are one `write_all` of
  one line (the `Notes::append_record` shape); compaction is the app's alone.
- **Not the journal**, because the journal is pruned by retention and is
  memory-blind by contract — a reminder must outlive 14 days if it must, and a
  reminder is not a command.
- **Not `config.json`**, because config is a hand-editable document written
  whole on Save, with a draft/Cancel model (DC-026/DC-050) and a hot-reload
  path; a reminder is written by the app and the model, at runtime. Rewriting
  config to store one would fight the settings panel.
- **Not `notes.jsonl`**, because notes are *facts injected into the prompt*
  (DC-049) and a reminder is *an instruction to the human with a clock*. Mixing
  them would make a due reminder look like a durable truth and would put a
  time-based, expiring record into the notes index.

Proposed record shape (append-only, so the lifecycle is a sequence of ops):

```json
{"ts":"2026-11-18T14:40:02+01:00","id":3,"op":"set","text":"check the build",
 "due":{"kind":"in","at":"2026-11-18T15:00:02+01:00"},"by":"human",
 "cwd":"/home/x/dev/basher"}
{"ts":"2026-11-18T15:04:11+01:00","id":3,"op":"snooze","at":"2026-11-18T15:14:11+01:00"}
{"ts":"2026-11-18T15:20:00+01:00","id":3,"op":"done"}
```

- `due.kind` is `at | in | after_command`; **`in` is resolved to an absolute
  `at` at set time**, so a reminder set as "in 20 minutes" still fires 20
  minutes later even if Basher is restarted in between. (`after_command` keeps
  its process/session id instead of a time, and is marked *unarmed* by a
  restart — an honest, documented degradation: a process that outlived Basher
  cannot be waited on, so it fires as `was due` at the next launch.)
- `id` is monotonic and never reused; `by` is `human` or `model` (so the
  transcript can say who asked); `cwd` is recorded so a listing can show where
  it came from, **not** for visibility scoping (see the open questions).

**Across restarts.** The store loads at startup (a missing file is an empty
store; a corrupt line is skipped with one warning, never a crash — DC-049's
rule). A due-in-the-past reminder fires at the first check of the first pass,
marked with its original time. Nothing is ever silently dropped.

## The assistant angle

- **A tool is mandatory, not optional.** "remind me in 20 minutes to check the
  build" is prose, so DC-044 hands it to the model; without a `remind` tool the
  model can only apologise. The tool is registered in
  `build_default_registry` (`src/tools/mod.rs:272`, built **per turn**), which
  is the same seam that made notes and skills live on the next turn.
- **The app resolves the time; the model does not do arithmetic.** The tool
  takes `text` plus one of `in_minutes` / `at` (`"HH:MM"`) / `after_command`,
  and **the app** computes the absolute time against the local clock and
  returns it in the result (`reminder 3 set for 15:00:02 (in 20 minutes)`) so
  the model can read the resolution back to the user instead of guessing it. A
  model asked to compute "in 20 minutes" from a timestamp in the prompt will
  get it wrong eventually; making the app the clock removes the whole class.
- **A `:remind` built-in for the human path** (DC-011), parsed in
  `src/input/builtins.rs`, with the same validation and the same store — one
  writer, two doors (card 095's rule, and the reason a `:command` and a tool
  never drift here).
- **The honesty rule (task 026, DC-026/DC-079).** The system prompt may name
  `remind` **only when the tool is actually registered** (the
  `load_skill_registered`/`run_command_registered` pattern in
  `src/agent/prompt.rs`), and its description must state what it does *not* do:
  it does not wake a sleeping machine, it does not fire if Basher is closed, and
  it cannot watch a process it did not start. A tool that overpromises is worse
  than no tool. Also: `display_for_tool` (`src/agent/events.rs:127`) needs an
  arm, or the transcript step reads as the bare tool name.
- **Injection discipline.** A reminder's text is **user-facing**, so a reminder
  written by the model must not become a prompt-injection vector the way a note
  could: **reminders are never injected into the system prompt.** The model sees
  them only if the user asks (a read/list action), and that read is its own
  deliberate surface. This is the one place the notes analogy must *not* be
  followed, and it should be written into the ADR.

## Configuration

Deliberately minimal — one setting, because DC-050 makes every configurable
option a settings row plus a parity test, and a preference nobody asked for is
pure cost:

- **`tools.reminders.enabled`** (bool, default `true`) — mirrors
  `tools.notes.enabled` (`NotesConfig`, `src/config/mod.rs:172`): it turns the
  `remind` tool and the due-check on. Off means no tool registered, no due
  check, and the `:remind` built-in says the store is off.
  → **a `:settings` row** (`RowKind::Toggle` + a `RowAction`, e.g.
  `ToggleReminders`, in `src/settings/layout.rs`) in the Tools section beside
  Notes, **plus** the parity test that already exists for this shape (the
  wizard↔panel mapping test and `mouse_clicks_have_key_equivalents`, DC-050).
- **The wizard**: none. Notes has no wizard row either — the wizard onboards
  *services*; a reminder store is local state, so the panel is the whole
  surface. (If the owner wants one there, parity says both.)
- **Deliberately not configurable** (and to be written into the ADR as such):
  the tick cadence (it is DC-051's, not a preference), how long a due reminder
  persists (until dismissed — that is what a reminder is), and the record caps
  (a constant with a documented prune rule, like `MAX_LIVE_NOTES`). An
  optional **audible cue** (option d) is the one candidate for a second setting
  and should not ship without it being `false` by default.

## Requirements

1. `reminders.jsonl` — append-only, last-record-wins, torn-line tolerant,
   atomic single-line appends, monotonic ids, compaction past a record
   threshold; a missing file is an empty store and a corrupt line is a warning,
   never a crash.
2. Due-time resolution in **one pure function**, unit-tested: `at` (local wall
   clock, `HH:MM` today or tomorrow), `in` (resolved to an absolute time at set
   time), `after_command` (no time). A past time is rejected or treated as
   "now" with a stated rule — pick one and test it.
3. A due-check on the event loop's existing tick: nearest-deadline comparison,
   no new thread, no new wake producer, no `libc` call.
4. A store-change check on the 1 s HUD tick so an **externally appended**
   reminder (the `basher remind …` CLI) is picked up while Basher runs.
5. A `remind` tool (registered per turn) that resolves the time **in the app**
   and returns the absolute resolution; its description states the
   non-promises.
6. A `:remind` built-in family: `:remind <when> <text>`, `:reminders` (list),
   `:remind done <n>`, `:remind snooze <n> <when>`; palette rows for each.
7. Delivery: a committed transcript line at a safe point only (mirror empty, no
   turn, no app, no gate); a persistent **topbar** item that works in every
   mode; a panel line when the panel is open; a notice flash on arrival.
8. The one-shot `after_command` hook on the existing signals
   (`shell_owns_foreground` for the human lane, `CommandStarted`/`ToolFinished`
   for the agent lane), with a restart marking it unarmed.
9. The prompt names `remind` **only when registered** (task 026); reminders are
   **never** injected into the system prompt.
10. `tools.reminders.enabled` + its `:settings` row + the parity tests
    (DC-050).
11. i18n keys in **both** catalogues for every new string (DC-066), with
    `scripts/i18n_check.py` clean.
12. `scripts/smoke_reminders.py` (see the Definition of done).

## Implementation plan

1. **Store + resolver.** `src/reminders.rs`: the record/op types, the
   append/load/compact contract (copied from `src/notes.rs`, not shared with
   it), and the pure due-time resolver. No UI, no tool. Unit tests only.
2. **The due-check + delivery to the topbar.** The nearest-deadline check in
   the loop, the topbar item with its drop rank, and the "late, not lost" rule.
   This is the first slice that is visible end to end.
3. **The transcript + panel surfaces.** The safe-point commit (reusing
   `commit_transcript`'s empty-mirror guard and the app-mode/turn gates) and the
   panel line.
4. **`:remind` + `:reminders` + palette + FTL.** The human path.
5. **The `remind` tool + the prompt's conditional mention + the
   `display_for_tool` arm.** The prose path.
6. **`basher remind …` (the CLI door).** A clap subcommand that appends to the
   store; the HUD-tick store check that picks it up. (This is the owner's
   "flags while it's running" — met without a socket.)
7. **`after_command`.** The hook on the two existing signals, with the restart
   degradation.
8. **The settings row + parity tests; the smoke harness; README; the ADR; the
   version bump** (a feature → `y`) **and the CHANGELOG session summary.**

## Open questions

1. **Must a reminder fire when Basher is not running?** If yes, that is a
   *separate* feature with a real OS dependency (a background process or a
   desktop notification: `notify-send`/`osascript`/a Windows toast), and it
   needs its own seam under DC-025. If "late, on the next launch" is acceptable,
   v1 is complete without it.
2. **How is a due reminder dismissed?** v1 proposes typed commands
   (`:reminders`, `:remind done/snooze`) plus a **clickable topbar item**, and
   **no new chord** — because a chord must be deliverable on a default macOS
   terminal (DC-078), the app-mode chord is spent (DC-047), and it would have to
   be classified through `key_ownership` ahead of the passthrough branches
   (DC-083/DC-093). Is the mouse + typed-command path enough, or is a chord
   wanted (its own card)?
3. **Is `after_command` in v1?** It is not a clock (it hooks signals Basher
   already has, and is the cheapest of the three), but it only makes sense
   *while* a command is running and it degrades on restart. In, or a follow-on?
4. **Should a reminder be scoped like a note** (`machine` vs `dir:<cwd>`,
   DC-028/DC-049), or is every reminder global? The store records `cwd` either
   way; scoping only changes the listing and the firing rule.
5. **May the model *read* reminders** (a list action on the tool), or is it
   write-only? Reading is a new path for user text into the model's context —
   small, but it is the one place an injection could ride in.
6. **Does a due reminder make a sound?** If yes, it is an optional
   `false`-by-default setting and an *extra* signal only — never the guarantee,
   since a bell's effect is host-dependent.
7. **Two Basher instances:** both fire the same reminder (both are the user's).
   Accept and document, or add an instance lock (a new mechanism, and its own
   decision)?

## Definition of done

- [ ] `reminders.jsonl` store: append/load/last-record-wins/torn-line/corrupt
      line/compaction/id monotonicity — unit tests, no PTY
- [ ] The due-time resolver: `at` (today vs tomorrow), `in` (resolved once,
      survives a restart), a past time, and `after_command` — unit tests
- [ ] A reminder set in the past fires at the first check; a reminder whose time
      passes while Basher is closed fires at the next launch showing its
      original time
- [ ] A due reminder commits a transcript line **only** at a safe point
      (empty mirror, no turn, no app, no gate) — and with a live line, a turn,
      or a full-screen app it appears in the topbar instead, with **zero bytes**
      written into an app's PTY
- [ ] The topbar item is visible over a full-screen app and over a foreground
      program (the two passthrough modes) and survives until dismissed
- [ ] The panel shows a due reminder when it is open (DC-076)
- [ ] `:remind` / `:reminders` / `:remind done` / `:remind snooze` work from the
      prompt, the palette and AI mode; unknown usage prints help, never panics
- [ ] The `remind` tool resolves the time **in the app** and returns the
      absolute time; the transcript step reads `remind: …`
      (`display_for_tool`)
- [ ] The prompt names `remind` **only when the tool is registered**, pinned by
      a prompt test; a prompt test asserts reminders never enter the system
      prompt
- [ ] `basher remind "…"` appends to the store and a **running** Basher fires it
      at the next tick (proved in the smoke)
- [ ] `after_command` fires on a human command's completion and on an agent
      command's completion, and is marked unarmed after a restart
- [ ] `tools.reminders.enabled` has a `:settings` row, the wizard↔panel parity
      test passes, and `scripts/smoke_settings_parity.py` is green (DC-050)
- [ ] All new user-facing strings have keys in **both** `locales/en` and
      `locales/sv`; `python3 scripts/i18n_check.py` is clean (DC-066)
- [ ] `scripts/smoke_reminders.py` passes on a PTY (set via `:remind`, set via
      the stub LLM's tool call, the due line, the topbar over a mock
      alt-screen app with zero bytes into it, the external CLI append, the
      late fire after a restart, done/snooze)
- [ ] `cargo test` green; `cargo fmt --check` clean; no `unwrap`/`expect` in
      production paths (CONVENTIONS); no OS-specific code outside a named seam
      (DC-025)
- [ ] README: the feature bullet **and** the roadmap item
- [ ] DECISIONS.md: one DC entry (the store, the tick, the no-new-chord
      dismissal, the never-in-the-prompt rule, and the rejected socket/bell)
- [ ] CHANGELOG.md session summary; crate version bumped (a feature → `y`)
- [ ] Task card moved to `tasks/done/`

## References

- **Decisions**: DC-005 (tool registry), DC-011 (`:`-builtins), DC-017
  (read-only), DC-019 (the inline transcript + the commit), DC-021 (AI mode),
  DC-022 (mouse priority / the topbar), DC-024 (the journal and its retention),
  DC-025 (portability tiers and seams), DC-026 (the honest tool list), DC-027
  (a journal-adjacent store, memory-blind pruning), DC-044 (the line is routed
  before the shell — why a prose reminder reaches the model), DC-045 (the
  answer's Markdown as a document), DC-047 (the app owns the keyboard; one
  reserved chord), DC-049 (notes are durable model-written facts — the
  *different* concept), DC-050 (settings parity — a hard rule), DC-051 (the
  16 ms tick; the wake seam), DC-066 (i18n), DC-072 (nothing paints over an
  app), DC-076 (the panel is the assistant's surface everywhere), DC-078 (a
  chord must be one the default terminal can send), DC-079 (a mechanism is
  taught, the roster is state), DC-083 (a foreground program's keys),
  DC-091 (the one composer), DC-093 (the gate owns its keys; the strip's
  state note), DC-094 (a command's id reaches the UI; the cancel),
  DC-095 (the human lane, the step lease, the commit guard).
- **Code read (not changed)**: `src/app.rs` (`POLL_TIMEOUT`/`HUD_TICK`/
  `NOTICE_DURATION`, the drain loop and `liveness::wait`, `commit_transcript`
  and its empty-mirror guard, `sync_app_mode`, `strip_state`, `App::notice`),
  `src/terminal/liveness.rs` + `src/terminal/wake.rs` (the wait/wake seam),
  `src/terminal/shell_integration.rs` (`Osc7Scanner` — the pre-built,
  chunk-safe, non-consuming control-sequence reader, Windows-gated today),
  `src/terminal/state.rs` (`Term` built with `VoidListener`),
  `src/notes.rs` (the store contract), `src/journal/mod.rs` (`Record`, the
  retention rule), `src/config/mod.rs` (`Config`, `NotesConfig`,
  `config_dir`/`state_dir`), `src/settings/layout.rs` (`RowAction`/`RowKind`),
  `src/input/builtins.rs` (`Builtin`), `src/input/palette.rs` (`ENTRIES`),
  `src/hud/strip.rs` (`StripState`, `drop_rank`), `src/tools/mod.rs`
  (`build_default_registry`), `src/tools/basher.rs` (the app-owns-the-action
  pattern), `src/tools/notes.rs`, `src/agent/events.rs` (`AgentEvent`,
  `display_for_tool`), `src/agent/prompt.rs` (the conditional tool mentions),
  `src/sidecar/mod.rs` (`free_port`, `generate_api_key_random` — the shape a
  socket would have had to reuse), `src/cli.rs` + `src/main.rs` (the CLI
  surface a `basher remind` subcommand extends).
- `alacritty_terminal` 0.26.0 (local registry source): `event.rs` (the
  `EventListener` trait and `Event::Bell`), `term/mod.rs:1438` (the state
  machine emits `Event::Bell` for `0x07`).
- **Sibling cards**: `tasks/113-capabilities.md` (the house style this card
  follows; the same "process/manifest/record" restraint),
  `tasks/112-document-rag.md`, `tasks/095-mcp-servers.md` (the tool-registry
  family), `tasks/124-untranslated-strings.md` (i18n is a separate card — this
  one must not translate anything).
- **Harnesses to extend/run**: `scripts/smoke_notes.py` (the closest shape),
  `scripts/smoke_settings_parity.py`, `scripts/smoke_app_mode.py` and
  `scripts/smoke_split_panel.py` (the app-mode/panel negatives),
  `scripts/smoke_human_lane.py` (the lane the safe-point rule comes from),
  `scripts/i18n_check.py`.
