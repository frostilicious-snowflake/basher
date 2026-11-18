# 117 — Windows: CI matrix

- **Type**: chore (infra) + feature (platform support)
- **Phase**: cross-platform (plan 060, S1)
- **Origin**: split out of 062 (owner: "full parity, well-scoped cards",
  2026-11-18). Plan 060 S1 was never landed: the repo has **no `.github/`
  directory at all**, so every platform's green build is a local claim.
- **Depends on**: 062 (a Windows job that is red from day one teaches nothing;
  land it once the core is green).

## Description

Add GitHub Actions CI that proves the three tier-1/2 platforms on every push:
`fmt` once, `test` on Linux, macOS and Windows (x64), and the POSIX smoke
harnesses on Linux/macOS. Windows ARM64 has no hosted runner, so it stays a
documented local step (`scripts\dist.ps1`) until a self-hosted runner exists.

## Current state (verified 2026-11-18)

- No `.github/` directory; no workflow has ever run.
- `Cargo.toml` targets edition 2021, no MSRV pin; rustc on the dev machine is
  1.99.1.
- `scripts/smoke_*.py` are PTY harnesses (`pty`/`termios`) — POSIX only by
  design (plan 060 risks: "E2E stays POSIX"); they must not be wired into a
  Windows job.
- Windows builds need MSVC + `clang` on PATH; hosted `windows-latest` runners
  ship the VS C++ tools and LLVM, but this must be *asserted* by the job (a
  missing `clang` fails inside `ring`'s build script, looking like a source
  error).

## Architecture

- **DC-025** — tiers: Linux tier 1, macOS tier 2, Windows tier 3→2 (062 amends
  the tier). CI encodes the tier list.
- Plan 060 S1 — the sequencing prerequisite for everything else.

## Requirements

1. `.github/workflows/ci.yml` with jobs:
   - `fmt` — `cargo fmt --all --check` on `ubuntu-latest`.
   - `test-linux` — `cargo test --all-targets`; then the smoke harnesses the
     repo's conventions name (whatever `scripts/smoke_*.py` currently expects:
     `python3 script.py` against the release binary — document the exact
     invocation in the workflow, don't invent a runner).
   - `test-macos` — `cargo test --all-targets`.
   - `test-windows` — `cargo test --all-targets` on `windows-latest`, with a
     preflight step that fails with a clear message if `clang` or `cl.exe` is
     not found.
2. Caching: `Swatinem/rust-cache` (or `actions/cache` on `~/.cargo` +
   `target`) keyed by `Cargo.lock` and target triple; no cache poisoning across
   OSes.
3. Concurrency: cancel superseded runs on the same ref.
4. Triggers: `push` to `main` and every branch, plus `pull_request`.
5. Windows ARM64: **not** in CI. Document in the workflow and the README that
   it is built locally via `scripts\dist.ps1` (116) and that a hosted ARM64
   Windows runner does not exist today (verify before writing this down; if a
   preview runner exists by then, add it as a non-required job).
6. A red Windows job must name the failing platform clearly (job names, not
   steps).
7. README status note ("CI covers Linux/macOS/Windows x64; ARM64 Windows is a
   local build") and CHANGELOG `[Unreleased]`; version bump per AGENTS.md
   (chore/infra with a new surface → minor).

## Implementation plan

1. Add `ci.yml` with `fmt` + `test-linux` only; push the branch, confirm green.
2. Add `test-macos`; confirm.
3. Add `test-windows` with the toolchain preflight; push and fix whatever the
   runner exposes (expect a handful of path/display assertions already
   triaged in 062/114).
4. Add the smoke harness job on Linux; keep it advisory until it is stable,
   then required.
5. Branch protection / required checks note in the README (the owner enables it
   in GitHub settings).
6. CHANGELOG + version; move the card.

## Open questions

- Are the smoke harnesses cheap enough for every push (they build a release
  binary and drive a PTY), or should they run on `main` and tags only? Recommend
  `main` + PRs touching `src/terminal`, and every push to `main`.
- Clippy: add `-D warnings` now, or after the Windows warnings are cleaned up
  (062 lists five)? Recommend: advisory (not `-D`) in this card, tighten later.

## Definition of done

- [ ] CI runs on push/PR: fmt, Linux, macOS, Windows x64 tests
- [ ] Windows job fails with a clear message when the toolchain is missing
- [ ] A deliberately broken test is caught on all three OSes (sanity check)
- [ ] README states what CI covers and what it does not (ARM64 Windows)
- [ ] CHANGELOG + version; card moved to `tasks/done/`

## References

- Plan 060 S1. 062 (core), 114 (sidecar), 116 (dist.ps1, ARM64 local build).
- `.github/workflows/` (to be created), `scripts/smoke_*.py`.
