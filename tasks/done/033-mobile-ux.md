# Task 033 — Mobile (44-column) UX hardening

**Status**: done
**Owner context**: Termux on a phone over SSH; effective width ~44 columns and
visible render races on a slow link. Every fix is width-driven and verified at
44×24 and 80×24; no mobile-specific code path.

## Defects and root causes

1. **`:settings` leaked to bash after a turn** — the DC-018 line mirror
   disarms on non-printable keys pressed while a turn/choice owns the
   keyboard, and the commit never re-armed it. Fix: `LineWatcher::rearm_at_prompt`
   at the end of `commit_transcript`; unit test for modal-accept → turn → commit.
2. **Transcript hard-wrapped mid-word** (`your home dire / ctory`). Fix:
   ANSI-aware `wrap_ansi_line` at the current width for every injected body
   line; the answer block wraps at width minus its indent (continuation rows
   stay indented). Shell output is not wrapped.
3. **AI-mode editor row garbled the prompt** (`khas hayar@host:~ $`). The
   per-draw capture raced the shell's post-commit redraw. Fix: `PromptCapture`
   (cursor must end the trimmed row; the same capture must be seen on two
   consecutive draws; 500 ms freeze after a commit; non-ASCII preserving
   strip). The draw loop keeps settling frames.
4. **Context ring rendered twice** (topbar + strip) with a stale 0%. Fix: ring
   only in the bottom strip; percentage is `used/total` from the single
   `context_usage`; unset context size (0) renders no ring anywhere.
5. **Ghost verification** — verified, not assumed: `what` is not a PATH
   executable and the pipeline renders correctly at both widths; the live call
   at 44 columns took ~4.2 s, so the owner's "no ghost" was latency.
6. **404 flow change (DC-032)** — unrecognized command + AI enabled starts the
   turn directly (no `[y/N]`); the DC-019 filter drops the 127 line (no
   suspension). Unterminated quotes keep the choice (accept kill-lines bash's
   line; decline releases the Enter into PS2). AI off: plain shell errors.

Also: the quote choice prompt wraps so `[y/N]` is visible at 44 columns.

## Verification

- `cargo test`: 939 passing; `clippy --all-targets` and `fmt --check` clean
  (baseline warnings only in `sidecar`/`settings`).
- `scripts/smoke_mobile_ux.py`: 48 checks at 44×24 and 80×24, all PASS, with
  a stub LLM; one live ghost call at 44 columns (budget ≤3 real calls total).
  `SMOKE_NO_REAL=1` skips the live call for zero-cost repeat runs.

## Notes

- ADR: DC-032 (amends DC-020's 404 path; DC-019's filter suspension removed).
- Portability: no OS-specific code touched; the fixes use only existing
  width/grid seams.