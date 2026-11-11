# 064 — Fix pasted-line routing and the shell's startup directory

- **Type**: bugfix
- **Phase**: Phase 4
- **Origin**: Owner report (2026-11-11): (1) asking Basher a pasted question
  reached the assistant as only its first word — the owner's paste showed
  `can you read README.md and summarize it for me?` answered with *"all I see
  is 'can'"*; (2) Basher always opened its shell in `$HOME` instead of the
  directory it was launched from.

## Description

Two independent defects.

**1. A pasted line is not mirrored, so intent routing never sees it.** Basher
enables bracketed paste on its own terminal (well, the parent shell leaves it
on), so a paste arrives as a single crossterm `Event::Paste(text)`. The paste
handler wrote the bytes to the PTY but never fed the `LineWatcher`, so on
`Enter` the mirror had no line: `take_submitted_line()` returned `None`, the
pre-shell router (DC-044) was skipped, bash ran the pasted text, printed
`command not found` for its first word, and the 127 seam's fallback
(`input_for_seam(None, "can")`) started a turn whose input was the bare first
word. Reproduced: a bracketed paste of the phrase makes the stub LLM receive
exactly `can`.

**2. The shell starts in `$HOME`.** `portable_pty::CommandBuilder::as_command`
falls back to the user's home directory for the child's working directory when
`cwd` is not set:

```rust
let dir: &OsStr = self.cwd.as_ref()... .unwrap_or(home.as_ref());
cmd.current_dir(dir);
```

Basher never called `cmd.cwd(...)`, so the embedded shell always started in
`$HOME` regardless of where Basher was launched. Reproduced: launching Basher
from a temp directory and running `pwd` in the shell reports `/home/<user>`.

## Architecture

- `src/input/builtins.rs` — `LineWatcher` (the readline mirror).
- `src/app.rs` — the `Event::Paste` handler (shell branch) and the pre-shell
  intent routing (`input::intent::route`, DC-044).
- `src/terminal/pty.rs` — the PTY spawn seam (DC-025: OS-specific behaviour
  lives here). `portable-pty` 0.9 `CommandBuilder::as_command`.
- `basher.sh` — `cd "$(dirname "$0")"` changed the launch directory before
  `exec`, so the shell inherited the repo directory rather than the caller's.

## Requirements

1. A pasted (bracketed-paste) line reaches the assistant as the whole line, not
   its first word — via the same DC-044 routing as typed input.
2. A paste that cannot be mirrored (it contains a line break or other control
   character, or the mirror is already disarmed) must not falsely route; it
   degrades to today's behaviour (shell, then the 127 seam).
3. The embedded shell starts in the directory Basher was launched from.
4. `basher.sh` must not change the caller's working directory.
5. No regression: typed input, `:`-commands, ghost text, AI mode, app mode.

## Implementation plan

1. Add `LineWatcher::observe_paste` (append when armed; disarm on a control
   character) + unit tests.
2. Call it from the shell branch of the `Event::Paste` handler in `app.rs`.
3. Set `cmd.cwd(<Basher's current dir>)` in `Pty::spawn` (via a testable
   `spawn_in`) + a unit test that the shell starts in the given directory.
4. Rewrite `basher.sh` to build in the script directory but `exec` from the
   caller's directory.
5. Extend `scripts/smoke_intent_routing.py` with a bracketed-paste check.
6. Update `CHANGELOG.md` and record the paste-mirror decision.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## References

- DC-044 (route the line before the shell), DC-018 (the conservative mirror),
  DC-025 (portable core, named seams), DC-013 (PTY spawn env passthrough).
