# 084 — The assistant can control Basher, and `exit` asks before quitting

- **Type**: feature
- **Phase**: Phase 3
- **Origin**: owner request (2026-11-14): *"Har basher tillgång till tool calls för att
  kontrollera sig själv? Alltså öppna settings och kommandolistan, avsluta etc? För om jag
  skriver `exit` när AI är igång för allt (ctrl+space är tryckt) då borde den fråga om jag
  vill avsluta basher och helt enkelt avsluta sig själv om jag vill det."*

## Description

Two things were missing.

1. **Nothing asks before Basher disappears.** A bare `exit`/`quit` typed in AI mode (where
   every line goes to the assistant) was sent to the model as chat, and the same words at
   the shell prompt were the shell's own business — Basher never offered a
   "quit Basher? [y/N]" gate of its own.
2. **The assistant cannot touch Basher itself.** The tool set is
   `run_command`/`read_file`/`write_file`/`list_dir`/`search`/`fetch_url`/`web_search`/
   `undo`/`remember`/`recall`/`forget`/`load_skill`/`spawn_subagent` — all of them act on
   the machine, none on the app. Asking "can you open the settings?" or "quit Basher" in
   prose has no answer.

Acceptance criteria:

- `exit`, `quit` or `logout` typed in AI mode raises `quit Basher? [y/N]`; `y` quits
  cleanly (exactly like Ctrl+Q), anything else declines.
- `:exit` / `:quit` / `:q` does the same from the shell prompt, from AI mode and from the
  F1 command list.
- The model has a `basher` tool (`quit`, `settings`, `commands`); each action is applied
  when the turn that asked for it has finished.
- An unscoped quit never happens: the app teardown is always behind the confirmation.

## Architecture

- `src/input/builtins.rs` — `Builtin` and the `:`-command parser (DC-011).
- `src/input/palette.rs` — the F1 command list rows.
- `src/tools/` — the MCP-style tool system (DC-005); `src/agent/events.rs` — the
  `AgentEvent` channel from the agent thread to the UI.
- `src/app.rs` — the event loop, `QuoteChoice` (DC-020) as the choice-gate pattern,
  `start_turn_inner` (registry + honest tool list), `end_turn`, `cleanup`.

## Requirements

1. One confirmation gate, two sources (the user's typed word; the assistant's tool).
2. The gate is safe by default: `y`/`Y` accepts, `n`/`N`/`Esc`/`Enter` declines — the same
   key set as `QuoteChoice`.
3. The tool never applies an action mid-turn: the UI records it on the turn and applies it
   in `end_turn` (settings and the palette take the screen; quitting mid-turn is not
   something a model call should decide).
4. The die is honest: `basher` appears in the system prompt's tool list whenever the turn
   registers it, and sub-agents never get it.
5. An unknown action is data for the model, not an error.

## Implementation plan

1. `Builtin::Exit` for `:exit` / `:quit` / `:q`; palette row; hint strings.
2. `app::ExitChoice` + `exit_choice_line` + `handle_exit_choice_key`; the loop's teardown
   on `quit_requested`; the overlay renders the prompt.
3. AI-mode intercept of the bare exit words in `submit_ai_line`.
4. `AppAction` + `AgentEvent::AppActionRequested`; `tools::basher::BasherTool` holding the
   event sender; register it on the agent thread; list it in the honest prompt.
5. `ActiveTurn::pending_app_action` → applied in `end_turn`.
6. Tests + a PTY smoke check; DC-071; CHANGELOG; version.

## Open questions

- Should `exit` at the *shell* prompt also ask? No: that `exit` belongs to the shell the
  user is driving (it may be a nested shell), and Basher already shows
  `shell exited — press any key to quit`. Basher's own gate covers the two surfaces Basher
  owns: AI mode and `:exit`.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## References

- DC-005 (tools), DC-011 (built-ins), DC-020 (the choice gate), DC-021 (AI-mode submit),
  task 046 (`:`-commands run in AI mode too), task 083 (the line mirror).
