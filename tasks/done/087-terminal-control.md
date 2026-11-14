# 087 — The assistant controls the terminal it drives

- **Type**: feature
- **Phase**: 3 of `plans/086-ai-surfaces-and-terminal-control.md`
- **Origin**: owner request — *"Vi verkar ha en timeout för när AI:n anropar
  open-terminal. Har vi det? Det är inte bra i så fall. AI:n ska själv kunna
  kontrollera terminalen. Avbryta osv när den tar för lång tid."*

## Description

The model could start commands but not stop, feed or even see them, and its
`run_command` blocked the *tool call* for up to ten minutes (5 s inline plus a
600 s poll), so it could never decide that a command was taking too long — the
exact case the owner asked about. The user had no such control either: `Esc`
stopped the turn and left the process running, and there was no `:kill`. The
pinned service had always exposed the missing verbs (`DELETE /execute/{id}`,
`POST /execute/{id}/input`, `GET /execute`); Basher used none of them.

Acceptance: the model can stop a slow command, answer a prompt it started, and
list what is still running; the user can do the same from the prompt and from
the side panel; every action reports what actually happened; nothing is ever
killed by a timeout.

## Architecture

- `src/tools/open_terminal.rs` — the tool surface and the one HTTP client
  (`OpenTerminalClient`); `src/sidecar/client.rs` — the shared seam.
- `src/input/builtins.rs` (`Builtin::Kill`), `src/app.rs` (`run_builtin`,
  `kill_commands`, `submit_panel_line`, `end_turn`'s stop pointer),
  `src/input/palette.rs` (a `:kill` row).
- Decisions: DC-074 (this), DC-014/DC-015 (one seam; no duration limit),
  DC-073 (a stop is visible), DC-050 (configuration parity — no new config
  option, so nothing to surface in the panel).

## Requirements

1. `wait_seconds` is the *total* wait (30 s default, ≤ 300 s): a command still
   running comes back as `running` with its process id and `log_path`.
2. `kill_command` (SIGTERM / SIGKILL with `force`), `send_input` (prompt
   answers, `\u0003` as Ctrl+C) and `list_commands` exist and are advertised in
   the honest system prompt.
3. `:kill`, `:kill <id|all> [force]` work at the prompt and in the panel; a
   unique id fragment resolves, an ambiguous one never kills.
4. Every call is scoped to the conversation's session id.
5. No timeout kills a command; a stopped turn points at `:kill`.

## Implementation plan

1. `SidecarHttpClient::delete_json`.
2. The trait methods + the client's implementations (`DELETE`, `POST …/input`,
   `GET /execute`), with the outcome read back from the status endpoint.
3. The three tools, registration, honest descriptions.
4. The budget semantics (`MAX_INLINE_WAIT`, `MAX_WAIT_SECONDS`, no
   `POLL_BUDGET`).
5. `Builtin::Kill` + parse + palette row + i18n key (en/sv) + the app arms.
6. `scripts/smoke_terminal_control.py` (real sidecar, scripted tool calls), the
   wire-shape HTTP stub test, ADR, README, CHANGELOG, version bump.

## Open questions

- None. (Considered and rejected: killing the turn's processes on `Esc` — the
  owner chose "leave it running, point at `:kill`"; a separate `poll_command` —
  `log_path` + `read_file` already cover following a running command.)

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-074)
- [x] Task card moved to `tasks/done/`

## References

- DC-074, DC-014, DC-015, DC-073; `plans/086-ai-surfaces-and-terminal-control.md`
  (part B); `scripts/smoke_terminal_control.py`.
