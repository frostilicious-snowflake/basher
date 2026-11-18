# 116 — Windows: distribution (dist.ps1, artifact names, trust docs)

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060, S5 + S6)
- **Origin**: split out of 062 (owner: "full parity, well-scoped cards",
  2026-11-18). Owner decision: **ship unsigned**, document SmartScreen.
- **Depends on**: 062 (builds and runs). 114 can land after this.

## Description

One documented command on Windows produces a copyable `dist\basher-windows-*.exe`
with a sha256, from a clean checkout, without the developer having to know about
`vcvars` or LLVM. Plus: the naming rule, the `dist.sh` pointer, and the trust
(SmartScreen) documentation.

## Current state (verified 2026-11-18)

- `scripts/dist.sh:24,88-92` — Linux x86_64 / macOS only; its Windows branch
  prints "not supported yet" and exits 1.
- DC-059 names artifacts `basher-<os>` with **no arch suffix**. Windows needs
  two binaries per build (ARM64 and x64), so the rule has to change — macOS has
  the same latent collision.
- No `dist\` content is tracked (gitignored), no Windows artifact has ever been
  produced.
- Build prerequisites are not on PATH by default on this machine: `cl` needs
  `vcvarsall.bat`/`vcvarsarm64.bat`, and `ring`'s build script needs
  `clang` from `C:\Program Files\LLVM\bin` (a plain `cargo build` fails in
  `ring` with `failed to find tool "clang"`).

## Architecture

- **DC-034** — one self-contained artifact: `basher.exe` (no DLLs beyond the
  MSVC runtime shipped by Windows, no assets directory). Verify with a copy to a
  second machine.
- **DC-059 amendment** — artifact names carry an architecture:
  `basher-<os>-<arch>` (`basher-windows-arm64.exe`, `basher-windows-x64.exe`,
  and, when touched, `basher-linux-x86_64`, `basher-macos-arm64`). Update
  `dist.sh` in the same change so the rule is one rule.
- **DC-025 / plan 060 S5** — the distribution seam.

## Requirements

1. `scripts/dist.ps1`:
   - finds Visual Studio through `vswhere.exe`
     (`%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe`),
     preferring the newest install with the C++ workload, and runs the matching
     `vcvars*` script in a child `cmd` so the parent shell is untouched;
   - prepends the LLVM `bin` directory (resolve via `vswhere` too, or the
     documented default) so `ring` finds `clang`;
   - builds the host target (ARM64 here) and `--target x86_64-pc-windows-msvc`;
   - copies to `dist\` under the DC-059 names, prints both paths and
     `Get-FileHash -Algorithm SHA256` for each;
   - fails loudly, naming the missing prerequisite (VS C++ tools, LLVM,
     target), instead of a cargo error deep in a build script.
2. `scripts/dist.sh`'s Windows branch points at `dist.ps1` (no "not supported"
   dead end), and its artifact names adopt the arch suffix.
3. README:
   - "Building" — Windows section: MSVC toolchain + LLVM, `dist.ps1` as the
     supported path, `cargo build` only from a Developer PowerShell;
   - "Distributing" — the two Windows artifacts and their names;
   - **Windows Terminal is required** (ConPTY host; `cmd.exe`'s own window is a
     different, untested console — the old conhost path may not render the alt
     screen correctly);
   - **SmartScreen** — unsigned binary: "More info → Run anyway", and
     `Unblock-File .\basher-windows-x64.exe` for the zone marker;
   - what is not covered yet (if 114/115/118 are still open at the time).
4. DC-059 amended in `DECISIONS.md`; ADR note for the unsigned/SmartScreen
   decision (S6) — no certificate, no signing identity, document the trade-off.
5. Verification: build both artifacts, copy each to a second Windows machine
   (or a clean VM), run, complete the wizard, quit. Record the sha256s.
6. CHANGELOG `[Unreleased]`; version bump per AGENTS.md (feature → minor).

## Implementation plan

1. Write `dist.ps1` for the host target only; get one artifact out.
2. Add the cross target; fix the `clang`/`vcvars` discovery until a clean
   `pwsh -File scripts\dist.ps1` works from a plain shell.
3. Add names + hashes; update `dist.sh` (branch + names).
4. Amendment to DC-059 + SmartScreen ADR text.
5. README sections; CHANGELOG; version.
6. Copy-to-second-machine verification; move the card.

## Open questions

- RESOLVED: **one child `cmd` per target** — `vcvarsall.bat arm64` for
  `aarch64-pc-windows-msvc`, `vcvarsall.bat x64` for `x86_64-pc-windows-msvc`.
  Both builds succeeded with that arrangement, so it is measured, not guessed.
- RESOLVED: **`basher-<os>-<arch>` everywhere** (DC-059 amended). Windows ships
  two binaries per build and `basher-windows` cannot name both; macOS has the
  same latent collision, so the rule is uniform rather than a Windows special
  case.

## Definition of done

- [x] `scripts\dist.ps1` produces both Windows artifacts + sha256 from a plain
      PowerShell — run by the implementer twice and once end-to-end by the
      reviewer from a plain PS 5.1 (no MSVC environment, no `clang` on PATH)
- [ ] Artifacts run on a second machine (wizard completes) — **not verified**:
      there is no second machine or VM here. Both artifacts run `--version` on
      this one (the x64 binary under ARM64 emulation); the copy instructions and
      the SmartScreen step are in the README's Distributing section
- [x] DC-059 amended; unsigned/SmartScreen documented
- [x] README Building/Distributing cover Windows; CHANGELOG + version 0.20.2
- [x] Card keeps a status line and moves to `tasks/done/` only when the branch
      merges

## References

- DC-034 (single artifact), DC-059 (artifact naming), DC-025 (tiers).
- Plan 060 S5/S6. 062 (core), 114 (sidecar), 117 (CI).

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **Four files**: `scripts/dist.ps1` (new, 142 lines), `scripts/dist.sh` (the
  arch suffix plus the Windows pointer), `README.md` (Building + Distributing),
  `DECISIONS.md` (the DC-059 amendment). Version 0.20.2.
- **The script is proven, not asserted**: `powershell -NoProfile
  -ExecutionPolicy Bypass -File scripts\dist.ps1` — the exact user-facing
  command — was run from a plain PS 5.1 with no MSVC environment and no `clang`
  on PATH, and produced both artifacts with their sizes and SHA-256 hashes.
- **Two bugs found by running it**, both fixed: PowerShell does not expand
  `$cargo.Source` inside a double-quoted string (the temp `.bat` received the
  literal text), and PS 5.1 decodes a BOM-less UTF-8 script as ANSI, so an em
  dash closed a string literal mid-line — `dist.ps1` therefore carries a **UTF-8
  BOM** on purpose, which is PowerShell's native on-disk form.
- **Review findings fixed before landing**: the docs said `basher-mac-x86_64`
  while the code emits `basher-mac-x64` (README ×2, the `dist.sh` header, the
  DC-059 amendment); the README still claimed the RAM badge had no Windows probe
  after card 115 landed; `Set-Content -Encoding ascii` became `OEM`, the codepage
  `cmd.exe` actually reads, so a non-ASCII install path survives into the child's
  `PATH`.
- **Verification**: `bash -n` on the **index blob** (LF — what a Linux or macOS
  clone checks out) parses clean; `dist.sh`'s Linux path and its Windows pointer
  were exercised under WSL with `uname` shims; both artifacts report
  `basher 0.20.2`.
- **Accepted limits**: no second machine, so the copy-and-run check belongs to
  the owner; SmartScreen cannot be triggered on the build machine; `pwsh` 7 is
  not installed here, so only PS 5.1 was exercised (the script uses no 7-only
  syntax).
