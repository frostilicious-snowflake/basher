# 153 — `smoke_test.py` is not isolated: it drives the real shell and the developer's config

- **Type**: test triage + fix (a suite whose verdict depends on the machine)
- **Phase**: Phase 4 — presentation / verification.
- **Severity**: S3 — a rough edge: the harness goes red (or green) for reasons
  that have nothing to do with Basher's code, and a suite whose result depends on
  whose laptop runs it teaches people to ignore red.
- **Origin**: observed by the owner and the agent across sessions and recorded as
  a standing known failure while verifying the app-extraction sprint
  (2026-11-20). No `BR-NNN` row: it was captured as a note, not a fresh sighting.

## Description

`scripts/smoke_test.py` launches `target/release/basher` with **no environment
isolation**: it inherits `$HOME` (and so the developer's
`~/.config/basher/config.json`) and the login shell's rc files. It then drives
the *real* login shell:

```
echo MARKER_$((6*7))              → asserts MARKER_42 in the PTY bytes
thiscmddefinitelydoesnotexist123  → asserts "[basher:ai-seam] command not found"
```

Today the third check — `"AI seam fired"` — **fails on a developer machine** and
passes on a clean one, because the harness assumes a first-run state it never
sets up. Whether the seam line is emitted at all depends on the machine's config
(AI on/off, the provider and model, the shell dialect and its rc files), none of
which the harness controls.

Acceptance criteria:

1. The harness runs against an **isolated config home**, the pattern the other
   smokes already use (`scripts/smoke_notes.py:236` sets
   `env["XDG_CONFIG_HOME"] = config_home`), so its verdict is identical on every
   machine, with or without an existing `~/.config/basher`.
2. The seam check asserts a state the harness **sets up** (AI enabled with the
   stub LLM the other harnesses use, or a state in which the seam is guaranteed
   to log) — or it is replaced by a check on that guaranteed state. It must still
   prove what the file exists to prove: the PTY, input forwarding, and the AI
   seam firing on a nonsense command.
3. No check depends on the developer's shell rc files or on any file under the
   real `$HOME`.

## Architecture

- `scripts/smoke_test.py` — `drive_until` (~100), the shell phase (~115-127), the
  `checks` dict (140-144), the failure dump (~155-165).
- The isolation pattern to copy: `scripts/smoke_notes.py:236`
  (`env["XDG_CONFIG_HOME"] = config_home`, plus the isolated config/stub LLM the
  other harnesses build).
- Basher resolves its config directory through `crate::config::config_dir()`,
  never `dirs::config_dir()` directly (`AGENTS.md`, the portability rule), so an
  isolated `XDG_CONFIG_HOME` (POSIX) / `APPDATA` (Windows) is enough.
- `AGENTS.md` (smoke-harness notes), DC-025 (portability tiers).

## Requirements

1. Set up an isolated config home — and a fixed shell if the harness needs one —
   before spawning Basher; every byte the harness reads must come from that
   world.
2. **Reproduce the failure first, under isolation, and record the real cause in
   this card** — do not guess it. The likely shape: with AI enabled the nonsense
   command starts a real turn instead of only logging the seam marker, so the
   expected `[basher:ai-seam] command not found` line never appears. Confirm from
   the emitter in `src/` before choosing what state to set up.
3. Keep the check that already passes ("shell ran command (MARKER_42)")
   unchanged.
4. A harness-only fix needs **no version bump** — say so explicitly in the commit
   and the CHANGELOG, as cards 131/134 do.

## Implementation plan

1. Run `python3 scripts/smoke_test.py` today; capture the failure and the seam
   emitter's condition verbatim.
2. Add the isolated `XDG_CONFIG_HOME` (and the stub LLM / AI-enabled state the
   seam check needs) following `scripts/smoke_notes.py`.
3. Re-run to green — twice — and once with a deliberately dirty real config to
   prove the isolation holds.
4. Note the change in `CHANGELOG.md`; move the card to `tasks/done/`.

## Open questions

- Is the seam line emitted only when **no turn starts** (AI off), or also during
  a turn? Settle it from the `[basher:ai-seam]` emitter, then pick the state the
  harness should set up.

## Definition of done

- [x] The harness is green and machine-independent (run twice)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bump only if product behaviour changes (a harness-only fix does
      not need one — say so explicitly if so)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## Implementation notes (landed — harness-only, no version bump)

- **The card's premise was wrong, and the fix is better for it.** The seam check
  was not config-dependent: it asserted `[basher:ai-seam] command not found`, a
  string deleted from `src/` in `db4ea6a` (task 005 phases E–F) when the seam
  began starting real turns. `grep -rn "ai-seam" src/` is empty today; the seam is
  `src/ai/seam.rs`'s `CommandNotFoundDetector` → `App::on_command_not_found`
  (`src/app.rs`), which starts a turn when AI is on and sends diagnostics to
  `~/.local/state/basher/basher.log`, never to the PTY.
- The line is therefore not gated on AI on/off — it is gone in every state. The
  two seam checks now assert the **streaming turn request the stub server
  receives**, and that it carries `thiscmddefinitelydoesnotexist123`.
- A bare nonsense word would be routed to the assistant by the intent router
  (DC-044) and never reach the seam; the harness keeps it a shell line with
  `… || true`.
- Isolation: temp `XDG_CONFIG_HOME`/`XDG_STATE_HOME`/`XDG_DATA_HOME`/`APPDATA`, a
  clean `bash --noprofile --rcfile` shell, and the `scripts/smoke_notes.py` stub
  LLM. `MARKER_42` is unchanged.
- Verified: green twice, and green once with a dirty `HOME` (rc banners, a
  `DIRTY#$` prompt) — the verdict no longer depends on the machine.
- `scripts/smoke_test.py` only (186 insertions, 39 deletions).

## References

- `scripts/smoke_test.py`, `scripts/smoke_notes.py:236` (the isolation pattern),
  `AGENTS.md` (smoke harnesses, portability).
- Cards 131 / 132 / 134 — the other three pre-existing reds.
