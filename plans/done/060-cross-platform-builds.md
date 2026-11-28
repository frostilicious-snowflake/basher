# Plan 060 — Cross-platform builds: macOS and Windows

Owner request 2026-11-10: "have this software compiled for windows and mac.
One card for each platform. Something that creates a clear path."

This plan is the sequencing and shared-prerequisite record. The two units of
work are task cards:

| Card | Platform | Tier (DC-025) |
|---|---|---|
| 061 | macOS (arm64 + x86_64) | tier 2 → build + run + package |
| 062 | Windows (x86_64) | tier 3 → build + run + package |

The plan exists because the two platforms share a small set of changes (the CI
matrix, the shell-profile seam, the metrics seam, the sidecar bootstrap, the
distribution seam). Doing the shared work once, first, is what makes each card
small instead of a rewrite.

## Goal

Basher builds from source, runs, and produces a distributable artifact on
macOS and Windows, without regressing Linux. "Compiled" means: `cargo build
--release` and `cargo test` are green on the platform, the terminal core runs
(a real shell in a PTY, rendering in the alternate screen), and a documented
command produces a file a user can copy to another machine of that platform.

## Current state (audited 2026-11-10)

The foundation is portable by construction (DC-025): `ratatui` + `crossterm`
(both backends), `portable-pty` 0.9 (Unix PTY **and** Windows ConPTY),
`alacritty_terminal` (pure-Rust VT parser), `dirs` for per-OS config paths, and
`reqwest` on `rustls` (no OpenSSL). `libc` is already target-gated
(`Cargo.toml`: `[target.'cfg(unix)'.dependencies]`).

OS-specific code is thin and mostly gated. The known gaps, with locations:

| Area | Location | Linux/Unix today | Blocks |
|---|---|---|---|
| Shell spawn profile | `src/terminal/pty.rs:17,73,75` | `$SHELL` (default `/bin/bash`), `-i -l` | **Windows** (no `$SHELL`, no `-i -l`); macOS works but should be explicit |
| cwd query | `src/terminal/pty.rs:161-164` | `read_link("/proc/<pid>/cwd")` | **macOS + Windows** (no procfs) |
| HUD RAM badge | `src/hud/ram.rs:30,94` | `/proc/self/status`, `/proc` walk | macOS + Windows (degrades to no badge) |
| `uv` bootstrap | `src/sidecar/uv.rs:21,26,32,44,53` | `curl` + `sh install.sh`; `uv`/`uvx` | **Windows** (`uv.exe`/`uvx.exe`, `install.ps1`); macOS POSIX path likely fine |
| Sidecar liveness/teardown | `src/sidecar/mod.rs:464-498` | `kill(pid,0)` / `SIGTERM` | **Windows** (`pid_alive` hard-false, `terminate_pid` errors) |
| Driver-liveness guard | `src/terminal/liveness.rs:66-130` | unix `poll(2)` guard | already a clean no-op off unix — verify Windows has no busy-loop |
| Terminal restore / stderr redirect / signals | `src/main.rs:58-95`, `src/app.rs:182-301` | `#[cfg(unix)]` blocks | verify non-unix fallbacks compile and restore the console |
| Distribution | `scripts/dist.sh:24` | x86_64 Linux only | both platforms |
| CI | (none — no `.github/`) | — | both platforms (no red/green signal at all) |

The AI seam needle is the substring `command not found` (`src/ai/filter.rs:27`,
`src/ai/seam.rs:10`), which holds across bash and zsh — so macOS zsh is
covered by design (DC-025 §3). The shell's **AI tool execution** path goes
through the Open Terminal REST sidecar (DC-014), which is itself
cross-platform — so once `uv` bootstraps, the agent path carries over.

## Shared prerequisites (do before the platform cards)

| ID | What | Files | Why shared |
|---|---|---|---|
| S1 | **CI matrix** — new `.github/workflows/ci.yml` running `cargo fmt --check`, `cargo build --release`, `cargo test` on ubuntu-latest, macOS (arm64 + x86_64 runners), windows-latest | new `.github/` | The forcing function. "Does it compile?" must be a red/green signal before anything else can be trusted. Also keeps Linux honest. |
| S2 | **Shell-profile seam** — one place decides (a) which shell, (b) which args, (c) how to query the child cwd | `src/terminal/pty.rs` | The single highest-leverage change; both cards depend on it. |
| S3 | **Metrics seam** — per-OS RAM source or documented graceful absence | `src/hud/ram.rs` | Small, shared, purely cosmetic. |
| S4 | **Sidecar bootstrap seam** — per-OS installer + binary names | `src/sidecar/uv.rs`, `src/sidecar/mod.rs` | Gates Open Terminal, SearXNG, and page fetching on Windows. |
| S5 | **Distribution seam** — per-OS artifact scripts | `scripts/dist.sh` + new `dist-macos.sh` / `dist-windows.ps1` | Both cards end here. |
| S6 | **Signing/trust ADR** — decide macOS notarization and Windows SmartScreen posture | `DECISIONS.md` | A decision, not code; affects what "shippable" means. |

S1 should land first and can land alone. S2 is a prerequisite for both 061 and
062 but the *implementation* of each platform's profile lands inside its card.
S3/S4 are independent and can proceed in parallel.

## Sequencing

```
S1 CI matrix ──┬─► 061 macOS  (S2 macOS profile, S3 macOS metric, S5 macOS artifact)
               └─► 062 Windows (S2 Windows profile, S4 uv.exe/ps1, S3 Windows metric, S5 .exe)
S6 signing/trust ADR ──► packaging step of both cards
```

1. **S1** — CI matrix (may be red on macOS/Windows; that red is the worklist).
2. **061 macOS** — smallest delta: the POSIX assumptions already hold, zsh is
   the main unknown, and `/proc`-based cwd + RAM need replacing.
3. **062 Windows** — the larger delta: the shell profile and the sidecar
   bootstrap are genuinely different, and ConPTY behavior needs verification.
4. **S6** — signing/trust decision, applied at each card's packaging step.

## Risks and unknowns

- **ConPTY behavior is unverified.** `portable-pty` supports it, but Basher's
  liveness guard, mouse routing, and resize path have never run on it. Treat
  the first Windows run as a research step, not a checkbox.
- **macOS runners.** GitHub's `macos-latest` architecture has shifted over
  time; both an arm64 and an x86_64 runner are needed for a universal story.
  Confirm at S1 time.
- **Cross-compiling from Linux is not the path.** macOS needs the Apple SDK
  (not redistributable); Windows-from-Linux works only via `cargo-xwin`
  (MSVC) or `x86_64-pc-windows-gnu` (mingw). Native CI runners are the
  realistic and portable route.
- **E2E harnesses stay POSIX.** The `scripts/smoke_*.py` PTY harnesses are
  dev-side, not product-side (DC-025), and run on macOS but not Windows.
  Unit tests are the Windows gate; document the limitation rather than porting
  the harnesses in these cards.
- **No windowing/console assumption.** A modern Windows Terminal is required
  for a usable experience; legacy conhost is limited. Documented, not solved.

## Out of scope

- A Homebrew tap/formula and a winget/Scoop manifest — noted as optional
  follow-ups inside the cards, not deliverables.
- Code signing *identities* (the owner must supply credentials); the cards
  document the path and ship unsigned-but-runnable artifacts.
- Windows ARM64 and macOS universal binaries as a hard requirement.

## Definition of done (plan)

- [ ] `.github/workflows/ci.yml` exists and runs green on all three OSes.
- [ ] `src/terminal/pty.rs` is the single shell-profile/cwd seam.
- [ ] Cards 061 and 062 are complete (each has its own DoD).
- [ ] README "Building" and "Distributing" cover macOS and Windows.
- [ ] A signing/trust ADR is recorded (or explicitly deferred with a note).
- [ ] CHANGELOG `[Unreleased]` session summary appended.

## References

- DC-025 (portability tiers, portable core + named seams), DC-034
  (single-artifact distribution, `scripts/dist.sh`), DC-014 (sidecar
  self-bootstrap), DC-031 (driver-liveness seam).
- `tasks/061-macos-support.md`, `tasks/062-windows-support.md`.
- README §Building / §Distributing to another machine.
