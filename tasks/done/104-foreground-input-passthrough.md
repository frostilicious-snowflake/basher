# 104 — A foreground program's input never reaches the assistant

- **Type**: bugfix (**security**)
- **Phase**: Phase 3 — routing/trust (repairs DC-044's router).
- **Status**: **Done** (0.7.2, DC-083).
- **Origin**: owner, live — *"A command like `scp test.txt root@192.0.2.10:/tmp/`
  correctly leads to the password prompt. I write my password and press enter and
  the next thing I know my password is interpreted as a non-command sent to the
  AI which shows me the password in plain sight and asks what it means! WHAT THE
  FUCK? This must never happen! Find the root cause and also make sure we don't
  have similar issues elsewhere!"*

## Description

While a foreground program (`scp`, `ssh`, `sudo`, `passwd`, `cat`, a REPL, a
script) owns the terminal, every typed line and paste is *that program's* input
and must never be mirrored, routed to the assistant, or fed to ghost text. The
line watcher assumed every armed typed line was the shell's readline; the fix
asks the tty who owns it.

## Requirements

1. The router sees only lines typed at the shell's own prompt.
2. Typed input and pastes while a foreground job owns the tty are forwarded
   verbatim, never mirrored, never routed, never sent to a model (router *or*
   ghost).
3. The mirror is re-armed only when the shell regains the foreground (a fresh
   prompt).
4. No new config; the pre-existing behaviour is preserved where the platform
   cannot answer.

## Implementation plan

1. `Pty::shell_owns_foreground()` — `tcgetpgrp` (via `process_group_leader`)
   vs. the shell pid; `true` when unknown.
2. `App::sync_foreground` before every event: disarm (and abort ghost) while a
   job owns the tty; re-arm at a fresh prompt.
3. `Event::Key` passthrough branch (`!app.shell_foreground`) using the app-mode
   key policy; the same gate in `Event::Paste`.
4. Tests: the pty foreground-group test, the watcher regression test, and a
   stdlib-only PTY smoke whose leak check fails on the previous build.
5. Version `0.7.1` → `0.7.2`; CHANGELOG (Fixed + bump); DC-083; README note.

## Definition of done

- [x] Code written and run
- [x] `cargo test` 1321 passed / 0 failed / 3 ignored; `cargo fmt --check` clean
- [x] `scripts/smoke_foreground_passthrough.py` 4/4 **with the fix**; the leak
      check **fails against the previous build** (`leaked=True`)
- [x] CONVENTIONS.md rules respected (no `unwrap`, no new config)
- [x] ADR: DC-083
- [x] Session summary in CHANGELOG.md `[Unreleased]`
- [x] Version bumped `0.7.1` → `0.7.2` (a bugfix)

## References

- DC-044 (route before the shell), DC-067/DC-068/DC-080 (the router's signals),
  DC-047 (the app-mode keyboard policy this reuses), DC-078 (chords).
- `src/input/builtins.rs` (`LineWatcher`), `src/app.rs` (the key/paste handlers,
  `sync_foreground`), `src/terminal/pty.rs` (`shell_owns_foreground`).
- Residual gap: a shell builtin that reads the line in the interactive shell
  (`read -p`, `select`) keeps the shell in the foreground; a prompt-prefix guard
  is the candidate follow-up.
