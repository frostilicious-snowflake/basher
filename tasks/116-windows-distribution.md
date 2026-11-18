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

- Does the arm64 build need `vcvarsarm64.bat` *and* the x64 `vcvarsall.bat`
  (two child shells), or can one `vcvarsall` environment do both with
  `--target`? Verify; the script should encode whichever works, not guess.
- Keep `basher-linux`/`basher-macos` as they are and special-case Windows, or
  adopt `basher-<os>-<arch>` everywhere? Recommend everywhere now (one rule,
  and macOS ARM is coming).

## Definition of done

- [ ] `scripts\dist.ps1` produces both Windows artifacts + sha256 from a plain
      PowerShell
- [ ] Artifacts run on a second machine (wizard completes)
- [ ] DC-059 amended; unsigned/SmartScreen documented
- [ ] README Building/Distributing cover Windows; CHANGELOG + version
- [ ] Card moved to `tasks/done/`

## References

- DC-034 (single artifact), DC-059 (artifact naming), DC-025 (tiers).
- Plan 060 S5/S6. 062 (core), 114 (sidecar), 117 (CI).
