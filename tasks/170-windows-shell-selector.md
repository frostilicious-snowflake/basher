# 170 — Windows shell styles: the selector and the bash branch

- **Type**: feature
- **Phase**: cross-platform (plan 113; tier 2 — Windows)
- **Status**: **Scoped — no implementation.** Every question is resolved in
  `plans/113-windows-bash-shell.md` (QUESTIONS CLOSED, 2026-11-28). This is plan
  card **113a** — the prerequisite for 171–174.
- **Origin**: owner request 2026-11-28 — *"Would it be possible to make the
  Windows version of basher behave like a Linux terminal (bash), but underneath
  connect to the Windows system? … I like route A. On Windows we'll therefore
  have two styles in basher — bash and cmd — so the user can choose. Make sure
  the user can do anything and everything on the bash route by calling
  powershell, and that the AI agent is aware of this."* Follow-up the same day:
  *"Why not PowerShell/bash instead of cmd/bash?"* — adopted; the second style
  is **PowerShell**, not cmd.
- **Depends on**: nothing. **Blocks**: 171, 172, 173, 174.

## Description

Give Basher's Windows build two user-selectable **shell styles**. A new config
key **`ui.windows_shell`** (`"bash"` | `"powershell"`, **default
`"powershell"`**) selects the branch taken by the single shell seam
(`src/terminal/pty.rs::shell_profile()`). The PowerShell branch *is* today's
resolver, unchanged; the new **bash branch** locates a real `bash.exe` and wires
live OSC 7 cwd tracking for it. Both styles are full-power and both track the
live cwd; **`cmd` is not a style** (reachable by invocation, and still the agent's
tool shell). The "never fail the spawn" contract (DC-098) holds: an unlocatable
bash falls back to PowerShell with a one-time notice.

## Architecture

- The shell is **one function**: `shell_profile()` returns
  `ShellProfile { program, args, osc7 }`. Every downstream seam — ConPTY spawn
  (`spawn_profile()`), the DSR cursor handshake (`DsrDetector`), the OSC 7
  scanner (`shell_integration.rs::Osc7Scanner`), the reader thread, exit
  detection (`Pty::exited()`) — is shell-agnostic and is reused **unchanged**
  (DC-025, DC-098).
- **Config**: `ui.windows_shell` (default `"powershell"`) and
  `ui.windows_bash_path` in `src/config/mod.rs`; unknown/blank values fall back
  to the default (no error).
- **Integration**: `pty.rs::write_integration_script()` writes
  `shell-integration.ps1` today. The bash branch writes a **`shell-integration.sh`**
  (a `chpwd` hook plus a `PROMPT_COMMAND` emitting the same
  `ESC ] 7 ; file:///C:/…`) and points `BASHER_SHELL_INTEGRATION` at it. MSYS2
  reports the cwd as `/c/Users/…`, so the wrapper maps it with
  `cygpath -w "$PWD"` before emitting — the existing scanner then yields
  `C:\Users\…` unchanged.
- **Bash discovery order**: `ui.windows_bash_path` → a real bash on `PATH`
  (Git-for-Windows / MSYS2 `usr/bin`; **skip** WSL's
  `C:\Windows\System32\bash.exe`) → a Basher-managed MinGit install (card 174) →
  fall back to PowerShell. Found → `ShellProfile { program: <bash.exe>, args:
  <interactive + integration>, osc7: true }`.
- No `cfg` reaches app code: the Windows style is resolved inside the seam.

## Requirements

1. `ui.windows_shell` selects the style; `"powershell"` remains **byte-for-byte**
   today's behaviour.
2. Bash is located in the stated order; WSL's `System32\bash.exe` is skipped.
3. A found bash spawns with the generated `shell-integration.sh` sourced and
   `osc7: true`; the live cwd tracks `cd` through OSC 7.
4. A missing bash falls back to PowerShell with a **one-time notice** ("bash not
   found — install Git for Windows; using PowerShell"); the spawn never fails.
5. `ui.windows_bash_path` overrides discovery when set and valid.
6. Pure helpers (candidate filtering, the `/c/…` → `file:///C:/…` conversion)
   are unit-testable on any platform.

## Implementation plan

1. Add `ui.windows_shell` (`"powershell"` default) and `ui.windows_bash_path` to
   config, with parse/validate (unknown → default).
2. Add the bash branch to `shell_profile()` with the discovery chain; factor the
   candidate filter (WSL skip) and the URI conversion into pure functions.
3. Add the bash `shell-integration.sh` constant and wire
   `write_integration_script()`; add the `chpwd`/`cygpath` conversion.
4. Add the not-found PowerShell fallback + the one-time notice.
5. Unit tests: config default/round-trip; the resolver order over injected
   candidates; the WSL skip; the cwd-URI conversion.

## Open questions

None — all resolved in plan 113 (default PowerShell; `ui.windows_shell`;
provisioning order; the agent copy).

## Definition of done

- [ ] On Windows, `ui.windows_shell="bash"` spawns a real bash with live OSC 7
      cwd; `="powershell"` is unchanged.
- [ ] A missing bash falls back to PowerShell with a one-time notice; the spawn
      never fails.
- [ ] Unit tests (config, resolver order, WSL skip, URI conversion) pass.
- [ ] **Verified on Windows** — this code is `#[cfg(windows)]`-gated and is
      neither compiled nor exercised by the Linux suite; on Linux use
      `cargo check --target x86_64-pc-windows-gnu` as the compile gate.
- [ ] `cargo fmt --check` clean; version bumped per `AGENTS.md`.
- [ ] Session summary in `CHANGELOG.md` `[Unreleased]`; card moved to
      `tasks/done/`; working tree clean.

## References

- `plans/113-windows-bash-shell.md` (the umbrella; DC-113 text).
- DC-025 (portability tiers, named seams), DC-098 (the shell is resolved once;
  the agent knows its tool shell), DC-050 (settings parity), DC-034 (single
  self-contained artifact).
- `src/terminal/pty.rs`, `src/terminal/shell_integration.rs`, `src/config/mod.rs`.
- Cards 171 (settings parity), 172 (agent awareness), 173 (docs + smoke),
  174 (bash provisioning).
