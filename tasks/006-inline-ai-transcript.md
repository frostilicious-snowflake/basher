# 006 — Inline AI transcript + onboarding sidecar install

- **Type**: feature/triage
- **Phase**: Phase 2
- **Origin**: Owner triage (2026-11-04) after first real-world use of task 005 with a live endpoint.
- **Related**: task 005 (done), DC-014/015/016/017, DC-018.

## Symptoms observed

1. Open Terminal was installed lazily on the first AI call; the first-run download took longer than the 120 s startup budget, the turn failed with a 1.5 s error flash the user never saw, and it *looked* like "it doesn't install at all".
2. The AI turn took over the whole screen as a bordered panel ("a new window"). Owner: **"We DO NOT want a new chat window … We want to stay in the same emulator window. Behavior should be like the user is 'talking' to the prompt."**
3. Verified working underneath: the agent loop, the endpoint (streaming + reasoning + tool calls), the sticky conversation, and persistence all functioned correctly during the triage run.

## Decisions (to be recorded as DC-019)

- **Inline transcript rendering.** No full-screen panel. The AI turn renders as plain text lines directly below the shell's cursor (the empty screen area under the fresh prompt), in the same emulator view:
  ```
  user@host:~ $ Please introduce yourself
  user@host:~ $
  > Reasoning...
  I'm Basher, this terminal emulator's AI helper. What can I do for you?
  user@host:~ $ _
  ```
- **The `command not found` line never reaches the grid** when AI is enabled: a line-aware filter drops it from the PTY→VT byte stream (shell-first and DC-016 are unchanged; the AI-disabled case keeps pure-terminal behavior, errors visible).
- **Turn end = transcript commit.** The streaming overlay text is committed into the VT state machine at the shell cursor (`\r\n` + transcript lines), then Basher sends one `\n` to the shell so bash prints a fresh prompt below the transcript. Verified experimentally: bash prints the prompt at the real cursor (it writes sequentially, no cursor addressing), the next user input echoes with its prompt, and readline stays in sync.
- **Errors persist.** A failed turn injects `> error: <reason>` into the transcript instead of flashing a notice.
- **Keys during a turn**: `Esc` stops, `y`/`n` answer an inline `allow? [y/N]` prompt. No other keys.
- **Sidecar install moves to onboarding.** The wizard's Tools screen starts the sidecar automatically in a background thread (progress shown on the Open Terminal row: installing uv → starting → ✓ running on port N). Agent turns then reuse a healthy instance instantly. `ensure_running` gains a process-wide lock; startup budget raised to 300 s.

## Requirements

1. 127-line suppression in the grid when AI is enabled (pure filter, unit-tested, partial-line/chunk-boundary safe).
2. Inline overlay rendering during a turn: reasoning line, one line per tool step, compressing notices, streaming answer; capped to the space below the cursor (tail shown when longer).
3. Transcript commit at turn end (VT injection + `\n` to the shell); no ghost overlays, no readline desync.
4. Approval prompt rendered inline; `Esc` = deny while it is up.
5. Failed turns leave a persistent `> error: …` line in the transcript.
6. Wizard Tools screen installs/starts the sidecar automatically with live progress; re-entry reuses a healthy instance.
7. All existing tests keep passing; new unit tests for the filter, the overlay geometry, the transcript builder, and the wizard progress state.

## Definition of done

- [ ] End-to-end smoke against a live endpoint: unrecognized input → inline answer in the same view; prompt redisplayed below; next command echoes with its prompt.
- [ ] First launch wizard shows the sidecar coming up on the Tools screen; a subsequent AI call starts instantly (no "starting the terminal service…" wait).
- [ ] `cargo build`/`test`/`clippy` clean; CHANGELOG updated; DC-019 written; card moved to `tasks/done/`.
