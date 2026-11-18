# 123 — Windows: the line router does not know PowerShell cmdlets

- **Type**: fix (Windows parity, routing)
- **Phase**: cross-platform (plan 060, S2 follow-up)
- **Origin**: found 2026-11-18 by the task-118 implementer, from the seed in task
  114's report — *"`src/input/ghost.rs:52` carries the same unqualified POSIX
  claim"*. Captured here rather than folded into 118, whose scope was the alias
  parser.
- **Depends on**: 062 (PowerShell is the shell), 118 (profile aliases are
  parsed).
- **Scope**: `src/input/intent.rs` (the shell-command list), `src/input/ghost.rs`
  (the prompt's dialect claim), plus tests. Do not change unix routing.

## Description

Two Windows-side routing defects, both consequences of the router being written
for a POSIX shell:

1. **A typed PowerShell cmdlet is misrouted to the assistant.** `intent::route`
   (`src/input/intent.rs`) sends a line to the shell when its first word is a
   PATH executable, a listed shell built-in (`SHELL_BUILTINS`), a path-shaped
   token, or a name the shell defines (DC-067). `Set-Alias` is none of those and
   the line carries no shell operator, so `Set-Alias ll ls` — a user defining an
   alias, exactly the thing 118 just taught the router to *read* — is handed to
   the AI instead. The AI then runs it through `cmd.exe`, where it does not
   exist, and the user's intent is lost. `Get-Command`, `Set-Location` and the
   other everyday cmdlets are in the same class.
2. **The ghost text promises a POSIX shell.** `src/input/ghost.rs:52` asks for
   "…for a POSIX shell. Reply with ONLY the command" — on Windows the suggested
   command is then run by `cmd.exe` (through the sidecar), which is not a POSIX
   shell. Task 114 fixed the same claim in two other strings
   (`src/agent/prompt.rs`'s `shell_block`, `RunCommandTool::description`); this
   is the third.

## Requirements

1. A **Windows-gated** list of cmdlets/aliases the router treats as shell
   commands, next to the existing `SHELL_BUILTINS`. Decide the set by the rule
   the router already uses — "would a user plausibly type this expecting the
   shell, and would treating it as shell cost us a legitimate question?" — and
   state the rule and the list in the module doc. `Set-Alias`/`New-Alias`/
   `Remove-Alias`, the navigation and inspection cmdlets, and PowerShell's
   `Set-Variable`-class statements are the obvious candidates; prose that merely
   starts with one of these words must still be answerable (`is the alias
   working?` is a question, not a command).
2. `ghost.rs`'s prompt must name the dialect the command will actually run in,
   without duplicating a platform list in three places: reuse the seam task 114
   added (`sidecar::ai_shell_dialect()`) or a small shared helper, so the string
   is platform-complete the way DC-098's `shell_block` now is.
3. **No unix behaviour change**: on Linux and macOS the router's decisions must
   be byte-identical (the cmdlet list is gated to Windows, or the unix-relevant
   entries are proven identical).
4. Tests: a PowerShell cmdlet on Windows → `Route::Shell`; the same word inside
   a sentence → not shell; the ghost prompt names `cmd.exe` on Windows and keeps
   its POSIX wording elsewhere; existing router tests untouched and green.
5. Verify on Windows both targets, on Linux (WSL) the full suite, and record the
   `Route::Shell`/assistant decision for each new cmdlet in the session summary.

## Definition of done

- [ ] `Set-Alias x y` typed at a Windows prompt runs in the shell, not the AI
- [ ] Prose that begins with a cmdlet word still reaches the assistant
- [ ] The ghost text names the dialect its command will run in
- [ ] Unix routing unchanged; Linux suite green
- [ ] CHANGELOG + version; card keeps a status line until the branch merges

## References

- DC-044 (line router), DC-067 (alias routing), DC-098 (the prompt names the
  shell its commands run in), DC-025 (seams).
- 062 (PowerShell shell), 114 (the two prompt strings and the dialect line),
  118 (the alias parser and the report this came from).
- Code: `src/input/intent.rs`, `src/input/ghost.rs`, `src/agent/prompt.rs`,
  `src/sidecar/mod.rs` (`ai_shell_dialect`).
