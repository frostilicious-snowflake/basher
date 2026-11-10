# 035 — Single self-contained artifact runnable on another Linux machine

- **Type**: feature (owner request 2026-11-10: "I need a way to have a single
  library [binary] that I can run on a different linux computer. Can we arrange
  that somehow?")
- **Origin**: owner wants to carry Basher to another Linux box.

## Findings

- The binary is already self-contained: pure-Rust dependency tree
  (`reqwest` on rustls — no OpenSSL/system libs), the only system dependency
  on Linux is glibc. The build host is Debian 13 (glibc 2.41), so a plain
  `cargo build --release` here will not run on older distros (e.g. Ubuntu
  20.04, glibc 2.31).
- The `x86_64-unknown-linux-musl` rustup target is already installed
  (musl-gcc present) → a **fully static** single-file build is possible and
  runs on essentially any x86_64 Linux.
- The Open Terminal sidecar (DC-014) self-bootstraps on a new machine: it
  downloads the pinned `uv` into `~/.local/share/basher/uv/` (needs network +
  curl on first run) and tears itself down on exit. Config, sessions, and
  journal are per-machine under `~/.config/basher/`.

## Design (DC-034)

`scripts/dist.sh` produces one artifact in `dist/`:

- default: `cargo build --release` → `dist/basher` (glibc build; fine on
  recent distros, including this one)
- `--static`: `--target x86_64-unknown-linux-musl` → fully static, runs on any
  x86_64 Linux
- prints the sha256 of the artifact for verification.

The target machine needs nothing but the binary (plus network + curl for the
sidecar on first run, if the Open Terminal tool is wanted). First launch runs
the usual onboarding wizard locally.

## Verification

- `./scripts/dist.sh` and `./scripts/dist.sh --static` both produce a working
  `dist/basher` (run with `--help`-equivalent smoke: splash + clean exit);
  static artifact verified with `file` (statically linked).
- No code changes; docs only (README "Distributing to another machine").

## Definition of done

- [x] `scripts/dist.sh` works (both modes)
- [x] README documents the distribution path
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-034
- [x] Task card moved to `tasks/done/`

## References

- DC-014 (sidecar self-bootstrap), DC-025 (portability tiers), Cargo.toml
  (rustls, no system deps), `basher.sh` (build-if-stale launcher).
