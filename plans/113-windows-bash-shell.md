# Plan 113 — Windows shell styles: bash and PowerShell

> **Status: QUESTIONS CLOSED (2026-11-28)** — every open question is resolved and
> the plan is ready to implement. The working card labels are **113a–113e**;
> they receive real `tasks/NNN-*.md` numbers (the next free block, 168+) at
> kickoff. **DC-113** is recorded in `DECISIONS.md` and
> `DECISIONS-ARCHIVE.md` at implementation kickoff (the section at the bottom is
> its final text).
>
> Resolved on 2026-11-28 (owner):
> 1. **Default is PowerShell; bash is opt-in** — preserves today's behaviour and
>    needs no external dependency by default.
> 2. **Config key `ui.windows_shell`** = `"bash"` | `"powershell"`; settings row
>    label **"Windows shell"**.
> 3. **Bash provisioning** — resolve in order: `ui.windows_bash_path` override →
>    a real bash on `PATH` (Git-for-Windows / MSYS2; **not** WSL's
>    `System32\bash.exe`) → a **Basher-managed MinGit** install (card 113e) →
>    fall back to PowerShell with a one-time notice. When bash is absent the UI
>    offers **both** "install Git for Windows" (notice + link) and "let Basher
>    install bash" (managed).
> 4. **Agent-prompt copy** — approved as written (see "The AI agent becomes
>    aware").
>
> This plan previously read "NOT LOCKED"; the direction was agreed then and the
> specifics are now settled, so it is no longer a draft.

Owner request 2026-11-28: *"Would it be possible to make the Windows version of
basher behave like a Linux terminal (bash), but underneath connect to the
Windows system? … I like route A. On Windows we'll therefore have two styles in
basher — bash and cmd — so the user can choose. Make sure the user can do
anything and everything on the bash route by calling powershell, and that the
AI agent is aware of this."* Follow-up the same day: *"Why not PowerShell/bash
instead of cmd/bash?"* — adopted; the second style is **PowerShell**, not cmd.

This plan gives Basher's Windows build two user-selectable shell styles:
**bash** (Linux-style) and **PowerShell** (the modern native Windows shell). The
shell stays a pluggable seam (`src/terminal/pty.rs::shell_profile`); everything
downstream (ConPTY spawn, the cursor handshake, OSC 7 cwd, the reader thread,
exit detection) already handles *any* child and is reused unchanged.

## Goal

On Windows, the user chooses one of two shell styles:

- **bash** — a Linux-style shell (real `bash.exe` via MSYS2 / Git for Windows):
  bash syntax, coreutils, POSIX paths. The "feels like bash" identity the crate
  already claims (`Cargo.toml` description).
- **PowerShell** — the modern native Windows shell (`pwsh` / Windows PowerShell
  5.1): the full Windows surface natively (registry, .NET, WMI, services,
  cmdlets). This is what Basher already does today, preserved.

Both styles are **full-power** and both have **live cwd tracking** (OSC 7). The
**bash route is complete**: from it the user can do *anything* the Windows
system offers by invoking native programs — above all `powershell` — so bash is
not a lesser shell, it is bash *plus* full reach to Windows. **`cmd` is not a
top-level style**: it is the weakest shell on Windows (the one you would
immediately escape from), it is reachable by invoking `cmd` from either style,
and it remains the AI agent's separate `run_command` tool shell (a distinct
concern). The **AI agent is aware of all this**: its prompt names the user's
shell, the `cmd.exe` tool shell its own `run_command` lands in, and the
`powershell` escape hatch, so it never tells the user "you can't do X" when
`powershell` can.

## Why bash + PowerShell, not bash + cmd

The owner's original framing was bash + cmd; the follow-up question
("why not PowerShell/bash?") is the better design, for four reasons:

- **Both are full-power; cmd is the weakest link.** The requirement is "the
  user can do *anything*." cmd is the least capable shell on Windows (weak
  variables, no object pipeline); a cmd style is one where you reach for
  `powershell` immediately. bash + PowerShell makes both styles complete: bash
  reaches Windows via `powershell`, PowerShell *is* the Windows surface.
- **Both have live cwd; cmd doesn't.** Basher already gives PowerShell OSC 7 cwd
  tracking (`shell-integration.ps1`); cmd has none (`osc7: false`, `cwd()` →
  `None`). bash + PowerShell keeps live cwd in both styles; bash + cmd loses it
  in the cmd style.
- **PowerShell is the modern native shell, and already Basher's default.** The
  crate is "a *modern* terminal"; `cmd` (1980s) is the odd counterpart.
  PowerShell is the natural "Windows-style" to bash's "Linux-style," and keeping
  it is *additive* — it preserves the working PowerShell default instead of
  replacing it with the degraded cmd fallback.
- **Reliability is a tie.** Windows PowerShell 5.1 ships with every supported
  Windows (exactly why the current resolver uses it as choice #2), so "cmd is
  more reliably present" is not a real argument.

## Current state (Windows wiring, audited 2026-11-28)

Basher is a PTY-backed terminal emulator; on Windows the PTY is **ConPTY**
(`portable_pty::native_pty_system`). The shell is a single seam. The
Windows-specific parts, all behind named seams (DC-025):

| Concern | Location | Today (Windows) |
|---|---|---|
| Shell selection | `src/terminal/pty.rs::shell_profile()` | PowerShell-first: `pwsh.exe` → `powershell.exe` → `%COMSPEC%` (cmd) |
| Spawn | `pty.rs::spawn_profile()` | ConPTY + `CommandBuilder`; cwd pinned, full env passthrough, `TERM=xterm-256color` |
| Cursor handshake | `pty.rs::DsrDetector` | Answers ConPTY's `ESC[6n` with `ESC[1;1R` (PS 5.1/7 and cmd all send it) |
| cwd reporting | `pty.rs::write_integration_script()` + `shell_integration.rs::Osc7Scanner` | `shell-integration.ps1` wraps `prompt` to emit `ESC ] 7 ; file:///C:/…`; the scanner parses it. cmd → `None` |
| Exit detection | `pty.rs::Pty::exited()` | Polls child liveness (`OpenProcess` + `WaitForSingleObject`); the ConPTY pipe stays open |
| Wake pipe | `terminal/wake.rs` | No-op off unix → the main loop uses timeout polling (tier-3 gap) |
| Liveness guard | `terminal/liveness.rs` | No-op off unix |
| Raw mode / console | `app/terminal.rs` | crossterm raw mode; restore via a fresh stdout handle; `FlushConsoleInputBuffer` |
| Signals | `app/terminal.rs` | `SetConsoleCtrlHandler` (no POSIX signals) |
| stderr | `main.rs::StderrLog` | `SetStdHandle(STD_ERROR_HANDLE, file)` |
| Sidecar teardown | `sidecar/mod.rs`, `sidecar/guard.rs` | Process-tree walk + `TerminateProcess`; the guard polls the owner's liveness |
| Agent tool shell | `sidecar::ai_shell_dialect()` | `"os: windows, shell: cmd.exe"` — the AI's `run_command` runs in `cmd.exe` (upstream `WinPtyRunner` reads `COMSPEC`), **not** the user's shell (DC-098) |

The load-bearing facts for this plan:

- **The shell is one function.** `shell_profile()` returns a
  `ShellProfile { program, args, osc7 }`. Adding bash = adding a branch; the
  PowerShell branch is the *existing* resolver. Every downstream seam is
  shell-agnostic.
- **OSC 7 is a byte-stream protocol.** The scanner is pure and platform-agnostic;
  any shell that emits `ESC ] 7 ; file:///C:/…` works. A bash `chpwd` wrapper
  joins the existing PowerShell one.
- **The agent's tool shell is separate and fixed at `cmd.exe`** on Windows.
  Changing the user's interactive shell does not change it. The change to the
  agent is *prompt/context*, not the tool shell.
- **ConPTY + MSYS2 bash is a proven combination** (Windows Terminal runs Git
  Bash over ConPTY daily).

## The design

### Two styles, one escape hatch

The user picks **bash** or **PowerShell**. Both reach the full Windows system:

- **bash**: POSIX tools (`ls`, `grep`, `sed`, …) and bash syntax work natively;
  `powershell` / `powershell.exe` (and any `.exe`) is on `PATH` through MSYS2's
  view of the Windows directories, so the registry, WMI, .NET, services and
  cmdlets are all one `powershell -Command "…"` away.
- **PowerShell**: the native modern shell; the full Windows surface directly.
  This is Basher's current default, unchanged.
- **cmd**: not a style. Reachable by typing `cmd` from either; and the agent's
  `run_command` tool shell (unchanged).

### The shell selection in `shell_profile()`

Resolution order, preserving the "never fail the spawn" contract (DC-098):

1. Style = **bash**: locate bash, in this order —
   1. **`ui.windows_bash_path`**, if set;
   2. a **real bash on `PATH`** (Git-for-Windows / MSYS2 `usr/bin`). **Skip**
      WSL's `C:\Windows\System32\bash.exe`: it is a Linux VM, not a
      POSIX-on-Windows shell, and WSL is out of scope (below);
   3. a **Basher-managed MinGit** install (card 113e), when present.
   Found → `ShellProfile { program: <bash.exe>, args: <interactive + integration>,
   osc7: true }`. **Not found** → offer the install choices (card 113e) and fall
   back to **PowerShell** (the default) with a one-time notice ("bash not found —
   install Git for Windows; using PowerShell").
2. Style = **PowerShell**: the current PowerShell-first resolver (`pwsh.exe` on
   `PATH` → `powershell.exe`), `osc7: true` + `shell-integration.ps1`; `cmd`
   only as a last resort if no PowerShell is present at all (existing
   behaviour).

The `osc7` flag drives the integration script. For bash,
`write_integration_script()` writes a **`shell-integration.sh`** (a `chpwd` hook
plus a `PROMPT_COMMAND` that emits the same `ESC ] 7 ; file:///C:/…` the
PowerShell wrapper does) and points `BASHER_SHELL_INTEGRATION` at it; the spawn
sources it. The key detail: MSYS2 reports the cwd as `/c/Users/…`, so the wrapper
converts it to a Windows-style URI (`cygpath -w "$PWD"` → `file:///C:/Users/…`)
before emitting — the existing scanner then yields `C:\Users\…` unchanged. The
PowerShell branch keeps the existing `shell-integration.ps1` verbatim.

### Bash provisioning (card 113e)

When bash is not already on `PATH`, the user is offered **both** routes, from the
wizard and from `:settings` (parity, DC-050):

- **Install Git for Windows** — a notice plus a link to the official download
  page (or `winget install Git.Git`); the user manages the system install.
- **Let Basher install bash** — download Git for Windows' **MinGit** zip into
  Basher's managed sidecar directory, sha256-verify, extract and promote it, and
  point the bash style at `<dir>/usr/bin/bash.exe`. This reuses the existing
  `sidecar/release` download → verify → extract → promote flow (the same one the
  llama.cpp runtime uses); no administrator rights, and teardown follows the
  sidecar guard. It is **not** a bundle — nothing ships in the artifact — so it
  respects DC-034.

No third-party package manager is required for either route.

### The AI agent becomes aware (it is not today)

Today the prompt does the **opposite** of what is wanted: on Windows it tells the
model to *avoid* PowerShell syntax (`src/agent/prompt.rs`: "never PowerShell
syntax on Windows") — correct only for the `cmd.exe` tool shell, and it never
mentions that the user's shell is bash or PowerShell. The plan updates two
things, both in the platform seam so no `cfg` reaches app code (DC-025):

- **`sidecar::ai_shell_dialect()`** — becomes a function of the user's chosen
  Windows style, not a static `cmd.exe` string.
- **The `shell_block` in `src/agent/prompt.rs`** — names the user's interactive
  shell and the escape hatch, per style (copy approved 2026-11-28):
  - **bash route**: *"The user's shell is bash (Linux-style). Your own
    `run_command` commands run in `cmd.exe` (the tool shell). For native-Windows
    work — registry, .NET, WMI, services, PowerShell cmdlets — run
    `powershell -Command \"…\"`; PowerShell is always present and reaches the
    whole Windows surface. POSIX/bash tools are also available as `bash`."*
  - **PowerShell route**: *"The user's shell is PowerShell. Your `run_command`
    commands still run in `cmd.exe` (the tool shell); to use PowerShell from
    there, run `powershell -Command \"…\"`. POSIX tools are available as `bash`
    when installed."*
  - **Both**: the existing "never PowerShell syntax on Windows" line becomes
    shell-conditional (PowerShell syntax is exactly what the escape hatch needs).

Both routes share the rule that `powershell` is always the way to the full
Windows surface, so the model stops reporting a Windows capability as
unavailable.

## The work (cards)

> Working labels 113a–113e; real `tasks/NNN-*.md` numbers (168+) at kickoff.

| Card | What | Files |
|---|---|---|
| 113a | **Windows shell selector + bash branch** — `ui.windows_shell` (`"bash"` \| `"powershell"`), the `shell_profile()` bash branch (override → `PATH` → managed → fallback) + not-found fallback to PowerShell, `write_integration_script()` gains the bash `shell-integration.sh`, the `chpwd`/`cygpath` cwd→URI conversion (the PowerShell branch is unchanged) | `src/terminal/pty.rs`, `src/terminal/shell_integration.rs`, `src/config/mod.rs` |
| 113b | **Settings + wizard parity (DC-050)** — a `:settings` row (and wizard step) for the Windows shell style; the choice feeds `shell_profile()` | `src/settings/`, `src/wizard/`, `locales/{en,sv}/settings.ftl` |
| 113c | **Agent awareness** — `ai_shell_dialect()` style-aware; the `shell_block` per-style paragraphs (bash / PowerShell, both with the `powershell` escape hatch); make the "never PowerShell" wording shell-conditional | `src/sidecar/mod.rs`, `src/agent/prompt.rs` |
| 113d | **Docs + smoke** — README Windows section (two styles, bash requires Git for Windows/MSYS2, powershell reachability, cmd reachable but not a style); a `scripts/smoke_windows_bash.py` (ConPTY: bash prompt, `cd` + OSC 7 cwd, `powershell -Command` from bash) | `README.md`, `scripts/` |
| 113e | **Bash provisioning** — the install-bash flow: detect bash (override → `PATH` → managed), offer "install Git for Windows" (notice + link) and "let Basher install bash" (managed **MinGit**), reusing the `sidecar/release` download → sha256 → extract → promote flow; expose both from the wizard + `:settings` (DC-050) | `src/terminal/pty.rs`, `src/config/mod.rs`, `src/sidecar/`, `src/wizard/`, `src/settings/` |

## Sequencing

```
113a (selector + bash branch + integration script)
   ├─► 113e (bash provisioning)          ┐
   ├─► 113b (settings/wizard parity)     ├ can run in parallel
   └─► 113c (agent awareness)            ┘
   └─► 113d (docs + smoke) — last, needs a build
```

113a is the prerequisite; 113b, 113c and 113e are independent of each other
(113e touches the same seam as 113a, so it follows it); 113d lands last (it runs
a build).

## Risks and unknowns

- **MSYS2 / Git for Windows is a new dependency for the bash style.** Addressed
  by card 113e: the user may point Basher at an existing bash, install Git for
  Windows themselves, or let Basher fetch MinGit into its managed sidecar dir
  (nothing is bundled, so DC-034's single artifact is preserved). The not-found
  fallback to PowerShell keeps the app fully usable without any of it. Treat the
  first bash run on Windows as a research step, not a checkbox — the ConPTY +
  MSYS2 env, the DSR handshake, and the cwd URI conversion are the three things
  to verify live.
- **`PATH` may expose WSL's bash.** `C:\Windows\System32\bash.exe` is WSL, not
  POSIX-on-Windows; the resolver must skip it (see "The shell selection").
- **cwd URI conversion.** MSYS2's `/c/…` form must become `file:///C:/…` for the
  existing scanner. `cygpath -w` is the clean path; verify it is present in the
  target bash (it is, in MSYS2, Git for Windows and MinGit).
- **Agent tool shell stays `cmd.exe`.** We do *not* try to make the sidecar's
  `run_command` run in bash or PowerShell (upstream `WinPtyRunner` reads
  `COMSPEC`; there is no shell option, and MSYS2 bash is not a drop-in `cmd`).
  The fix is prompt/context only. If a future upstream adds shell selection,
  that is a separate change.
- **Wake pipe / liveness remain tier-3 no-ops on Windows.** bash does not
  regress or fix these; documented so it is not mistaken for a gap introduced
  here.

## Out of scope

- Bundling MSYS2 (or MinGit) into the distribution artifact (would break the
  single-self-contained-binary model, DC-034). Downloading MinGit at runtime into
  the managed sidecar dir (card 113e) is *not* bundling and is in scope.
- WSL as a shell style (a full Linux userspace; a different, heavier
  integration — a future plan).
- A bash→PowerShell transpiler (route C from the discussion): rejected — a real
  bash gives true fidelity, and the escape hatch makes the translation
  unnecessary.
- Making `cmd` a top-level shell style: rejected (see "Why bash + PowerShell");
  it stays reachable and stays the agent's tool shell.
- Changing the agent's `run_command` tool shell off `cmd.exe`.

## Definition of done (plan)

- [ ] `plans/113-windows-bash-shell.md` recorded; **DC-113** added to
      `DECISIONS.md` and `DECISIONS-ARCHIVE.md` at implementation kickoff (the
      decision section below is final).
- [ ] Cards 113a–113e created (`tasks/NNN-*.md`, next free numbers) and complete
      (each has its own DoD).
- [ ] On Windows, `ui.windows_shell = "bash"` spawns a real bash (from the
      override, `PATH`, or the managed MinGit install) with live OSC 7 cwd
      tracking; `= "powershell"` is byte-for-byte the current PowerShell
      behaviour. Both styles track the live cwd.
- [ ] When bash is absent, the wizard and `:settings` offer both "install Git for
      Windows" and "let Basher install bash"; the managed install works without
      administrator rights.
- [ ] From the bash route, `powershell -Command "…"` works (the reachability
      guarantee), verified by the smoke.
- [ ] The agent prompt names the user's shell (bash or PowerShell) + the
      `cmd.exe` tool shell + the `powershell` escape hatch per style; unit tests
      assert the `powershell` line is present and the "never PowerShell" line is
      shell-conditional.
- [ ] `:settings` and the wizard both expose the Windows shell style (DC-050
      parity).
- [ ] Crate version bumped (a feature: `y` bump, `z` reset — the crate is
      `0.29.3`+ today, so the Windows feature takes the next `y`), README
      updated, CHANGELOG `[Unreleased]` summary appended.

## Decision (DC-113 — final text; recorded at implementation kickoff)

> **DC-113 — Windows offers two shell styles — bash and PowerShell — and the
> bash route reaches the whole Windows system through `powershell`.**
>
> - **Status**: Proposed.
> - **Decision**: On Windows the user selects one of two shell styles — **bash**
>   (real `bash.exe` via MSYS2 / Git for Windows or a Basher-managed MinGit
>   install) and **PowerShell** (`pwsh` / Windows PowerShell 5.1) — via
>   `ui.windows_shell` (default `"powershell"`). The selection is a new branch in
>   the `shell_profile` seam; the PowerShell branch is the existing resolver, and
>   every downstream seam (ConPTY spawn, DSR handshake, OSC 7 cwd, reader, exit
>   detection) is reused unchanged. Both styles are full-power and both track the
>   live cwd. The bash route is *complete*: it invokes any native program, above
>   all `powershell`, so nothing the Windows system offers is out of reach.
>   Bash is located by override → `PATH` → managed MinGit; when it is absent the
>   user may install Git for Windows or let Basher install MinGit into its managed
>   sidecar directory (nothing bundled; DC-034 preserved). **`cmd` is not a
>   style** — it stays reachable by invocation and stays the AI agent's
>   `run_command` tool shell. The AI agent's prompt is made style-aware: it names
>   the user's shell, the `cmd.exe` tool shell its `run_command` lands in, and the
>   `powershell -Command "…"` escape hatch, so it does not report a Windows
>   capability as unavailable. The **default is PowerShell** (preserves current
>   behaviour; no external dependency); **bash is opt-in**.
> - **Alternatives**: A bash→PowerShell transpiler (route C) — rejected (a real
>   bash is higher fidelity and the escape hatch removes the need). WSL — out of
>   scope (heavier, bypasses Windows). **cmd as a top-level style** — rejected
>   (weakest shell, no live cwd, you escape from it to `powershell` immediately;
>   see the plan's "Why bash + PowerShell" section). A bash *default* — rejected
>   (requires the MSYS2/MinGit dependency; on a machine without it the spawn would
>   fall back to PowerShell anyway, so a bash default buys nothing). Bundling
>   MSYS2/MinGit — rejected (breaks DC-034's single artifact).
> - **Consequences** (planned): `src/terminal/pty.rs` (the bash branch + the
>   override → `PATH` → managed resolution + `shell-integration.sh`; the
>   PowerShell branch unchanged), `src/terminal/shell_integration.rs` (the bash
>   wrapper constant), `src/config/mod.rs` (`ui.windows_shell`, default
>   `"powershell"`; `ui.windows_bash_path`), `src/sidecar/` (the MinGit install
>   flow, reusing the llama.cpp download → verify → extract → promote path),
>   `src/settings/` + `src/wizard/` + locales (parity), `src/sidecar/mod.rs`
>   (`ai_shell_dialect` style-aware), `src/agent/prompt.rs` (the per-style
>   paragraphs), README, a new smoke. A feature bump (`y`).

## References

- DC-025 (portability tiers, named seams), DC-098 (the shell is resolved once;
  the agent knows its tool shell), DC-050 (settings parity), DC-034 (single
  self-contained artifact), DC-014 (sidecar).
- `plans/done/060-cross-platform-builds.md` (the Windows tier-3 card this extends).
- `src/terminal/pty.rs` (the shell seam), `src/terminal/shell_integration.rs`
  (OSC 7), `src/sidecar/mod.rs` (`ai_shell_dialect`), `src/agent/prompt.rs`
  (the `shell_block`).
