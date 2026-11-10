# 062 — Windows support: build, run, and package

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060)
- **MODEL**: (optional) delegate the first-compile audit to `explore`; the
  ConPTY run-through needs a real Windows host or runner
- **Origin**: owner request 2026-11-10 — "have this software compiled for
  windows and mac. One card for each platform." Portability tiers are set by
  DC-025 (Windows = tier 3, "ConPTY path reserved, work not started").

## Description

Promote Windows from tier 3 to a build/run/package target. Make Basher build
from source on Windows (`x86_64-pc-windows-msvc`), spawn a Windows shell through
ConPTY, render and drive it, and produce a distributable `basher.exe`.

"Done" means: `cargo build --release` and `cargo test` are green on Windows,
the terminal core runs (PowerShell or cmd in a ConPTY, rendered in the alternate
screen), the shell-profile and sidecar seams have real Windows implementations
rather than "unix-only" stubs, and a documented command produces a `basher.exe`
a user can copy to another Windows machine.

### Why this is the larger card

Unlike macOS, the POSIX assumptions do not carry over:

- There is no `$SHELL`, no `/bin/bash`, and no `-i -l` spawn convention.
- The shell is PowerShell or cmd, which behaves entirely differently from bash
  (DC-025 explicitly calls this out).
- The sidecar bootstrap is POSIX (`curl` + `sh install.sh`), and the sidecar
  liveness/teardown path is a hard "unix-only" stub.
- procfs does not exist, so cwd and RAM need real Windows sources.

## Findings (audited 2026-11-10)

- `src/terminal/pty.rs:17,73,75` — `DEFAULT_SHELL = "/bin/bash"`, reads
  `$SHELL`, spawns `-i -l`. On Windows: no `$SHELL`; the shell should come from
  `COMSPEC` (cmd) or a detected PowerShell, and the args differ.
- `src/terminal/pty.rs:161-164` — `cwd()` reads `/proc/<pid>/cwd`; always
  `None` on Windows.
- `src/hud/ram.rs:30,94` — `/proc`-only; RAM badge absent on Windows.
- `src/sidecar/uv.rs:21,26,32,44,53` — `curl` + `sh install.sh`; `uv`/`uvx`
  names. Windows needs the PowerShell installer
  (`https://astral.sh/uv/install.ps1`) and `uv.exe`/`uvx.exe`. `needs_install`
  (line 37) checks non-`.exe` names, so it would always report missing.
- `src/sidecar/mod.rs:464-498` — `pid_alive` returns hard `false` off unix
  (line 469-473), and `terminate_pid` returns an error "only supported on
  unix" (line 492-498). Sidecar reuse and teardown do not work on Windows.
- `src/terminal/liveness.rs:66-130` — the driver-liveness guard is a no-op off
  unix (documented at lines 32-35). Windows ConPTY input has a different
  lifecycle; verify there is no crossterm busy-loop analogue and, if there is,
  add a Windows guard.
- `src/main.rs:58-95`, `src/app.rs:182-301` — `#[cfg(unix)]` stderr redirect,
  `tcflush`, termios restore, signal handlers. Off unix these are simply
  omitted; verify the console is still restored (crossterm `disable_raw_mode` +
  `LeaveAlternateScreen`) and no non-unix compile error remains.
- `src/journal/snapshots.rs:534-559`, `src/sidecar/searxng.rs:997-1015` —
  `#[cfg(not(unix))]` fallbacks already exist; confirm they are adequate.
- `scripts/dist.sh:24` — x86_64 Linux only; Windows needs its own path.
- `basher.sh` — POSIX launcher; Windows needs `basher.exe` directly or a
  `basher.ps1`.

## Architecture

- **DC-025** — "Portable core, named seams": the Windows shell profile
  (PowerShell/cmd spawn + ConPTY verification) is explicitly a dedicated card,
  not scattered opportunistic edits. That card is this one.
- **DC-014 / DC-034** — the sidecar self-bootstraps and the artifact is one
  self-contained file; both must hold on Windows.
- **Plan 060** — S1 (CI matrix), S2 (shell-profile seam), S3 (metrics seam),
  S4 (sidecar bootstrap seam), S5 (distribution seam), S6 (signing ADR).
- **DC-031** — terminal liveness is its own seam; the Windows behavior belongs
  there, not in app logic.

### The shell profile (the one design decision)

Which shell does Basher spawn on Windows?

1. **PowerShell** (`pwsh.exe` if present, else `powershell.exe`) — closest to a
   modern interactive experience, supports a prompt and readline-like editing,
   and is the default on current Windows. Its "command not found" text differs
   from bash/zsh, so the AI seam needle (`command not found`,
   `src/ai/seam.rs:10`) needs a Windows variant (e.g. PowerShell's
   `The term 'x' is not recognized...`).
2. **cmd.exe** (`COMSPEC`) — always present, but a poor interactive shell and
   a weak prompt story.

Recommend detecting PowerShell first and falling back to `COMSPEC`, with the
seam needle extended to match PowerShell's not-recognized message. Keep the
spawn profile inside `src/terminal/pty.rs`.

### The cwd seam

Windows has no procfs and no simple child-cwd syscall. Options:

1. **Parse the prompt / OSC 7** — have the shell emit its cwd. Needs shell rc
   integration (PowerShell `prompt` function); shell-specific.
2. **`NtQueryInformationProcess` / handle enumeration** — read the child's
   current directory from its PEB; undocumented and fragile.
3. **Graceful `None`** — accept no cwd on Windows for v1, and document it
   (the status strip shows no cwd; the journal records `cwd: null`).

Recommend (3) for the first cut, with (1) as a follow-up, so the card is
"runs correctly" before it is "fully featured".

## Requirements

1. `cargo build --release` succeeds on Windows (MSVC toolchain);
   `cargo fmt --check` clean.
2. `cargo test` passes on Windows. Audit tests that assume unix/bash/procfs and
   gate them (`#[cfg(unix)]`) or provide Windows equivalents; the PTY tests in
   `src/terminal/pty.rs:204-266` spawn `/bin/bash` and read `/proc`.
3. The PTY spawns a Windows shell through ConPTY as an interactive shell; the
   prompt renders; keystrokes, resize, mouse, and a full-screen app (`vim` in
   Windows Terminal, or `less`) work.
4. The AI `command not found` seam fires on the Windows shell's
   not-recognized message (extend the needle; keep bash/zsh matching).
5. `cwd()` returns `None` gracefully (or a real directory if the OSC 7 route is
   taken) — never a `/proc` read or a panic.
6. The HUD RAM badge shows a value (`GetProcessMemoryInfo`/`psapi`) or is
   documented as absent.
7. The `uv` sidecar bootstraps on Windows: `install.ps1` via PowerShell,
   `uv.exe`/`uvx.exe` names, `needs_install` checks `.exe`. Open Terminal,
   SearXNG, and page fetching then work.
8. Sidecar liveness/teardown works on Windows: `pid_alive` and `terminate_pid`
   get real implementations (e.g. `OpenProcess` + `TerminateProcess`, or
   `taskkill`), replacing the unix-only stubs.
9. The console is restored on every exit path (quit, error, shell-exited) — no
   raw-mode or alternate-screen leak; verify the `#[cfg(unix)]` omissions did
   not remove a needed non-unix step.
10. `scripts/dist.ps1` (or `dist.sh --windows`) produces `dist/basher.exe`,
    prints a sha256, and is documented. A winget/Scoop manifest is optional.
11. The SmartScreen/unsigned-binary path is documented (S6 decision).
12. README "Building"/"Distributing" and CHANGELOG `[Unreleased]` updated;
    Windows Terminal is documented as the recommended terminal.

## Implementation plan

1. **Land S1 (CI matrix)** from plan 060. Add a `windows-latest` job; the first
   red build is the worklist (expect missing non-unix fallbacks).
2. **Compile audit.** `cargo build --release` on Windows; fix every
   `#[cfg(unix)]`-adjacent error. Inventory the `cfg(not(unix))` stubs and mark
   the ones this card must implement (`pid_alive`, `terminate_pid`, uv names).
3. **Test triage.** Run `cargo test`; gate unix-only tests and add Windows
   equivalents where cheap. Note that `scripts/smoke_*.py` do not run on
   Windows (POSIX PTY harnesses, DC-025) — unit tests are the Windows gate.
4. **Shell profile.** Implement the PowerShell/cmd spawn profile in
   `src/terminal/pty.rs` behind `cfg(windows)`; extend the AI seam needle for
   the Windows not-recognized message.
5. **First run.** Run `basher.exe` in Windows Terminal; verify prompt, typing,
   resize, mouse, full-screen app, and `:settings`. Fix ConPTY issues
   (resize/SIGWINCH equivalent, EOF/liveness).
6. **Liveness.** Verify the driver-liveness no-op is safe on ConPTY; add a
   Windows guard only if a busy-loop or un-restorable state is observed.
7. **cwd + metrics.** Return `None` for cwd (v1) or add OSC 7; add the Windows
   RAM source in `src/hud/ram.rs`.
8. **Sidecar bootstrap.** Implement the PowerShell installer + `.exe` names in
   `src/sidecar/uv.rs`; implement `pid_alive`/`terminate_pid` for Windows in
   `src/sidecar/mod.rs`; run the wizard's tool install and verify start/stop.
9. **Distribution.** Add `scripts/dist.ps1`; build, checksum, copy to a second
   Windows machine, run, confirm the wizard.
10. **Trust.** Apply the S6 decision (document SmartScreen, or sign).
11. **Docs + log.** README, CHANGELOG, and move this card to `tasks/done/`.

## Open questions

- **Default shell**: PowerShell first, or `COMSPEC`/cmd? (Recommend PowerShell
  with cmd fallback.)
- **Toolchain**: MSVC (default, `x86_64-pc-windows-msvc`) or GNU
  (`x86_64-pc-windows-gnu`)? MSVC is the normal Windows target.
- **S6 signing**: ship unsigned with a SmartScreen note, or obtain a code-
  signing certificate?
- **cwd**: acceptable to ship v1 with no cwd on Windows, or is OSC 7 required
  in this card?
- **winget/Scoop**: goal now or later follow-up?
- **ConPTY liveness**: does the driver-liveness seam need a Windows analogue,
  or is it a clean no-op? (Unknown until first run.)

## Definition of done

- [ ] `cargo build --release` + `cargo test` green on Windows
- [ ] ConPTY shell runs end-to-end (prompt, seam, full-screen app, `:settings`)
- [ ] Shell profile + AI seam needle handle the Windows shell
- [ ] `cwd()` and the RAM badge resolve or are documented absent
- [ ] `uv` sidecar bootstraps and tears down on Windows
- [ ] `scripts/dist.ps1` produces a checksummed `basher.exe`
- [ ] Console restore verified on all exit paths
- [ ] CONVENTIONS.md rules respected (no `unwrap` in prod paths, seam routing)
- [ ] README + CHANGELOG `[Unreleased]` updated
- [ ] ADR recorded if the shell-profile/cwd/signing decision is new
- [ ] Task card moved to `tasks/done/`

## References

- DC-025 (portability tiers, shell-agnostic seams), DC-014 (sidecar
  bootstrap), DC-034 (distribution), DC-031 (liveness seam).
- `plans/060-cross-platform-builds.md` (shared prerequisites, sequencing).
- `src/terminal/pty.rs`, `src/terminal/liveness.rs`, `src/hud/ram.rs`,
  `src/sidecar/uv.rs`, `src/sidecar/mod.rs`, `src/ai/seam.rs`,
  `scripts/dist.sh`.
- `tasks/061-macos-support.md` (the sibling card).
