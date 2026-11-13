# 069 — The distribution artifact is named for its platform

- **Type**: chore
- **Phase**: Phase 4
- **Origin**: owner request (2026-11-13): "jag ser att dist.sh bygger en binär
  som heter basher oavsett system. Ändra så att den bygger basher-linux på
  linux och basher-mac på mac och basher-windows på windows (även om det
  systemet inte finns än)."

## Description

`scripts/dist.sh` wrote `dist/basher` on every host, so the one file a user is
told to copy to another machine never said which platform it was built for.
The artifact must be named for its platform, including the Windows name that
cannot be produced yet.

Acceptance criteria:

- macOS → `dist/basher-mac`; Linux → `dist/basher-linux`.
- A Windows host is recognized and refused with a message naming
  `dist/basher-windows` (DC-025 tier 3, task 062).
- Every other behaviour (glibc default, `--static` musl, `--macos`, the
  rustup PATH resolution, the sha256 line) is unchanged.

## Architecture

- `scripts/dist.sh` — `uname -s`/`-m`, the `--static`/`--macos` argument, the
  per-OS `TARGET` selection, the `cp`/`wc -c`/`sha256`/`file` block.
- DC-034 (the distribution seam, whose artifact name this supersedes),
  DC-056 (the macOS host branch), DC-059 (this change).
- README "Distributing to another machine".

## Requirements

1. `DIST_OS` ∈ `mac` | `linux` | `windows`, derived from `uname -s`
   (`MINGW*`/`MSYS*`/`CYGWIN*` count as Windows).
2. `ARTIFACT="dist/basher-$DIST_OS"` used by every path in the script.
3. Windows: exit 1 with the artifact name and the blocking task in the
   message.
4. `file -b` printed on every host (was static-musl only).
5. No change to what is built or how it is linked.

## Implementation plan

1. Resolve `DIST_OS`/`ARTIFACT` after `uname`, before the argument parsing.
2. Switch the platform checks on `DIST_OS`; add the `windows` branch.
3. Point `cp`, `wc -c`, `sha256` and `file` at `$ARTIFACT`; print the
   basename in the ship-it lines.
4. Update the header usage/`basher-<os>` note.
5. Verify on macOS, with a Windows `uname` shim, and the two error paths.
6. Document: README dist section, CHANGELOG `Changed`, DC-059.

## Open questions

- None. An arch suffix (`basher-mac-arm64`) and a `basher-linux-static` name
  were considered and deliberately left out (DC-059 alternatives).

## Definition of done

- [x] Code written and run (`./scripts/dist.sh` + shim + error paths)
- [x] All affected tests pass (no code under test; suite still green)
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-059)
- [x] Task card moved to `tasks/done/`

## Verification

- `./scripts/dist.sh` → `[dist.sh] artifact: …/dist/basher-mac (8984504
  bytes)`, sha256 `b32b6e74…`, `platform: Mach-O 64-bit executable arm64`.
- `uname` shim reporting `MINGW64_NT-10.0-22631` → `dist.sh: Windows is not
  supported yet (DC-025 tier 3, task 062)` + `the MSI-ready build would be
  named dist/basher-windows`, exit 1.
- `./scripts/dist.sh --static` on macOS → `--static is a Linux-only (musl)
  build`, exit 1; `./scripts/dist.sh --wat` → usage, exit 1.

## References

- `DECISIONS.md` DC-034, DC-056, DC-059
- `README.md` § Distributing to another machine
- `tasks/062-windows-support.md`
