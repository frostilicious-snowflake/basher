# 062 — Windows support: the terminal core (build, console, shell, cwd)

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060)
- **Origin**: owner request 2026-11-10 — "have this software compiled for
  windows and mac. One card for each platform." Re-scoped 2026-11-18 (owner
  decisions: PowerShell shell, cwd required, unsigned binaries) into a chain of
  cards: **062 (this one) is the core**; 114 sidecar, 115 RAM badge, 116
  distribution, 117 CI, 118 alias routing.
- **Modified by**: task 062 audit, 2026-11-18.

## Description

Make Basher build and *run* on Windows: compile clean, restore the console on
every exit path, spawn a real interactive PowerShell through ConPTY, recognize
the Windows "command not found" text, and report the shell's working directory
so the HUD strip, the AI context, memory scoping and the journal all work.

This card ends when `basher.exe` (built locally) is a usable terminal: prompt,
typing, resize, mouse, a full-screen app, correct cwd in the strip. Packaging,
the sidecar, the RAM badge and CI are deliberately *not* here.

## Verified findings (audited 2026-11-18, on this Windows 11 ARM64 host)

The 2026-11-10 findings were stale; these are the measured ones.

- **Compile is one line, not a port.** With the MSVC environment on PATH and
  LLVM's `clang` on PATH (needed by `ring`), `cargo check --all-targets` fails
  on exactly one error, on **both** `aarch64-pc-windows-msvc` and
  `x86_64-pc-windows-msvc`: `src/app.rs:3125 — cannot find function
  capture_terminal_state` (called unconditionally; defined `#[cfg(unix)]` at
  `src/app.rs:220`). With a `#[cfg(not(unix))]` stub the whole crate — bin and
  every test target — compiles. `cargo build` without the LLVM/`vcvars`
  environment fails much earlier, in `ring`'s build script
  (`failed to find tool "clang"`), which is an environment problem, not a code
  problem.
- `src/terminal/pty.rs:78` — `$SHELL` else `"/bin/bash"`, args `-i -l`
  (`:112`). On Windows `$SHELL` is unset, so the spawn is a hard failure.
- `src/terminal/pty.rs:224-227,320-323` — `cwd()` goes through `cwd_of(pid)`,
  which is `/proc` on Linux, `libproc` on macOS, and `None` everywhere else.
  **`Pty::cwd()` is the only cwd seam**: `app.rs:3172` (spawn),
  `app.rs:3531` (`strip_cwd` refresh) and nine more call sites (AI context,
  memory, journal, explain, panel capture) all go through it. Fixing this one
  function gives cwd everywhere — no plumbing changes.
- `src/app.rs:244-271` — `restore_terminal()` is **entirely** `#[cfg(unix)]`:
  off unix there is no cursor show, no `ResetColor`, no mouse capture disable,
  no `LeaveAlternateScreen`, no raw-mode off. It is the panic hook's
  (`app.rs:280-312`) and the signal handlers' cleanup path.
- `src/app.rs:206-212` — `flush_stdin` is `tcflush` (unix only); no Windows
  equivalent, so a queued keystroke survives a redraw.
- `src/app.rs:300-311` — Ctrl-C/Ctrl-Break/Ctrl-Close have no handler on
  Windows; the process dies without restoring the console.
- `src/main.rs:70-110` — `StderrLog` is `#[cfg(unix)]`; off unix `eprintln!`
  writes into the alternate screen and garbles the TUI.
- `src/ai/seam.rs:10,140-156` — `NEEDLE = "command not found"`, substring match;
  the command name is taken by splitting on `:`. Neither Windows shell matches.
- `src/terminal/wake.rs:115-134` — no wake pipe off unix, so every keystroke
  waits out the 16 ms poll. Accepted for v1 (see Requirements).
- Already gated and adequate: `hud/ram.rs` (linux/macOS + `None` stub),
  `sidecar/gpu.rs:491-510` (WMI probe exists), `sidecar/release.rs:421-432`,
  `journal/*`, `liveness.rs:97-165`.

### Facts about Open Terminal (sidecar) on Windows — recorded here, fixed in 114

- The pinned `open-terminal` **does** run on Windows: `pywinpty>=2.0.0;
  sys_platform == 'win32'` is a hard dependency in 0.16.1 (our pin) and in
  0.17.20, and `utils/runner.py` has a `WinPtyRunner` (ConPTY).
- It **hardcodes cmd.exe**: `shell = spawn_env.get("COMSPEC", "cmd.exe")` for
  command execution and `os.environ.get("COMSPEC", "cmd.exe")` for interactive
  sessions. There is no PowerShell option. So on Windows the assistant's
  commands run through **cmd**, while the user's shell (this card) is
  PowerShell. That mismatch is 114's problem, not this card's.

## Architecture

- **DC-025** — portable core, named seams. The shell profile lives in
  `src/terminal/pty.rs`; the cwd source is the `cwd_of`/OSC 7 seam, not app
  logic. Promoting Windows from tier 3 to a supported target is a DC-025
  amendment (Requirement 9).
- **DC-078** — chords are platform-agnostic; nothing in this card hardcodes a
  chord in a label.
- **DC-014 / DC-034** — untouched here (sidecar self-bootstrap is 114).
- Plan 060 S2 (shell profile) and S3 (metrics) start here.

### The shell profile (decided: PowerShell first)

`shell_profile()` returns the program and args, pure and unit-testable:

1. `pwsh.exe` on `PATH` (PowerShell 7) — `-NoLogo -NoExit -ExecutionPolicy
   Bypass -Command & $env:BASHER_SHELL_INTEGRATION`
2. `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` (5.1, always
   present) — same args
3. `%COMSPEC%` (cmd, always present) — no args, no integration

`spawn_in` keeps its body (env passthrough, cwd pinning, `TERM`, reader thread);
only the program/args branch. The unix path (`$SHELL`, `-i -l`) is unchanged.

Why the env-var indirection for the integration script: the `-Command` argument
must not contain quotes or user paths (portable-pty quotes args for
`CreateProcess`; PowerShell re-parses). A fixed `& $env:BASHER_SHELL_INTEGRATION`
is quote-free, and the path travels in the environment. `-ExecutionPolicy
Bypass` is process-scoped, not a machine setting; it makes the injected script
run under `AllSigned`/`Restricted` policies too.

### The cwd seam (decided: OSC 7, owner-required)

Windows has no `/proc` and no supported child-cwd query; reading the PEB is
undocumented and PowerShell does not reliably sync its process cwd. So the
shell reports it, VS Code shell-integration style:

- At spawn, write a small script to the state dir (e.g.
  `%LOCALAPPDATA%\basher\shell-integration.ps1`) and set
  `BASHER_SHELL_INTEGRATION` to its path.
- The script wraps `prompt`: it writes `ESC ] 7 ; file://<host>/<path> BEL`
  (percent-encoded, forward slashes) and then calls the original prompt
  function. PowerShell profiles load *before* `-Command`, so ours wins and the
  user's prompt is preserved.
- PS 5.1 has no `` `e ``, so build the sequence from `[char]27`/`[char]7`. Use
  `([System.Uri]$dir).AbsoluteUri` for encoding: `C:\a b` → `file:///C:/a%20b`.
- `Pty` gets an `Arc<Mutex<Option<PathBuf>>>`; a resumable scanner on the
  reader thread (new `src/terminal/shell_integration.rs`, platform-agnostic)
  parses OSC 7 out of the byte stream **without consuming it** — every byte is
  still forwarded to the app. `Pty::cwd()` on Windows returns the cell; unix
  keeps `/proc`/`libproc`.
- cmd.exe emits no OSC 7: `cwd()` stays `None` there (documented), which is
  what the code already tolerates everywhere.

Scanner details that must be right: chunk-boundary-safe state machine, BEL and
`ESC \` (ST) terminators, 4 KiB length cap, empty host accepted, `/C:/x` →
`C:\x`, percent-decoding as UTF-8. All unit-testable without a PTY.

## Requirements

1. `cargo build --release` (both targets) and `cargo fmt --check` clean; the
   one-line `capture_terminal_state` fix plus no new compiler errors. Document
   the toolchain requirement (MSVC + LLVM `clang` on PATH) — `scripts/dist.ps1`
   (116) automates it, the README states it.
2. `shell_profile()` implements the PowerShell-first order above; a unit test
   covers the decision with injected `env`/existence probes (no real spawn).
3. The PTY spawns PowerShell through ConPTY as an interactive shell: prompt
   renders, typing echoes, resize reflows, mouse reporting works, and a
   full-screen app runs (`less`/`vim` in Windows Terminal).
4. The OSC 7 scanner + injected prompt give a live cwd: `Pty::cwd()` changes
   after `Set-Location`, and the status strip, AI context and journal follow it
   with no app-side changes. `None` (never a panic, never `/proc`) when the
   shell is cmd.
5. `ai::seam` recognizes both Windows forms in addition to bash/zsh:
   `'x' is not recognized as an internal or external command,` (cmd) and
   `The term 'x' is not recognized as the name of a cmdlet, function, script
   file, or operable program.` (PowerShell), returning the quoted name; bash/zsh
   matching unchanged.
6. The console is restored on every exit path: normal quit, panic, shell exit,
   Ctrl-C, Ctrl-Break, console close. `restore_terminal()` gets a non-unix
   arm (cursor show, `ResetColor`, `DisableMouseCapture`,
   `LeaveAlternateScreen`, raw-mode off; `tcsetattr` stays unix-only),
   `flush_stdin` uses `FlushConsoleInputBuffer`, and
   `SetConsoleCtrlHandler` covers the three control events.
7. `StderrLog` works on Windows (`SetStdHandle`) or is provably unnecessary;
   a panic must not print into the alternate screen.
8. Test triage: gate the bash-only PTY tests
   (`pty.rs` `exit_check_does_not_eat_output`,
   `cwd_resolves_and_tracks_the_shell_directory`), add the Windows equivalents
   (spawn PowerShell, `exit` produces the exit line without eating output,
   `cd` updates `cwd()`), and make `cargo test` green on Windows.
   **Measured outcome (2026-11-18)**: the two bash tests are gated and their
   PowerShell equivalents pass, so the suite went from **18 failures at
   `c06f367`** (the commit before this card) to **16**, measured by running the
   same suite on a worktree at that commit. All 16 are pre-existing and belong
   to other cards — 5 to 114 (sidecar), 10 to 121 (POSIX assumptions in the
   journal tests), 1 to 122 (`shorten_cwd`) — so `cargo test` on Windows goes
   green when those land, not here. This card adds no failure.
9. ADR: amend DC-025 (Windows is promoted from tier 3 to a **supported
   target**, alongside macOS, with the PowerShell + OSC 7 profile and the cmd
   fallback's documented `None` cwd), update `AGENTS.md`'s tier sentence, and
   record the `shell_owns_foreground == true` limitation (no foreground pgrp in
   ConPTY, so the router cannot tell a running foreground job — password safety
   stays Linux/macOS-only for now).
10. Accepted for v1, not fixed here: no wake pipe, so input latency is bounded
    by the 16 ms poll (`wake.rs`); a `WaitForMultipleObjects` loop is a
    follow-up. `TERM=xterm-256color` stays set for tools that read it.
11. README "Building" gains a Windows section (toolchain, Windows Terminal
    recommended, what works and what does not yet); CHANGELOG `[Unreleased]`;
    version → **0.20.0**.

## Implementation plan

1. `capture_terminal_state` stub; confirm `cargo check --all-targets` is green
   on both targets; `cargo fmt`.
2. `shell_profile()` + `spawn_in` branch; unit tests for the decision. First
   real run: prompt, echo, `:settings`.
3. Console restore: `restore_terminal` non-unix arm, `flush_stdin`,
   `SetConsoleCtrlHandler`, `StderrLog`. Verify: quit, panic (`:panic` debug
   hook or a temporary `panic!`), Ctrl-C, shell `exit`.
4. `src/terminal/shell_integration.rs`: OSC 7 scanner + percent-decoder + unit
   tests (split chunks, BEL/ST, cap, `%20`, non-ASCII, `/C:/x`).
5. Write the PowerShell integration script at spawn; add the `-ExecutionPolicy
   Bypass -Command` args; feed the scanner from the reader thread; make
   `Pty::cwd()` read the cell on Windows.
6. `ai::seam` needles + tests for cmd and PowerShell text.
7. Test triage; add the two PowerShell PTY tests; `cargo test` green.
8. Run through: resize, mouse, `less`, `vim`, `:settings`, quit.
9. ADR (DC-025 amendment + `AGENTS.md` tier line + DC-078 note), README,
   CHANGELOG, version, card status line.

## Open questions

- None blocking. RESOLVED 2026-11-18 by the owner: PowerShell is the shell; cwd
  is required (not deferred); binaries ship unsigned (SmartScreen documented in
  116). MSVC is the toolchain.

## Definition of done

Status: **implemented on `task-062-windows-support` and merged to `main` on
2026-11-18 in `629d6c0`** (version 0.20.0 on the branch; the sprint's final
version is 0.20.9). Evidence below was measured on the Windows 11 ARM64
reference machine.

- [x] `cargo build --release` green on `aarch64-pc-windows-msvc` and
      `x86_64-pc-windows-msvc`; `cargo fmt --check` clean (tree-wide)
- [x] The terminal-core tests are green on Windows: the two bash-only PTY tests
      are gated, `exit_check_does_not_eat_output_powershell` and
      `cwd_tracks_set_location_in_powershell` pass, and the suite's 16
      remaining failures are pre-existing (base run at `c06f367`: 18 → 16) and
      owned by cards 114, 121 and 122
- [x] PowerShell runs in ConPTY: `scripts/smoke_windows.py` (a real ConPTY via
      pywinpty) passes every step — alternate screen, prompt renders, typed
      command runs and its output arrives, a resize does not break the session,
      a full-screen app (Git's `vim`) receives keys and writes its file, Ctrl+Q
      quits, and the console is restored (leave alternate screen, show cursor).
      Mouse reporting is **not** covered by that harness
- [x] `cwd()` tracks `Set-Location` over OSC 7 (the PowerShell PTY test, plus
      `Pty::cwd()` returning the cell on Windows); the strip/AI context/journal
      all read `Pty::cwd()`, which needed no app-side change
- [x] Both Windows "not found" messages route to the AI seam, with tests
- [x] Console restored on quit, panic, Ctrl-C, Ctrl-Break, shell exit: a
      non-unix `restore_terminal` arm, `FlushConsoleInputBuffer`,
      `SetConsoleCtrlHandler`, and `SetStdHandle` for the stderr log (the last
      one verified with a standalone probe: Rust's `eprintln!` follows
      `SetStdHandle` even after stderr was used once)
- [x] DC-025 amended; `AGENTS.md` tier line updated; README + CHANGELOG
      updated; version 0.20.0
- [ ] Card moves to `tasks/done/` only when this branch merges to `main`

## Session summary (2026-11-18)

Landed as one commit on `task-062-windows-support`. Verified by the
orchestrator, not self-certified by the implementing agent:

- arm64 + x64 `check --all-targets`: green, four pre-existing warnings, none in
  a file this card touched; both release builds green; `cargo fmt --check`
  clean.
- Windows suite: 1454 passed / 16 failed, the 16 pre-existing (proved against a
  worktree at `c06f367`: 18 failed there).
- Linux (WSL Debian aarch64): the full suite green, unchanged from the
  pre-card baseline — the unix arms are byte-identical (see the review note
  below).
- `scripts/smoke_windows.py`: every step passes (see the DoD) — against the
  debug build *and* against the release binary, which reports `basher 0.20.0`.

Two deviations from the card, both Windows-only and both measured rather than
assumed: ConPTY forwards the child's startup `ESC[6n` to the client and holds
the shell until it is answered (so the reader thread replies with a Cursor
Position Report; without it PowerShell emits no prompt at all), and ConPTY never
closes the output pipe when the child exits (so `exited()` also probes the child
process). One review correction was made before landing: the removed `cwd_of`
fallback arm was restored, gated to unix, because deleting it broke every unix
that is neither Linux nor macOS.

Accepted for v1 and recorded in DC-025: `shell_owns_foreground()` returns `true`
on Windows (no foreground process group in ConPTY, so password safety stays
Linux/macOS-only), no wake pipe (input latency bounded by the 16 ms poll), and
mouse reporting is unverified.

## References

- DC-025 (tiers, named seams), DC-078 (chords), DC-031 (liveness seam),
  DC-067 (alias routing — 118).
- Plan 060 (`plans/060-cross-platform-builds.md`).
- Sibling cards: 114 (sidecar), 115 (RAM badge), 116 (distribution), 117 (CI),
  118 (PowerShell alias routing). Sibling platform: 061 (macOS).
- Code: `src/terminal/pty.rs`, `src/terminal/wake.rs`, `src/app.rs`,
  `src/main.rs`, `src/ai/seam.rs`.
