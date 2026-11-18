# 118 — Windows: PowerShell aliases and functions reach the router

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060, S2 follow-up)
- **Origin**: split out of 062 (owner: "full parity, well-scoped cards",
  2026-11-18). Without this, every Windows alias and profile function is
  misrouted to the assistant exactly as bash's were before DC-067.
- **Depends on**: 062 (PowerShell is the shell).

## Description

Teach `src/input/shell_defs.rs` to read PowerShell profiles and learn
`Set-Alias`/`New-Alias` and `function` names, so a line that starts with a
profile-defined name goes to the shell instead of the assistant.

## Current state (verified 2026-11-18)

- `src/input/shell_defs.rs:24-37` — `BASH_FILES`, `ZSH_FILES`, `FISH_FILES`
  relative to `$HOME`; PowerShell has no list.
- `src/input/shell_defs.rs:63-75` — `rc_files(shell)` matches on the shell's
  file name (`zsh`, `fish`, else bash). A Windows shell path
  (`…\powershell.exe`, `…\pwsh.exe`) falls into the bash branch and reads
  `~/.bashrc`, which does not exist — silently empty, so **every** alias routes
  to the AI.
- `src/input/shell_defs.rs:86-92` — `names_in` parses the POSIX shapes
  (`alias name=value`, `name() {`, `function name {`).
- `src/input/shell_defs.rs:94+` — `learn` handles definitions typed at the
  prompt during the session (same POSIX shapes).

## Architecture

- **DC-067** — aliases must route to the shell; the parser is pure, lexical,
  over-approximating, and never executes the rc. All of that carries over.
- **DC-025** — the platform list lives in this module only.

## Requirements

1. PowerShell profile paths (absolute, not `$HOME`-relative):
   - PS 7: `<Documents>\PowerShell\Microsoft.PowerShell_profile.ps1` and
     `<Documents>\PowerShell\profile.ps1`
   - PS 5.1: `<Documents>\WindowsPowerShell\Microsoft.PowerShell_profile.ps1`
     and `…\profile.ps1`
   - `Documents` comes from the `dirs` crate (`document_dir()`), not
     `home/Documents` — OneDrive redirection and localized folder names make
     the naive join wrong.
   Keep the existing `rc_files()` API for unix; add an absolute-path resolver
   used when the shell is PowerShell, so nothing else changes.
2. `names_in` learns PowerShell shapes in the same pass (one parser, both
   dialects, no shell-specific second entry point):
   - `Set-Alias name cmd`, `Set-Alias -Name name -Value cmd`, `New-Alias …`,
     and the `sal`/`nal` aliases of those;
   - `function name {`, `function global:name {`, `function name() {`,
     `filter name {`;
   - ignore `#` comments and strings that merely contain those words.
3. Session-typed definitions: `Set-Alias x cmd` typed at the prompt teaches the
   router immediately (`learn`), matching how `alias x=cmd` already does.
4. Tests: table-driven cases for each shape, a comment/string false-positive
   case, and a profile-path test with an injected `Documents` directory. No
   real `$PROFILE` read in tests.
5. Module docs state the limitation: aliases created by `Import-Module` or by
   `Set-Alias` inside a script we cannot see are not discovered; the
   `command not found` seam (062) remains the safety net in the other
   direction.
6. CHANGELOG `[Unreleased]`; version bump per AGENTS.md (feature → minor).

## Implementation plan

1. Add the PowerShell profile resolver + `dirs::document_dir()`.
2. Extend `names_in`/`learn` with the PowerShell shapes; table tests.
3. Wire `names(shell, home)` to choose the resolver on Windows/PowerShell; test
   the routing decision end-to-end (a fake profile defining `ll` → the router
   sends `ll` to the shell).
4. Verify on a real machine: define `function ll { Get-ChildItem }` in the
   profile, restart, type `ll` — it must run in the shell, not go to the AI.
5. CHANGELOG + version; move the card.

## Open questions

- `Set-Alias -Option ReadOnly` and `Remove-Alias` — honour removal, or treat as
  an over-approximation (keep the name)? Recommend over-approximate (DC-067's
  rule): a name that no longer exists falls through to the seam, which is
  recoverable; a name that goes to the AI wrongly is not.
- AllUsers profiles (`%ProgramFiles%\PowerShell\7\profile.ps1`,
  `%SystemRoot%\System32\WindowsPowerShell\v1.0\profile.ps1`): read them too?
  Recommend yes, best-effort — they are where corporate aliases live.

## Definition of done

- [x] Profile aliases and functions route to the shell on Windows — the parser,
      the profile resolver and the routing decision are unit-tested with
      injected bases and a temp profile (`intent::route` → `Route::Shell`).
      **Not verified against a live profile**: this machine has no PowerShell
      profile at all (all four `$PROFILE` paths absent), and the implementer
      deliberately did not create one in the user's OneDrive Documents
- [x] Session-typed `Set-Alias` routes immediately — `learn` matches it. See the
      gap in the session summary: the *line router* still does not know
      PowerShell cmdlets, so a typed `Set-Alias` reaches the assistant
- [x] POSIX parsing unchanged (all 11 pre-existing tests pass untouched)
- [x] Pure tests for every shape; no real profile read in tests
- [x] CHANGELOG + version 0.20.4; card keeps a status line and moves to
      `tasks/done/` only when the branch merges

## References

- DC-067 (alias routing), DC-044 (line router), DC-025 (seams).
- 062 (PowerShell shell + seam needle). 123 (the line-router gap this card's
  reports surfaced).

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **One file**: `src/input/shell_defs.rs`, +510/−37. `names(shell, home)`'s
  signature is unchanged, so `src/app.rs`'s call site stayed untouched.
- **Resolver**: `dirs::document_dir()` + `%ProgramFiles%`/`%SystemRoot%` give
  PowerShell's six profile paths in its own read order; the pure part takes
  injected bases, so tests never read a real profile. Verified on this machine
  that `dirs::document_dir()` really is the OneDrive-redirected
  `C:\Users\khash\OneDrive\Documents` — a `home/Documents` join would have read
  the wrong folder, which is exactly why the card specified the `dirs` lookup.
- **Parser**: one lexical pass, both dialects. PowerShell keywords are matched
  case-insensitively (PowerShell is), POSIX keywords stay case-sensitive, and a
  statement starts at a line start or `;` — deliberately not `{`, which keeps
  the POSIX output byte-identical. `Remove-Alias`/`-Option ReadOnly` are
  over-approximated per the card's recommendation.
- **Notable finding (carded as 123)**: a `Set-Alias ll ls` line typed at the
  prompt is still routed to the *assistant*, because `intent::route` knows
  neither PowerShell cmdlets nor `Set-Alias`, and the line has no shell
  operator. `learn` does fire, so the router learns a name PowerShell never
  defined. Fixing it means a Windows-gated cmdlet list in `intent.rs` — a file
  outside this card's scope, and one where a global addition would change unix
  behaviour.
- **Unverified**: live routing in the TUI (no profile on this machine, and no
  interactive session was driven); PowerShell Core on unix
  (`~/.config/powershell/…`) is not read; the `cmd.exe` fallback keeps the bash
  fallback list.
