# 155 — The stale-Enter gate must not misfire when the line and its Enter arrive in one burst

- **Type**: bugfix (routing/trust), or a dismissal with evidence
- **Phase**: Phase 3 — routing/trust (the same class as cards 107 / 128 / DC-092).
- **Severity**: `S3` as it stands today (an extra confirmation for a line the
  owner did type); `S2` if a bursted line can be reconciled to the **wrong**
  text, because the gate exists to stop exactly that.
- **Origin**: `BR-020` (2026-11-20, surfaced while fixing card 132's harness) —
  "a command sent as one burst right after unmodelled input is withheld by the
  stale-Enter gate".

## Description

At a `Stale` Enter (task 107 / DC-092), Basher reconciles the mirrored line with
the grid before routing anything: the key handler calls `App::recover_prompt_line`
→ `recover_line_from_grid` (`src/app/recovery.rs`). When the recovered text comes
back empty the gate **asks** rather than forwarding blind (the `None` arm in
`src/app.rs`: `AskReason::Unsure`, the Enter withheld) — that is the intended
policy and this card does not weaken it.

The observation (BR-020): when the whole command **and** its `Enter` arrive in one
burst, the grid has not yet been repainted with the shell's echo, so the recovery
reads `0` characters, the gate asks, and a line the owner did type needs a second
confirmation. `BASHER_TRACE=1` shows `mirror: Enter at Stale confidence (N
mirrored chars)` then `mirror: grid anchor …, recovered 0 chars`.

Two deliverables, in order:

1. **Settle reachability — is there a *human* path?** Candidates to test:
   - input coalesced on a lagging link (SSH / mosh, a loaded machine): the typed
     characters and the `\r` land in one PTY read;
   - scripted or automated input (`tmux send-keys`, `expect`, a keyboard macro);
   - an unmodelled key (`F12`, `Ctrl+Shift+B`) immediately followed by a typed
     line whose `Enter` shares its read.
   A **bracketed paste is probably *not* the path**: `LineWatcher::observe_paste`
   (`src/input/builtins.rs`) disarms the mirror on any control character, and a
   pasted line break is one — so a multi-line paste bypasses the gate while
   leaving readline to run the line. Confirm that; do not assume it, and if the
   paste path *is* reachable, say so plainly.
2. **If it is reachable, fix the race — and only the race.** When the first grid
   read is empty at a `Stale` Enter, wait for the echo to settle, read again,
   then fall back to asking. `PromptCapture` (`src/app/recovery.rs`) already owns
   exactly this idea (`observe` / `settling` / `pause`) for the AI prompt — reuse
   it rather than inventing a second settle. The retry must be **bounded** (a
   fixed number of frames or a short deadline, never a hang) and only the
   `Stale`+empty-read path may pay for it.
   If reachability is **not** established, close this card as a dismissal: record
   the experiment in the card, delete it, and say so in the commit message.

**The gate's policy does not change: an unreadable line is never forwarded blind.**

## Architecture

- `src/app.rs` — the `Enter` gate around `take_submitted_line()`: the `Exact`
  fast path, `recover_prompt_line()`, the empty-recovery `None` arm that raises
  the `Unsure` gate, and the routing below it. (`src/app.rs` was split by cards
  143–152; grep by symbol name.)
- `src/app.rs` — `App::recover_prompt_line` and the two `mirror:` trace lines the
  reproduction quotes.
- `src/app/recovery.rs` — `recover_line_from_grid`, and `PromptCapture` with its
  `observe`/`settling`/`pause` settle loop (the shape to reuse).
- `src/input/builtins.rs` — `LineWatcher`: `Confidence::{Exact,Stale}`,
  `take_submitted_line`, `observe_paste`, `armed()`.
- Sibling cards: **107 / DC-092** (the gate), **DC-080** (ask, never forward
  blind), **128** (the same gate's *other* defect — the ask must show the line it
  will send), **129** (the fallback anchor — another residual of this recovery).

## Requirements

1. Reachability settled with a recorded experiment (a trace, a reproducer, or a
   deliberate "cannot be reached because …").
2. If reachable: the retry is bounded and confined to the empty-read `Stale`
   path; no new wait on the ordinary path; the gate's policy unchanged.
3. No change to what the `Unsure` gate *sends* (card 128's subject) and none to
   the fallback anchor (card 129).
4. `cargo test` stays green, plus the mirror/gate tests and `smoke_paste` if a
   paste conclusion is asserted. A product fix here bumps `z`.

## Implementation plan

1. Reproduce under `BASHER_TRACE=1` (BR-020's steps) and decide reachability;
   write the finding into this card **before** changing any code.
2. Implement the bounded settle-retry behind the empty-recovery branch, reusing
   `PromptCapture`'s settle shape.
3. Test: a unit test for the retry (an empty first read that fills in on the
   second), the existing mirror/gate tests, and the touched smokes.
4. Bump `z`, add the CHANGELOG bullet, move the card to `tasks/done/`.

## Resolved (2026-11-28)

- **No auto-confirm.** The gate may re-read, but a human still confirms, exactly
  as today (card 128 owns the confirmation's wording). A line the owner typed is
  still a line the owner confirms.
- **One bounded retry.** If the second read is also empty, the `Unsure` gate
  fires. The retry is bounded by a fixed frame count / short deadline — never a
  hang — and only the `Stale` + empty-read path pays for it.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`
- [ ] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `BR-020` (deleted from `BUG_REPORTS.md` when this card was written)
- Cards 107, 128, 129; `DECISIONS.md` DC-080, DC-092
- `src/app/recovery.rs`, `src/input/builtins.rs`
