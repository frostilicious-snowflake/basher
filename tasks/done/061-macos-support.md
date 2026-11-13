# 061 — macOS support: build, run, and package

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060)
- **MODEL**: (optional) delegate exploration to `explore`; implementation is
  small enough to keep local
- **Origin**: owner request 2026-11-10 — "have this software compiled for
  windows and mac. One card for each platform." Portability tiers are set by
  DC-025 (macOS = tier 2).

## Description

Make Basher build from source, run, and produce a distributable artifact on
macOS, for both Apple Silicon (`aarch64-apple-darwin`) and Intel
(`x86_64-apple-darwin`). Linux must not regress.

"Done" means: `cargo build --release` and `cargo test` are green on macOS, the
terminal core runs (zsh in a PTY, rendered in the alternate screen, resize and
mouse work), the cwd/HUD seams resolve without procfs, and a documented command
produces a `basher` binary a user can copy to another Mac.

### Why this is mostly small

The stack is portable by construction (DC-025): `ratatui`/`crossterm`,
`portable-pty` (Unix PTY), `alacritty_terminal`, and `dirs` (which already
resolves `~/Library/Application Support/basher`). The AI seam needle is the
substring `command not found` (`src/ai/filter.rs:27`), which matches zsh's
`zsh: command not found: x` — so the shell seam needs no detection change. The
`uv` bootstrap (`src/sidecar/uv.rs`) is POSIX (`curl` + `sh`), so the sidecar
should work unchanged.

The real deltas are: **zsh as the default shell** (verify `-i -l`, prompt
capture, and the `:settings` line mirror behave), **procfs absence** (cwd and
RAM), and **packaging/trust** (Gatekeeper).

## Findings (audited 2026-11-10)

- `src/terminal/pty.rs:17` — `DEFAULT_SHELL = "/bin/bash"`; line 73 reads
  `$SHELL` (macOS defaults to `/bin/zsh`), line 75 spawns `-i -l`. zsh accepts
  both flags, but this must be explicit and tested, not assumed.
- `src/terminal/pty.rs:161-164` — `cwd()` reads `/proc/<pid>/cwd`; macOS has
  no procfs, so it always returns `None` → the status strip's cwd, the journal's
  cwd, and the memory drift probe lose their cwd.
- `src/hud/ram.rs:30,94` — reads `/proc/self/status` and walks `/proc`; on
  macOS the RAM badge is simply absent (graceful, but a per-OS source is
  wanted).
- `src/terminal/liveness.rs:66-130` — the driver-liveness guard is unix-only
  and a documented no-op elsewhere; macOS **is** unix, so this path runs
  unchanged (verify `poll(2)` on a macOS pty).
- `src/main.rs:58-95`, `src/app.rs:182-301` — `#[cfg(unix)]` blocks for stderr
  redirect, `tcflush`, termios restore, and signal handlers: all apply to
  macOS unchanged.
- `src/sidecar/uv.rs:21,26,32,44,53` — POSIX `curl` + `sh install.sh`, `uv`/
  `uvx` names: should work on macOS; verify `sh`/`curl` are present (both ship
  with macOS).
- `scripts/dist.sh:24` — refuses non-`x86_64` hosts and only builds Linux
  targets; macOS needs its own path.

## Architecture

- **DC-025** — macOS is tier 2: "must compile and pass unit tests; zsh
  exercised when accessible". All OS-specific behavior goes through the named
  seams (`src/terminal/pty.rs`, `src/config`, `src/hud`).
- **Plan 060** — the shared prerequisites S1 (CI matrix), S2 (shell-profile
  seam), S3 (metrics seam), S5 (distribution seam), S6 (signing ADR).
- **DC-034** — `scripts/dist.sh` is the distribution seam; extend the pattern,
  do not invent a second one.

### The cwd seam (the one design decision)

`cwd()` needs a macOS source. Options, in preference order:

1. **`libproc`** — `proc_pidinfo(PROC_PIDVNODEPATHINFO)` returns the child's
   cwd from the kernel, the direct analogue of `/proc/<pid>/cwd`. Requires a
   `libproc` crate dependency, gated to `cfg(target_os = "macos")`.
2. **OSC 7** — have the shell emit its cwd (`precmd` hook in zsh). No
   dependency, but needs shell rc integration and is zsh-specific.
3. **`lsof -a -p <pid> -d cwd`** — spawns a process per query; too costly for
   a per-frame status strip.

Recommend (1) behind `#[cfg(target_os = "macos")]`, with (2) as a fallback if
the dependency is unwanted. Keep the Linux `/proc` path byte-identical.

## Requirements

1. `cargo build --release` succeeds on macOS for `aarch64-apple-darwin` and
   `x86_64-apple-darwin`; `cargo fmt --check` clean.
2. `cargo test` passes on macOS (audit tests that assume `/proc` or bash and
   gate/relax them; e.g. `pty.rs`'s cwd test at line 240).
3. The PTY spawns zsh (`$SHELL`) as an interactive login shell; the prompt
   renders; the `command not found` seam fires on `zsh: command not found: x`.
4. `cwd()` returns a real directory on macOS and tracks `cd` (the analogue of
   the Linux test at `pty.rs:240`).
5. The HUD RAM badge shows a value on macOS, or is explicitly documented as
   absent (no panic, no `/proc` read).
6. Config, sessions, journal, skills resolve under
   `~/Library/Application Support/basher/` via `dirs` (verify, do not
   hard-code).
7. The `uv` sidecar bootstraps on macOS (Open Terminal, SearXNG, page fetch).
8. `scripts/dist.sh --macos` (or `scripts/dist-macos.sh`) produces a `basher`
   binary for the host arch, prints a sha256, and is documented in the README.
   A `lipo` universal binary is optional.
9. The Gatekeeper path is documented: an unsigned downloaded binary is
   quarantined (`xattr -d com.apple.quarantine ./basher`, or notarization if
   S6 decides to sign).
10. README "Building"/"Distributing" and CHANGELOG `[Unreleased]` updated.

## Implementation plan

1. **Land S1 (CI matrix)** from plan 060. Add a macOS job; let it go red and
   use the output as the worklist.
2. **Confirm the build.** On a macOS runner, `cargo build --release`; fix any
   `#[cfg(unix)]`-adjacent compile errors. Expect near-zero here.
3. **zsh run-through.** Run `basher` in Terminal.app / iTerm2; verify prompt,
   typing, resize, mouse, a full-screen app (`vim`), and that
   `command not found` opens the AI choice. Exercise `:settings`.
4. **cwd seam.** Implement the macOS `cwd()` source chosen above, gated by
   `cfg(target_os = "macos")`; add a macOS-gated unit test mirroring the Linux
   one. Keep the `/proc` path untouched.
5. **Metrics seam.** Add a macOS RAM source (e.g. `mach_task_basic_info` via a
   small gated FFI, or `sysctl`) behind `src/hud/ram.rs`, or document absence.
6. **Sidecar verify.** Run the wizard's tool install on macOS; confirm `uv`
   lands in `~/Library/Application Support` (or `dirs::data_dir()`) and the
   sidecars start and tear down.
7. **Distribution.** Add the macOS path to the distribution seam; build,
   checksum, copy to a second Mac, `chmod +x`, run, confirm the wizard.
8. **Trust.** Apply the S6 decision: either document the quarantine removal or
   wire `codesign`/`notarytool` (owner credentials required).
9. **Docs + log.** README, CHANGELOG, and move this card to `tasks/done/`.

## Open questions

- **S6 signing**: does the owner have an Apple Developer identity, or do we
  ship unsigned with a documented `xattr` step?
- **Universal binary**: one `lipo` artifact, or per-arch downloads? (Owner
  preference; per-arch is simpler and CI-native.)
- **Homebrew**: is a tap/formula a goal, or a later follow-up?
- **`libproc` dependency**: acceptable, or prefer the OSC 7 route to avoid a
  new crate?

## Definition of done

- [x] `cargo build --release` + `cargo test` green on macOS (both arches)
  — arm64 host build + 1184 tests; `x86_64-apple-darwin` release build.
- [x] zsh runs end-to-end (prompt, seam, full-screen app, `:settings`)
  — `scripts/smoke_zsh.py` (real `/bin/zsh`: prompt, `cd`/cwd, vim,
  resize, `command not found`); settings parity covered by
  `scripts/smoke_settings_parity.py`.
- [x] `cwd()` and the RAM badge resolve on macOS (or documented absence)
  — libproc `PROC_PIDVNODEPATHINFO` / `PROC_PIDTASKINFO` /
  `proc_listchildpids`; macOS-gated unit test asserts a live RSS.
- [x] Sidecar (`uv`) bootstraps on macOS
  — the official POSIX installer completed in a temp dir on arm64
  (`uv 0.13.7`); the wizard/consent E2E (`smoke_wizard_searxng`,
  `smoke_wizard_fetch`) passes with the new path seam.
- [x] Distribution command produces a checksummed `basher` artifact
  — `./scripts/dist.sh --macos` → `dist/basher` (arm64, 8.9 MB, sha256).
- [x] CONVENTIONS.md rules respected (no `unwrap` in prod paths, seam routing)
- [x] README + CHANGELOG `[Unreleased]` updated
- [x] ADR recorded if the cwd/signing decision is new (else reference DC-025/S6)
  — DC-056.
- [x] Task card moved to `tasks/done/`

## Completion notes (2026-11-12)

- Seams landed: `config::{config_dir,data_dir,state_dir}` (XDG-first; state
  falls back to data), `pty::cwd_of` (libproc on macOS, `/proc` unchanged on
  Linux), `hud::ram` (libproc), keep-the-tail truncation for undo drift
  details, `strip = "none"` for release, rustup resolution in `basher.sh`,
  and the host-platform `dist.sh`.
- E2E harness portability found four latent macOS assumptions: GNU `ls`
  wording, `TMPDIR` vs `/tmp`, raw ratatui diffs instead of an emulated
  screen, and blocking reads after a readable `select` on a PTY master.
  All are fixed in the smokes (`smoke_zsh` added; undo-drift/memory/
  intent-routing adjusted).
- Signing/notarization stays deferred (S6, no owner identity); the README
  documents the quarantine `xattr` step. Universal `lipo` binary is
  optional and not shipped; per-arch host builds are the supported path.
- Integration note (2026-11-13): the card was rebased onto the managed
  llama.cpp work (DC-053–055) and renumbered to DC-056. That work added a
  third sidecar whose paths bypassed the seam (`dirs::state_dir()` +
  `data_local_dir()`); `sidecar::llamacpp::default_dirs` now derives from
  `config::{state_dir,config_dir}` like its siblings, so the local model
  lands in the same place on macOS and honors the `XDG_*` isolation the
  PTY smokes rely on.


## References

- DC-025 (portability), DC-034 (distribution seam), DC-014 (sidecar
  bootstrap), DC-031 (liveness seam).
- `plans/060-cross-platform-builds.md` (shared prerequisites, sequencing).
- `src/terminal/pty.rs`, `src/hud/ram.rs`, `src/sidecar/uv.rs`,
  `scripts/dist.sh`, `README.md` §Building/§Distributing.
- `tasks/062-windows-support.md` (the sibling card).
