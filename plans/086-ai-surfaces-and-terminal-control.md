# Plan 086 — AI surfaces, terminal control, and text selection

Three owner reports from session 2026-11-14, investigated end to end. Each one
turned out to be a *design* gap, not a small bug: Basher has no rule for who
owns the screen while a turn runs, the AI has no way to control the commands it
starts, and text selection depends on the hosting terminal instead of on
Basher. This plan fixes the first, gives the second to the assistant, and makes
the third Basher's own.

Owner's words (verbatim):

> Vänta. Vi har större problem. Om AI:n har börjat arbeta och funderar över
> något och jag trycker på t ex F1 och får upp menyn, så blir det konstigt med
> rendering och vad som egentligen pågår. När jag tar bort menyn så har AI:n
> avbrutits. Fundera över hur vi ska göra allt robust och tydligt och enkelt.
> Kanske genom att något körs i panelen i bakgrunden (flyttas dit med en
> animation) när man öppnar något annat. Jag vet inte. Ge mig ett förslag efter
> din undersökning!

> 1. Vi verkar ha en timeout för när AI:n anropar open-terminal. Har vi det? Det
> är inte bra i så fall. AI:n ska själv kunna kontrollera terminalen. Avbryta
> osv när den tar för lång tid.

> 2. Ibland kan man inte markera i basher och kopiera text. Ibland kan man det.
> Det är flaky. Det borde alltid gå.

---

## Part A — Who owns the screen while a turn runs

### What the code does today (measured, not guessed)

Routing (`src/app.rs` ~2360-2515), in order: undo list → history picker →
session picker → quit gate → quote gate → **palette (owns the keyboard once
open)** → panel (when focused) → app mode → **running turn** → app-menu chord →
compaction prompt → Ctrl+R → topbar hotkeys → Ctrl+X explain → Ctrl+K →
Ctrl+Space → **F1 opens the palette** → AI mode → ghost text → the line mirror.

Consequences, all reproduced on a PTY with a stub model
(`/tmp/…/probe_turn_modal.py`, `probe2_turn_modal.py`):

| Input while a turn runs | What happens |
|---|---|
| `F1` (keyboard) | **Nothing.** The turn branch sits above the F1 check, so the palette never opens. Silent no-op — no hint, no notice. |
| **Click** `Commands(F1)` in the topbar | **The palette opens over the running turn.** `compose_overlay` returns the palette before the turn, so the turn's transcript *disappears* while it keeps running. `Esc` closes the palette and the turn reappears. |
| `F1` in the panel (panel focused, panel turn running) | The palette opens in the **app pane**, half the screen, over the app. The panel turn keeps running. |
| `Esc` | `turn.stop = true`. **Honoured only between rounds** (`src/agent/mod.rs:652`) and **before each tool call** (`:753`) — never inside a streaming round (`:684`). A plain answer therefore **cannot be cancelled mid-stream**: probe P1 showed tokens still arriving 4 s after `Esc`. |
| `Esc` during the pre-run phase (sidecar/llama start, compaction) | The turn ends as `Stopped` at the first round boundary — **with no marker at all**: `error_of(Stopped) == None`, so the committed transcript is just the head (prompt + `> Reasoning…` + notices), the answer is empty and the strip drops to `ai:OFF`. To the user: "the AI was aborted". |

Two decisions created this split, and both are still right in isolation:
DC-060 deliberately keeps the topbar, the panel and the wheel live during a turn
(so the `> Reasoning…` marker stays clickable), and DC-047/DC-048 give the app
mode its own keyboard policy. What was never decided is what a *modal* does to a
running turn — so the palette simply paints over it, and `Esc` means "close the
modal" in one place and "stop the turn" in another with nothing on screen saying
which.

Also inconsistent today: `topbar_hover` is **disabled** while a turn runs (no
highlight) but the click **still works** — the affordance says "not clickable",
the code says "clickable".

### Proposed rule: one surface owner, and a turn is state (not a surface)

1. **A running turn renders in exactly one place**: inline (the default at the
   shell prompt) or in the side panel. Never both, never hidden.
2. **Modals own the screen when they are open.** When a modal opens while a turn
   runs, the turn *yields visibly*: it keeps running and moves to the panel —
   opened automatically when the terminal can fit it — with a short slide of the
   transcript from the inline anchor into the panel pane (~150 ms; skipped under
   `NO_COLOR` / reduced motion / narrow terminals exactly like the splash). Where
   the panel cannot exist, the modal carries a one-line live status instead:
   `assistant: working… 3 steps · Esc stops · F1 opens the panel`.
3. **Keyboard and mouse agree.** Both can open a modal during a turn (no silent
   `F1` no-op), and both park the turn the same way. Hover is enabled whenever
   the click would work.
4. **An approval always wins.** While `turn.approval_pending` is set, a modal
   refuses to open with a notice ("answer the approval first (y/N/d/a)") — the
   same guard `close_panel` already uses. A hidden `y/N` gate is the worst
   failure mode of all.
5. **Every stop is visible and immediate.** The stop check moves inside the
   streaming loop (per streamed event, so a plain answer stops at once); a
   stopped turn commits a dim `> stopped` line (and the strip echoes it). While
   a turn runs the transcript head shows the affordance `Esc stops`.
6. **Esc is never ambiguous**: it closes the top surface if one is open,
   otherwise it stops the turn — and because of rule 2 the turn stays visible
   while a modal is open, so the user can always see what Esc did.

### Options considered

- **(a) Recommended — park the turn in the panel** (rules 1-6). Honours DC-060
  (the affordances stay reachable), gives the user's own suggestion ("flyttas
  dit med en animation"), and makes "where is my answer?" always answerable. It
  requires the panel to become available **at the shell prompt too** (today
  `open_panel` refuses outside app mode — that is DC-048's rule), which is a
  real but contained change: the panel already renders `panel_history` and the
  running turn, and the app pane is just a resized PTY/grid.
- **(b) Modal refuses while a turn runs** (grey out `Commands(F1)`/`Settings(S)`
  and say why). Simplest and completely unambiguous, but it forbids the detour
  the user asked for, and DC-060's intent was to keep Basher's own surfaces
  reachable.
- **(c) Modal opens, turn keeps painting inline underneath** (no parking, just a
  status line). Least new machinery, but two things still share the screen; the
  user's report says that reads as chaos.
- **(d) Kill/hide the turn when a modal opens.** Rejected: silently discarding
  work the user asked for.

### First cut (small, high value, no panel work)

Rules 4, 5, 6 + "the modal says what it is covering" (rule 2's fallback) + the
hover/click consistency (rule 3) are all local to `src/app.rs` and
`src/agent/mod.rs`, and they remove the *confusion* (silent stops, hidden
approvals, no feedback) without touching the panel's app-mode-only rule. The
panel parking + animation is the second, bigger step.

---

## Part B — The AI must be able to control the terminal itself

### What exists today

`run_command` (`src/tools/open_terminal.rs`) does `POST /execute?wait=5&tail=200`
and then polls `GET /execute/{id}/status?offset=&wait=15` until the command
finishes or `POLL_BUDGET = 600 s` elapses. `wait_seconds` is clamped to ≤ 300.
The HTTP client's per-request timeout is 30 s, the sidecar *startup* budget is
300 s (`STARTUP_TIMEOUT`).

So, answering the owner's question directly: **no timeout kills a command.**
What exists is (1) a 5 s inline wait, (2) a 10-minute *polling* budget after
which the tool returns `status: running — still running`, and (3) a 30 s HTTP
request timeout that a long poll must stay under. The command keeps running in
the background either way.

The real gap is on the other side. The pinned service
(`OPEN_TERMINAL_PIN = "0.16.1"`, verified live against
`/openapi.json` on the running instance) exposes:

| Endpoint | Meaning |
|---|---|
| `DELETE /execute/{process_id}?force=` | **Kill a running command** |
| `POST /execute/{process_id}/input` `{input}` | **Send text to the process's stdin** (Ctrl+C is `"\u0003"`) |
| `GET /execute` | **List running commands** |
| `GET /execute/{process_id}` / `/status` | per-process state and output |

**Basher uses none of the three.** So the assistant can start a command but
cannot stop it, cannot answer its prompt (a `sudo` password question or a REPL
is a dead end), and cannot see what it left running. And the *user* cannot
either: `Esc` stops the turn (when it works at all) but leaves the command
running, and there is no `:kill`.

### Proposed tool surface (same seam, DC-014's one client path)

- `kill_command { process_id, force? }` → `DELETE /execute/{id}`; the outcome
  text returns the tail of the output and the exit status.
- `send_input { process_id, input }` → `POST /execute/{id}/input`; the tool
  description spells out that interactive prompts are answered this way and
  that `"\u0003"` interrupts.
- `run_command`'s result already names the process id; add one line of
  affordance to its description ("long-running: keep polling with the same
  command, or stop it with `kill_command`") and let the *model* decide when it
  has waited long enough. Keep the 600 s poll budget as a safety valve, but
  report it honestly instead of hiding it.
- A user-facing `:kill [id]` builtin (no id = list this session's running
  commands; `:kill all` = kill them all with a confirm) and a notice when a
  stopped turn leaves something running: `> stopped — 1 command still running
  (:kill)`. With these the answer to "avbryta när det tar för lång tid" is a
  capability, not a timeout.

---

## Part C — Selecting and copying text must always work

### Why it is flaky (two mechanisms, both real)

1. **Basher captures the mouse for the whole session** (`EnableMouseCapture` at
   `src/app.rs:1904`) and has **no selection of its own** (nothing in
   `src/terminal/*` or the app touches selection; `route_mouse` forwards a grid
   drag to the inner app when it tracks the mouse and drops it otherwise). With
   mouse reporting on, the *hosting terminal* stops doing selection until its
   bypass modifier is held — `⌥` in Terminal.app/iTerm2, `Shift` in
   kitty/WezTerm/Ghostty, and tmux with `mouse on` has its own bypass. So
   "sometimes I can select" is exactly "sometimes I happen to hold the right
   modifier" (or I am in a session where capture was reset).
2. **The abnormal-exit guard covers panics + SIGINT/SIGTERM but not
   SIGHUP/SIGQUIT** (`src/app.rs:274-278`). A dropped terminal, a closed window
   or `kill -HUP` can therefore leave the hosting terminal in
   `?1000h` + alt screen + raw mode — the classic "I cannot select anything any
   more" state, and inside tmux it survives in the pane. That is flakiness
   *between* runs; mechanism 1 is flakiness *within* one.

### Proposed: Basher owns selection (and copies on release)

`alacritty_terminal` 0.26 gives it to us: `Term::selection` is a **public
field**, `selection::Selection::new(ty, location, side)` / `.update(point,
side)` are public, `SelectionType::{Simple, Block, Semantic, Lines}` exist,
`term.selection_to_string()` renders it, and `Selection::contains` /
`intersects_range` are enough to draw the highlight in Basher's own renderer.
The clipboard primitive already exists too: `export::osc52_clipboard` (used by
`:export clip`), so no `pbcopy` dependency and it works over SSH.

Rules:

1. **A drag on the shell grid selects, always.** Mouse down/drag/up over the
   grid sets/updates a `Simple` selection; on release the selection is written
   to the host clipboard via OSC 52 and a notice says what happened
   (`copied 42 chars · 3 lines`, or `… — the terminal refused OSC 52`).
2. **`Shift`+drag forces Basher's selection even when a full-screen app tracks
   the mouse** (`Shift` is the same bypass the hosting terminals themselves
   use). Without `Shift` the app keeps the mouse, as today (DC-047).
3. **No modifier needed at the shell prompt.** A plain drag selects whenever
   nothing is tracking the mouse; the app-owned mouse is the only case that
   needs the modifier.
4. **A copy key**: `Ctrl+Shift+C` re-copies the current/last selection, `:copy`
   does the same from a command, and `:export clip` stays as the
   whole-transcript export. All three paths go through the one OSC 52 helper.
5. **Make the host's state robust**: install SIGHUP and SIGQUIT handlers
   alongside SIGINT/SIGTERM, and document the modifier fallback (`⌥`/`Shift`)
   in the README and `:help` for the case where the *hosting* terminal's
   selection is the tool of choice.
6. **Phase 2 (follow-up): selection inside Basher's own surfaces.** The panel
   transcript and the inline overlay are Basher-drawn strings, not grid cells,
   so they need Basher's own selection model over the composed lines. The
   committed transcript (where most answers end up) is in the grid and is
   covered by rule 1.

### Open question for the owner

Which hosting terminal (Terminal.app / iTerm2 / kitty / WezTerm / Ghostty /
Warp / tmux)? The mechanism differs per host (which modifier bypasses mouse
reporting), and the answer decides whether rule 5's documentation is enough or
whether we should stop capturing the mouse when nothing needs it (at the cost
of Basher's own wheel-scrollback and topbar clicks).

---

## Phasing

| Phase | Scope | Size |
|---|---|---|
| 1 | A: approval priority, visible+immediate stop (`Esc stops`, `> stopped`, mid-stream cancel), modal status line, hover/click agreement | **done** — task 086, DC-073, 0.2.3 |
| 2 | A: the panel as the AI's general surface (available at the prompt), auto-park on modal open, the slide animation — **done** (task 089, DC-076, 0.5.0; the animation was dropped as decoration) | one session |
| 3 | B: `kill_command`, `send_input`, `:kill`, the stopped-turn notice, and `wait_seconds` as the total wait — **done** (task 087, DC-074, 0.3.0) | one session |
| 4 | C: Basher-native selection + OSC 52 copy + SIGHUP/SIGQUIT guards + docs — **done** (task 088, DC-075, 0.4.0) | one session |
| 5 | C: selection inside the panel/overlay transcripts — **done** (task 090, DC-077, 0.6.0; the overlay's live text is covered by its inline commit) | follow-up |

Owner's answers (2026-11-14): the terminal emulator **must not matter** (Basher
owns selection itself — the host's bypass modifier is only a fallback); park the
turn in the panel (phase 2); leave a running command alone and point at `:kill`
(phase 3); the panel is available at the shell prompt (phase 2).

## Open questions

1. Which terminal emulator do you use — and do you run Basher inside tmux
   (Part C's diagnosis depends on it)?
2. Parking model: (a) park the running turn in the panel (recommended), (b) the
   modal refuses while a turn runs, (c) keep both on screen with a status line?
3. On `Esc` while the AI has a command running: kill it, or leave it running
   with a `:kill` pointer (recommended)?
4. Should the side panel be available at the shell prompt too (it is app-mode
   only today)? Phase 2 needs it, and it is a visible change of its own.
