# 174 — Bash provisioning: the Git-for-Windows notice and a managed MinGit

- **Type**: feature
- **Phase**: cross-platform (plan 113; tier 2 — Windows)
- **Status**: **Scoped — no implementation.** Resolved in
  `plans/113-windows-bash-shell.md`. This is plan card **113e**.
- **Origin**: owner 2026-11-28 — *"check if bash is present system wide, if it
  is, use it. If it isn't available give the user option to install it system
  wide with notice + link OR have basher manage it."*
- **Depends on**: 170 (the same seam — it follows it).

## Description

When bash is not already on `PATH`, offer the user **both** routes, from the
wizard and from `:settings` (parity, DC-050):

- **Install Git for Windows** — a notice plus a link to the official download
  (or `winget install Git.Git`); the user owns the system install.
- **Let Basher install bash** — download Git for Windows' **MinGit** zip into
  Basher's managed sidecar directory, **sha256-verify**, extract and promote it,
  and point the bash style at `<dir>/usr/bin/bash.exe`.

The managed route reuses the existing `sidecar/release` download → verify →
extract → promote flow (the same path the llama.cpp runtime uses). No
administrator rights are needed, teardown follows the sidecar guard, and
**nothing is bundled** in the artifact (DC-034 preserved).

## Architecture

- `src/sidecar/` — the release/install flow, wrapped for a MinGit release.
- `src/config/mod.rs` — `ui.windows_bash_path` (the managed path lands here).
- `src/terminal/pty.rs` — the resolver's managed-install candidate (card 170).
- `src/wizard/`, `src/settings/` — the two offer routes.
- DC-014 (sandboxed three-stage sidecar model), DC-034 (single artifact),
  DC-050 (parity).

## Requirements

1. Bash detection is shared with card 170 (override → `PATH` → managed).
2. Both routes are offered from the wizard and `:settings`.
3. The managed install: download MinGit → sha256 → extract → promote into the
   managed sidecar dir, with no admin rights.
4. After install, the resolver finds `<dir>/usr/bin/bash.exe`.
5. Teardown removes the managed install with the sidecar guard.
6. Nothing is bundled into the distribution artifact (DC-034).

## Implementation plan

1. Wrap the `sidecar/release` flow to fetch a pinned MinGit release.
2. Add the "install Git for Windows" and "let Basher install bash" flows to the
   wizard and `:settings`.
3. Point the resolver at the managed path once present.
4. Tests for the flow; a live managed install on Windows (no admin rights).

## Open questions

None.

## Definition of done

- [ ] Both routes are offered from the wizard and `:settings`.
- [ ] A live managed MinGit install works on Windows **without administrator
      rights**, and then `ui.windows_shell="bash"` resolves to it.
- [ ] Teardown removes the managed install.
- [ ] **Verified on Windows** (the flow is Windows-only).
- [ ] `cargo fmt --check` clean; version bumped per `AGENTS.md`.
- [ ] Session summary in `CHANGELOG.md` `[Unreleased]`; card moved to
      `tasks/done/`; working tree clean.

## References

- `plans/113-windows-bash-shell.md`; DC-014, DC-034, DC-050.
- `src/sidecar/release.rs` (the download → verify → extract → promote flow).
- Cards 170 (the seam), 171 (the surfaces).
