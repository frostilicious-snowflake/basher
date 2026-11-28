# 161 — Basher's idea of "here" can disagree with the shell's cwd

- **Type**: research → bugfix once the mechanism is confirmed
- **Phase**: Phase 3 — the assistant's tool context and the cwd seam.
- **Severity**: `unknown` in the inbox; triage to `S2` if a tool acts on the
  wrong directory (the assistant does something other than what it says), or
  `S3` if it is only the assistant's *explanation* that is misdirected. The
  owner's report describes a concrete wrong answer, so start at `S2` unless the
  reproduction shows only a wording problem.
- **Origin**: `BR-031` (2026-11-25) — the owner, `cd`'d into
  `~/dev/basher/entry/bilder`, "asked to convert the `.mov` files 'in the
  folder'", and the assistant answered about files in `~/Downloads` instead.

## Description

The owner's shell was at `~/dev/basher/entry/bilder`, but the assistant acted
on `~/Downloads`. Two different "here" values exist in the system and they can
disagree:

1. **The cwd the tools resolve against.** The Open Terminal sidecar keeps a
   per-session cwd (keyed by `X-Session-Id`); `run_command` / `read_file` /
   `list_dir` / `search` resolve *relative* paths against it. It is re-synced
   from the shell's cwd (`Pty::cwd()`) once per turn, **best-effort**
   (`src/app.rs`, the "harmonize locations" block).
2. **The cwd the model is *told*.** Today the model learns the directory only
   through `inject_shell_context` (`src/ai/session.rs`), and that function
   **returns the input byte-identical when the shell log is empty** — the
   `Current shell directory: …` line is only appended when at least one shell
   line was captured. The system prompt (`src/agent/prompt.rs`) never names the
   cwd either. So on a turn where the owner simply typed prose (no shell command
   since the previous turn), the model is **never told the directory** and can
   invent one.

That last point is the strongest lead and matches the report: "in the folder"
was a prose ask, the model had to guess "here", and it guessed `~/Downloads`.
The card must *establish* which of the two values was wrong before fixing
anything: it is just as possible that `Pty::cwd()` itself returned a stale or
wrong path, which would move the bug into the seam.

Reproduce with instrumentation, not by guessing:

- Run under `BASHER_TRACE=1` (DC-041) and compare the directory the strip shows
  (`strip_cwd`, refreshed on the HUD tick) with the shell's own prompt and with
  the exact text the assistant received.
- Ask a prose question that forces "here" with **no** preceding shell command
  (e.g. "what is in this folder?"), then ask one **after** running a real
  command, and compare the two — the asymmetry is the fingerprint of lead (2).
- Check the sidecar session cwd directly (the `POST /files/cwd` sync) and
  confirm the session id the sync used is the one the tools use
  (`ToolContext.session_id`).

## Architecture

- `src/terminal/pty.rs` — `Pty::cwd()`: `/proc/<pid>/cwd` on Linux, `libproc`
  (`proc_pidinfo`) on macOS, OSC 7 (`src/terminal/shell_integration.rs`) on
  Windows; the DC-025 cwd seam. Confirm the pid is the shell, not a wrapper.
> **Post-split note (2026-11-28):** `src/app.rs` was split into `src/app/`
> (cards 143–152); locate symbols by name.

- `src/app.rs` — `strip_cwd` (the HUD cwd field, `:681`, refreshed on the tick,
  `:1234`), the turn-start capture `let pty_cwd = self.pty.cwd();` (`:872`), the
  per-turn sidecar session-cwd sync ("harmonize locations"), and
  `with_cwd(pty_cwd)` on the `Agent` (`src/agent/mod.rs:805`).
- `src/ai/session.rs` — `inject_shell_context` (`:54`; the early return when
  `log` is empty, and the `Current shell directory:` line).
- `src/agent/prompt.rs` — `system_prompt_with_skills_and_notes`: the only
  consumer of `cwd` there is the notes index filter; the prompt does **not**
  state the working directory.
- `src/tools/open_terminal.rs` — `set_session_cwd` (`:208`, per-session cwd) and
  the tools' relative-path resolution (`list_dir`/`search` default to `.`).
- Decisions: DC-021 (shell-context injection), DC-025 (the cwd seam), DC-098
  (the resolved shell), DC-109/DC-110 (the sidecar seams).

## Requirements

1. **Reproduction recorded first.** A trace or transcript that shows *which*
   value was wrong (the model's belief, the sidecar session cwd, or
   `Pty::cwd()`) — written into this card before any code changes. If the
   mechanism cannot be reproduced, close the card as a dismissal with the
   experiment recorded, and say so in the commit message.
2. **The model always knows "here".** Whether or not a shell line ran, the
   assistant's context must name the current working directory (the system
   prompt and/or the per-turn context — pick one owner; do not add a second
   drifting copy of the fact).
3. **The tool cwd and the reported cwd agree.** The directory the tools resolve
   relative paths against must equal the directory the model is told and the
   directory the strip shows, for the same prompt. Where they can differ
   (a failed best-effort sync, a `cd` inside a `run_command` that the sidecar
   does not track), that must be a *documented* residual, not a silent one.
4. No regression in the shell-context injection tests or the sidecar cwd tests;
   a product fix bumps the crate version (`z`, or `y` if the model's context
   contract gains a genuinely new line).

## Implementation plan

1. Instrument and reproduce (trace the three values); record the finding here.
2. Fix the confirmed defect at its owner:
   - if the model simply is not told the cwd → make "here" part of the prompt
     context on every turn (a single owner, empty-safe, so an unknown cwd never
     prints a bogus path);
   - if `Pty::cwd()` is wrong → fix the seam (`src/terminal/pty.rs`) and add a
     platform test beside the existing `cwd_resolves_and_tracks_the_shell_directory`.
3. Add tests: the prose-only turn names the cwd; the injection is still
   byte-identical for an empty log if that is the chosen design (reconcile the
   two — do not leave both behaviours).
4. Update the owning docs, CHANGELOG `[Unreleased]`, bump the version, move the
   card to `tasks/done/`.

## Resolved (2026-11-28)

- **Per-turn context owns "here".** The current directory is injected per turn
  beside the existing shell-context injection (`inject_shell_context`), so it
  follows `cd` — the system prompt does not carry a second, drifting copy. The
  injection must be empty-safe: an unknown cwd never prints a bogus path.
- **Confirm the sidecar-restart gap during reproduction.** If the per-session
  cwd does not survive a sidecar restart, make the first-turn sync synchronous
  before the first tool call; otherwise record it as a documented residual.
- **Reproduction-first stands:** if no value is shown to be wrong, close as a
  dismissal with the experiment recorded.

## Reproduction (2026-11-28)

Established with a PTY harness (a stub LLM that records every request body, so
the exact user message the model receives can be read), comparing the three
"here" values:

| Value | Source | Verdict |
|---|---|---|
| `Pty::cwd()` / the strip | `src/terminal/pty.rs`, HUD `strip_cwd` | **Correct.** A `cd /tmp` moves both the strip and `Pty::cwd()` to `/tmp` (and the existing `cwd_resolves_and_tracks_the_shell_directory` test passes). |
| The sidecar per-session cwd | `set_session_cwd`, "harmonize locations" | **Consistent.** Re-synced synchronously to the same `pty_cwd` every turn, before `agent.run`. |
| The model's belief | `inject_shell_context` (`src/ai/session.rs`) | **Wrong — the defect.** |

The decisive asymmetry (one session, AI mode so the router is out of the way):

- Prose ask with **no** shell command since the previous turn →
  `user content = 'what is in this folder?'` — **no directory at all**.
- After `cd /tmp` → `user content = '(Since the previous turn, the user ran
  these shell commands:\n$ cd /tmp\nCurrent shell directory: /tmp)\n\nwhat is
  here?'` — the directory is present.

So the directory reached the model **only** when the shell log was non-empty:
`inject_shell_context` returned the input byte-identical on an empty log, and
the system prompt (`src/agent/prompt.rs`) never states the cwd (its only `cwd`
consumer is the notes-index filter). On the owner's prose ask the model was
never told "here" and invented `~/Downloads`. This matches DC-021's own
decision text — "the shell lines the user ran since the previous AI turn **and
the current cwd** are injected as context" — which the code did not honour.
**No new ADR**: this restores the behaviour DC-021 already specifies.

Sidecar-restart gap (card's Resolved, second bullet): the per-turn sync is
already synchronous, before the first tool call of every turn (the "harmonize
locations" block runs ahead of `agent.run`), so the first turn after a sidecar
restart re-syncs the cwd. The two genuine residuals stay **documented in the
code comment**, not silent: a `cd` inside a `run_command` is not tracked by the
sidecar's session cwd, and a mid-turn sidecar restart loses the session cwd
until the next turn's sync.

## Implementation notes (as built, 2026-11-28)

- `src/ai/session.rs` — `inject_shell_context` now emits the directory
  independently of the log: the `(…)` block is built as an optional
  "Since the previous turn…" sentence (only with lines) plus a `Current shell
  directory: …` line (only with a known cwd). An unknown cwd adds nothing, and
  only a completely empty context (no lines **and** no cwd) returns the input
  byte-identical. The call site (`src/app.rs`, `start_turn_inner`) already
  passed the per-turn `pty_cwd`, so no app change was needed.
- Tests: `the_cwd_is_injected_even_with_an_empty_shell_log` (empty log + cwd →
  names the directory; empty log + no cwd → unchanged) replaces the old
  `an_empty_shell_log_leaves_the_input_unchanged` Some-case assertion.
  `the_shell_log_is_prefixed_with_the_cwd`, `the_cwd_line_is_omitted_without_a_cwd`
  and `only_the_last_30_shell_lines_are_injected` are unchanged and green.
- Version `z` (0.29.10): the context *shape* is unchanged — the same
  `Current shell directory:` line the log path already emitted — so this is a
  bugfix restoring DC-021's contract, not a new line in the model's context.

## Definition of done

- [x] Reproduction recorded (the three cwds compared), then the confirmed defect
      fixed at its owner
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
      (`smoke_notes`, `smoke_persistent_conv`, `smoke_human_lane`)
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; no ADR (DC-021 already specifies this behaviour)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `BR-031` (deleted from `BUG_REPORTS.md` when this card was written)
- `DECISIONS.md` DC-021, DC-025, DC-098, DC-109, DC-110
- `src/terminal/pty.rs`, `src/ai/session.rs`, `src/agent/prompt.rs`,
  `src/app.rs`, `src/tools/open_terminal.rs`
