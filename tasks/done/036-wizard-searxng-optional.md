# 036 — Wizard: SearXNG setup must be optional, robust, and never trap the user

- **Type**: bugfix + feature (owner-reported 2026-11-10: on a new machine the
  wizard "prevents me from moving forward… I can't get past the searxng
  setup… the wizard offers two instances on localhost (port 8888 and 8080)
  but none of them get installed. None of them get started. Tests fail and
  I can't move forward — stuck at the wizard. … the text is garbled all over.
  Please go through the entire wizard, make it beautiful and robust. It
  should be the same as for open-terminal — the wizard downloads, installs
  and runs searxng OPTIONALLY. User must be able to skip installing searxng
  if they don't want web search.")
- **Origin**: owner's real first launch on a bare Linux machine.

## Root cause (verified)

1. **Two phantom instances**: `searxng::candidates` always probes the config
   URL + `localhost:8080` + `localhost:8888`. On a bare machine all three
   are dead, and the Found phase rendered two `✗ unreachable` rows for
   instances that were never installed.
2. **Stuck**: in an all-dead Found phase, Enter re-tested (useless); the
   only escape was `n`, buried in a 92-char hint that truncated at 80
   columns. After `n`, a bare machine (no docker, no uv on PATH — the
   sidecar's managed uv was invisible to the check, no git for the clone
   step) landed on Failed "neither docker nor uv is available" — a dead
   end with no way out.
3. **Garbled text**: the wizard rendered with width-blind `draw`; long lines
   (hints, validation errors, the Review summary, Failed messages) hard-cut
   mid-sentence at 76–80 columns.

## Design (DC-035)

1. **Skip from every phase** — new `SetupIntent::Skip` in the shared state
   machine (wizard *and* settings panel): `tools.searxng.enabled = false`,
   sub-flow closes. `s`/`S` works in Detecting, Found, Choosing, Running,
   Success, Failed; the Choosing screen gains an explicit
   "Skip — no web search (s)" option (always listed, walkable, Enter skips).
2. **All-down detection → straight to Choosing** (no dead rows).
3. **Bare-machine robustness**: `resolve_uv` accepts the sidecar's managed
   `uv` (`~/.local/share/basher/uv/uv`); new `git_available` gates the venv
   path and the UI names the missing prerequisite; every Failed message
   states what is missing, how to get it, and the way out.
4. **Width-aware rendering**: `draw_truncated` (clip + ellipsis) and
   `draw_wrapped` (word-wrap, returns next row) in `wizard::mod`; applied to
   the LLM screen's error/test lines, the Review summary, the Choosing
   command preview, and the Failed message; all hint lines fit 80 columns.

## Verification

- `cargo test` (956 pass), incl. new unit tests: skip from all six phases,
  all-down → Choosing, `resolve_uv` sidecar path, venv commands using the
  resolved uv, git-missing and no-tools Failed messages, Choosing option
  list/focus/keys, the settings sub-flow's skip line and prerequisite notes.
- `python3 scripts/smoke_wizard_searxng.py` (bare-machine PTY simulation —
  temp HOME/XDG dirs, PATH without docker/uv/git/curl, Native LLM mode):
  full wizard walk, detection reaches a decision phase, the phase offers
  the skip, `s` closes the sub-flow, Review shows "SearXNG: off", the app
  starts, Ctrl+Q exits 0, saved config has `llm.mode: "native"` and
  `tools.searxng.enabled: false`. 13/13 checks.
- clippy + fmt clean (only pre-existing warnings remain).

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-035
- [x] Task card moved to `tasks/done/`

## References

- DC-014 (sidecar self-bootstrap — the managed uv), task 015 (guided setup),
  task 026 (per-candidate Found phase), task 027 (shared state machine with
  the settings panel), DC-025 (portability tiers).
