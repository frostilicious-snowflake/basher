# 173 — Windows shell styles: docs and the bash smoke

- **Type**: chore (docs) + chore (harness)
- **Phase**: cross-platform (plan 113; tier 2 — Windows)
- **Status**: **Scoped — no implementation.** Resolved in
  `plans/113-windows-bash-shell.md`. This is plan card **113d** — it lands last.
- **Origin**: plan 113.
- **Depends on**: 170, 171, 172, 174 (it documents and exercises all of them, and
  runs a build).

## Description

Document the two Windows styles and prove the bash route end to end. The README
gains a Windows section: the two styles, that bash requires Git for Windows /
MSYS2, PowerShell's reachability, and that `cmd` is reachable by invocation but
is **not** a style. A new `scripts/smoke_windows_bash.py` (ConPTY) proves the
bash route: a bash prompt, `cd` followed by an OSC 7 cwd update, and
`powershell -Command "…"` working *from* bash (the reachability guarantee).

## Architecture

- `README.md` — the Windows section.
- `scripts/smoke_windows_bash.py` — mirrors `scripts/smoke_windows.py`
  (ConPTY; stub LLM; isolated config; asserts against the release binary).
- Windows-only by design; POSIX-only harnesses stay POSIX-only.

## Requirements

1. README documents both styles, the bash dependency (Git for Windows / MSYS2),
   PowerShell reachability, and that `cmd` is reachable but not a style.
2. `scripts/smoke_windows_bash.py`: (a) bash prompt appears; (b) `cd` updates the
   live cwd via OSC 7; (c) `powershell -Command "…"` from bash works.
3. The smoke is documented as Windows-only.

## Implementation plan

1. Write the README Windows section.
2. Write the ConPTY smoke, modelled on `smoke_windows.py`.
3. Run it on Windows against the release binary.

## Open questions

None.

## Definition of done

- [ ] README documents the two styles + the bash dependency + the cmd caveat.
- [ ] `scripts/smoke_windows_bash.py` passes on Windows (prompt, OSC 7 cwd,
      `powershell` reachability).
- [ ] `cargo fmt --check` clean; version bumped per `AGENTS.md`.
- [ ] Session summary in `CHANGELOG.md` `[Unreleased]`; card moved to
      `tasks/done/`; working tree clean.

## References

- `plans/113-windows-bash-shell.md`; `scripts/smoke_windows.py` (the template).
- Cards 170, 171, 172, 174.
