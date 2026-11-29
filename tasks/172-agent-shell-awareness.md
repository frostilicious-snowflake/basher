# 172 — The agent becomes aware of the Windows shell style

- **Type**: feature
- **Phase**: cross-platform (plan 113; tier 2 — Windows)
- **Status**: **Scoped — no implementation.** Resolved in
  `plans/113-windows-bash-shell.md`; the prompt copy is approved. This is plan
  card **113c**.
- **Origin**: plan 113 — *"Make sure the user can do anything and everything on
  the bash route by calling powershell, and that the AI agent is aware of this."*
- **Depends on**: 170 (the style the agent must reflect).

## Description

Make the assistant aware of which shell the **user** is in. Today the prompt does
the opposite of what is wanted: on Windows it tells the model to *avoid*
PowerShell syntax — correct only for the `cmd.exe` **tool** shell — and never
names the user's interactive shell. Make `sidecar::ai_shell_dialect()` a function
of `ui.windows_shell`, and make the `shell_block` in `src/agent/prompt.rs`
**per-style** (copy approved 2026-11-28):

- **bash route** — *"The user's shell is bash (Linux-style). Your own
  `run_command` commands run in `cmd.exe` (the tool shell). For native-Windows
  work — registry, .NET, WMI, services, PowerShell cmdlets — run
  `powershell -Command \"…\"`; PowerShell is always present and reaches the whole
  Windows surface. POSIX/bash tools are also available as `bash`."*
- **PowerShell route** — *"The user's shell is PowerShell. Your `run_command`
  commands still run in `cmd.exe` (the tool shell); to use PowerShell from there,
  run `powershell -Command \"…\"`. POSIX tools are available as `bash` when
  installed."*
- **Both** — the existing "never PowerShell syntax on Windows" line becomes
  **shell-conditional** (PowerShell syntax is exactly what the escape hatch
  needs).

The tool shell itself stays `cmd.exe` (DC-098) — this change is prompt/context
only, and it lives in the platform seam so no `cfg` reaches app code (DC-025).

## Architecture

- `src/sidecar/mod.rs::ai_shell_dialect()` — becomes style-aware (was a static
  `"os: windows, shell: cmd.exe"`).
- `src/agent/prompt.rs` (`shell_block`) — the per-style paragraphs + the
  conditional "never PowerShell" line.
- `run_command`'s shell is unchanged: upstream `WinPtyRunner` reads `COMSPEC`.

## Requirements

1. `ai_shell_dialect()` reflects the active Windows style.
2. The bash-route and PowerShell-route paragraphs (as approved).
3. The "never PowerShell" line is present only where it is true (the `cmd.exe`
   tool shell), never contradicting the `powershell` escape hatch.
4. Both routes state that `powershell` is the way to the full Windows surface.
5. No `cfg` in app code — the seam supplies the dialect.

## Implementation plan

1. Make `ai_shell_dialect()` a function of `ui.windows_shell`.
2. Add the per-style `shell_block` paragraphs.
3. Make the "never PowerShell" wording shell-conditional.
4. Unit tests: the `powershell` line is present for each style; the "never
   PowerShell" line is conditional; the dialect matches the style.

## Open questions

None — the copy is approved.

## Definition of done

- [ ] The prompt names the user's shell, the `cmd.exe` tool shell and the
      `powershell` escape hatch, per style.
- [ ] Unit tests assert the `powershell` line and the conditional
      "never PowerShell" line.
- [ ] **Verified on Windows** (the dialect is Windows-gated; on Linux the unix
      dialect is what runs).
- [ ] `cargo fmt --check` clean; version bumped per `AGENTS.md`.
- [ ] Session summary in `CHANGELOG.md` `[Unreleased]`; card moved to
      `tasks/done/`; working tree clean.

## References

- `plans/113-windows-bash-shell.md`; DC-025, DC-098.
- `src/sidecar/mod.rs`, `src/agent/prompt.rs`.
- Card 170 (the style).
