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
   "…for a POSIX shell. Reply with ONLY the command".
   **Corrected while implementing — this card's premise named the wrong shell.**
   The card said the suggestion is "run by `cmd.exe` (through the sidecar)". It
   is not: an accepted suggestion is written into the PTY as readline's kill-line
   plus the command (`history::insert_bytes`, the task 018 acceptance pattern
   used by `app.rs`'s ghost acceptance), so it runs in the **user's** shell —
   PowerShell on Windows, bash/zsh on unix. Nothing about it goes through the
   sidecar. The prompt must therefore name the resolved user shell
   (`terminal::pty::shell()`, DC-098's resolver), not a POSIX shell and not
   `cmd.exe`. Task 114 fixed the same "POSIX shell" claim in two other strings
   (`src/agent/prompt.rs`'s `shell_block`, `RunCommandTool::description`) where
   the sidecar *is* the runner and `cmd.exe` *is* correct; this is the third
   string, and the only one that is about the user's own shell.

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
   without duplicating a platform list in three places: reuse the seam that
   describes the *user's* shell — DC-098's resolver `terminal::pty::shell()` —
   rather than task 114's `sidecar::ai_shell_dialect()`, which describes the
   runner on the other side of the sidecar. A small pure helper maps the resolved
   program to the prompt's name for it. Off Windows the POSIX wording must be
   byte-identical to what shipped.
3. **No unix behaviour change**: on Linux and macOS the router's decisions must
   be byte-identical (the cmdlet list is gated to Windows, or the unix-relevant
   entries are proven identical).
4. Tests: a PowerShell cmdlet on Windows → `Route::Shell`; the same word inside
   a sentence → not shell; the ghost prompt names the resolved Windows shell
   (PowerShell in practice) and keeps its POSIX wording elsewhere; the named
   candidates of the card's three classes are asserted present, so a dropped list
   entry fails a test rather than a user; existing router tests untouched and
   green.
5. Verify on Windows both targets, on Linux (WSL) the full suite, and record the
   `Route::Shell`/assistant decision for each new cmdlet in the session summary.

## Definition of done

Status: **implemented on `main`** 2026-11-18, version **0.20.10**. Evidence below
was measured on the Windows 11 ARM64 reference machine.

- [x] `Set-Alias x y` typed at a Windows prompt runs in the shell, not the AI:
      an exhaustive test walks all 105 list entries in three shapes (bare, with
      arguments, with a flag) and asserts `Route::Shell`, and the invariant test
      asserts `route != Route::Ai` for every entry in both conversation states
      (mid-conversation the spacey rule may `Ask`, and `Ask` defaults to the shell
      on Enter).
- [x] Prose that begins with a cmdlet word still reaches the assistant:
      `Get-ChildItem find the log file I need?` → `Route::Ai`, and
      `Set-Location is the wrong name` → `Ask(AskReason::Sentence)` (DC-068
      unchanged).
- [x] The ghost text names the dialect its command will run in — and the card's
      premise named the wrong dialect. The acceptance path writes the suggestion
      into the PTY, so the runner is the user's shell: the prompt now names the
      resolved `terminal::pty::shell()` (PowerShell in practice) and the POSIX
      text is byte-identical off Windows.
- [x] Unix routing unchanged; Linux suite green: the list and the predicate are
      `#[cfg(windows)]`, `is_powershell_cmdlet` answers `false` off Windows, and
      the Linux suite matches the pre-change baseline (run in a worktree at this
      commit).
- [x] CHANGELOG + version 0.20.10; the card moves to `tasks/done/`.

## Session summary

Implemented 2026-11-18 on `main`, version **0.20.10** (one commit, no branch).

- **The list.** `POWERSHELL_CMDLETS` — 105 unique entries, `#[cfg(windows)]` —
  sits next to `SHELL_BUILTINS` and feeds one new predicate,
  `is_powershell_cmdlet`, which `route` now consults. Case-insensitive, because
  PowerShell itself is (`set-alias`, `GET-CHILDITEM` both route to the shell).
  `ghost::should_request` uses the same predicate, so a typed cmdlet no longer
  triggers a translation request either.
- **The rule, and its two deliberate exclusions**, live in the module doc: a
  plain-word alias is included only when it is PowerShell-only (`ls`, `cd`,
  `cat`, `kill`, `sleep`, `where`, `ps` are already built-ins, executables, or
  the prose rules' business), and `ni` is absent on purpose — it is
  `New-Item`'s alias *and* the Swedish word for "you", so a line starting with it
  must not become a command decision. `Verb-Noun` shape matching was rejected:
  it would swallow prose containing any hyphenated pair.
- **The card's premise was wrong, and the code proved it.** The card claimed an
  accepted ghost suggestion is run by `cmd.exe` through the sidecar. It is not:
  the acceptance path writes the command into the PTY
  (`history::insert_bytes`, the task 018 pattern), so it runs in the user's own
  shell. The prompt therefore names `terminal::pty::shell()` rather than
  `cmd.exe` — the same resolver DC-098 introduced, not 114's
  `sidecar::ai_shell_dialect()` (which describes the sidecar, correctly, for the
  two strings that really are about it). Recorded in the card and the CHANGELOG.
- **Decisions recorded (requirement 5).** All 105 entries → `Route::Shell` in all
  three shapes; none → `Route::Ai` in either conversation state; prose samples →
  `Route::Ai` / `Ask(Sentence)`; and off Windows the same words keep their
  pre-change decisions (`Set-Alias ll ls` → `Route::Ai`), asserted by a test that
  documents the old behaviour as the unix contract.
- **Two omissions caught before landing.** The exhaustive test caught a real one:
  `Get-ChildItem` — the most everyday cmdlet of all — was missing from the first
  transcription. Reviewing the sorted list against the card's three classes found
  four more (`Get-Command`, `Get-Help`, `Get-Member`, `Get-History`). Neither can
  recur silently now: a named-candidates test asserts the card's classes are
  present, and the invariant test walks whatever the list contains.
- **Verified**: arm64 + x64 `check --all-targets` clean, 4 pre-existing warnings
  and none in a touched file; full Windows suite **1505 passed / 0 failed /
  4 ignored** (1498 before + the 7 new tests); Linux suite identical to the
  baseline in a worktree at this commit; `cargo fmt` clean.

## References

- DC-044 (line router), DC-067 (alias routing), DC-098 (the prompt names the
  shell its commands run in), DC-025 (seams).
- 062 (PowerShell shell), 114 (the two prompt strings and the dialect line),
  118 (the alias parser and the report this came from).
- Code: `src/input/intent.rs`, `src/input/ghost.rs`, `src/agent/prompt.rs`,
  `src/sidecar/mod.rs` (`ai_shell_dialect`).
