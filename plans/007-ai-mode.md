# Plan 007 — AI-mode, explicit 404 choice, quote interception, latency

Owner-reported follow-ups to the task-005/006 AI transcript work (session
2026-11-06). Replaces part of DC-016's auto-AI behavior with explicit user
choice, adds a locked AI-mode, and fixes two agent/IO defects.

## Owner decisions (question tool, 2026-11-06)

1. **Mode toggle key**: `Ctrl+Space` (Tab stays tab-completion).
2. **AI-active marker**: Basher-drawn overlay/HUD badge — NOT PS1 injection
   (shell-history noise, bash-only, fragile).
3. **AI-mode semantics (owner wording)**: "when in AI-mode — real commands are
   passed to the shell, but the context is kept … the AI would be able to see
   the bash history as well that the user has produced between two prompts to
   the AI." Concretely: in AI-mode every submitted line goes to the AI; the
   agent executes real commands through its own tools (shell response visible
   inline as transcript steps); the conversation never expires while AI-mode
   is on; the shell lines run since the last turn are injected as context at
   the next turn start (cwd is already re-synced per turn via `Pty::cwd()`).
4. **Work order**: investigation phase first, then features one at a time.

## Root causes identified from the owner's paste

- **run_command empty output**: model ran `pwd`, `pwd && ls`,
  `echo "CWD=$PWD"` — all ok with *empty* output, then said "shell command
  output isn't being captured" and guessed the cwd from `list_dir`. Loss layer
  to find: sidecar `/execute` response vs `format_outcome`/tail offsets.
- **Cold greeting after `z bash`**: a real shell command expires the sticky
  conversation (DC-016). Next prompt gets the first-run greeting. AI-mode +
  context persistence addresses this.
- **`> ^C`**: `what's the current folder` — the unmatched `'` opens a bash
  quote context, Enter is swallowed, bash shows the PS2 continuation prompt
  `>`; Ctrl+C aborts and bash echoes `^C`. No 127 line ever fires, so the AI
  seam never triggers. Unmatched quotes must be intercepted by Basher.
- **No instant feedback / no cwd sync**: fixed in fd7ddaa (spinner +
  `/proc/<pid>/cwd` → POST /files/cwd).

## Feature design

### F1 — 404 choice prompt (replaces auto-AI fallback)

On a detected `command not found` line, Basher shows an inline reverse-video
choice (same styling family as DC-017's approval prompt):

```
command not found: 'foo' — talk to the assistant? [y/N]
```

- `y`/Enter-on-y → starts (or continues) the AI turn as today.
- `n`/Enter/other → the suppressed 127 line is revealed in red
  (`bash: foo: command not found`) and no turn starts.
- Requires `LineFilter` (DC-019) to *hold* the 127-line until the decision
  resolves instead of dropping it silently. Seam detection stays on the raw
  chunk path, unaffected.

### F2 — unmatched-quote interception

Before forwarding Enter to the PTY, the LineWatcher mirror checks the
pending line for unbalanced quotes (`'`/`"`, respecting the other quote type
and backslash escaping). Unbalanced ⇒ don't send Enter; show the same choice
flow as F1 with `unterminated quote: 'what's …' — talk to the assistant?`.
`n` → release a normal Enter (bash's PS2 behavior, present today). Balanced
quotes pass straight through (e.g. `echo "it's fine"`).

### F3 — AI-mode (Ctrl+Space)

- Toggled at the prompt when no turn is running. Basher owns the input line:
  a Basher-rendered prompt row, dim-red `(AI active)` prefix + the shell's
  last prompt text + a Basher line editor (existing `:`-mirror machinery
  tracks printable + backspace; AI-mode needs its own editor with cursor).
- Enter submits the line to the AI turn without touching the PTY.
- No 404/quote seam inside AI-mode (everything is already AI-bound).
- Toggle back with the same key or Esc. HUD/topbar shows the mode.
- Conversation: sticky across commands per owner decision #3. Context
  injection at turn start: the lines the user ran on the shell since the
  previous AI turn (from Basher's own input audit — no reading of bash
  history files), plus the current cwd re-sync.

### F4 — AI-active badge on running turns

Basher-drawn badge in the overlay/topbar (top HUD line gains a dim-red
`(AI active)` segment while `turn.is_some()`), no shell involvement.

### F5 — typing latency

Measure key→echo→paint (instrument main loop; verify LineFilter flush
semantics, redraw cadence, POLL_TIMEOUT path). Fix what the numbers show.

## Investigation items (Phase 1)

1. Sidecar `/execute` direct probe (curl with state-file key/port) to place
   the run_command output-loss layer.
2. Latency probe as above.
3. Unmatched-quote wiring detail (quote scanner on the mirror; disarm rules
   copied from DC-018's miss-≠-misfire stance).

## Risks / open questions

- F1 changes DC-016's north star ("shell-first, always AI after 404") —
  recorded in DECISIONS.md as DC-020.
- F2 could false-positive on odd but valid usage (heredocs, multi-line read);
  acceptable: the `n` path preserves today's behavior exactly.
- F3 editor edge cases: paste, CSI keys, and the PTY-side cursor row — the
  shell prompt row is bash-printed; Basher prints the AI prompt line itself
  so it stays below the real prompt in scrollback when exiting AI-mode.
