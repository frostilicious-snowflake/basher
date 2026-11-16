# 101 — Animation: new output drops in line by line

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Done (0.12.0).** Registered under `ui.animation.output`; a
  burst of ≥ 3 newline-terminated lines in one drain is revealed
  top-to-bottom over 140 ms, and the prompt is never masked.
- **Origin**: owner request — *"How about ls -lh sort of drop each line down in
  the terminal?"*

## Description

Gives the "`ls -lh` drops each line down" feel **generically**, without matching
command names: when a burst of output arrives at the prompt, the newly-written
rows are revealed top-to-bottom (a short cascade, ~100–150 ms total, a few
lines per frame) instead of appearing all at once.

The risk is real: any effect that delays showing output can read as lag and can
fight interactive programs. So the gating is the feature.

## Requirements

1. **Only at the prompt, never over an app.** Skip entirely when
   `app_owns_screen` (DC-047/DC-072), when a turn's overlay owns the pane, and
   when the shell is mid-line (an interactive prompt waiting for input is never
   cascaded).
2. **Bounded and interruptible**: total ≤ ~150 ms; a keypress, a resize, or the
   next chunk reveals everything immediately. Never hold back more than one
   frame's worth at the end.
3. **Only genuine multi-line bursts** cascade (e.g. ≥ 3 new rows in one drain);
   a single line (an echo, a prompt) is instant, so typing never feels delayed.
4. Reduced motion / non-tty / `tmux` → instant. Registered under
   `ui.animation.output`.

## Implementation plan

1. In the feed tap, count newly-appended grid rows per drain; if the burst is
   large enough and the gates pass, snapshot the new rows and `start`.
2. `src/anim/output.rs`: `paint` reveals the snapshot rows into the real grid
   top-to-bottom with a one-cell downward offset that settles to zero.
3. Test: a pure test of the reveal schedule and the burst threshold; smoke checks
   that a 20-line command settles within the budget, that a typed character is
   never delayed, and that app-mode/`NO_ANIMATIONS` are instant.

## Open questions

- Threshold (rows per burst) and duration — tune with the owner on a real `ls`.
- Does the cascade apply to the *prompt* line too, or only the command's output?
  (Recommend: only output; the prompt appears instantly.)

## Landed

- `src/anim/output.rs`: `burst_lines` (pure: the drain's newline-terminated
  line count — a chunk with no trailing newline never qualifies), `hidden_rows`
  (the pure, monotone reveal schedule: all rows at 0, none at 1), `BURST = 3`,
  the mask-reveal paint (the bottom-most `hidden` rows of the recorded pane,
  never its bottom row — the prompt), and the settle-to-grid tick.
- `src/app.rs`: `App::feed_grid` samples the cascade's intent **before** the
  feed (the shell owns the screen, no turn owns the pane, the drain is a
  burst) and starts it **after** the feed with `Goal::Output { area:
  app_pane(), rows }`; a non-burst chunk never cancels it (the prompt chunk
  that follows every burst cannot kill the effect); a resize cancels it (its
  recorded pane would be stale) and a full-screen app cancels it (DC-072).
- `:settings` → Appearance → **Output** is the switch (shipped in 097).

Deviations from the plan, recorded for honesty: the card's optional "drop"
(a revealed row starts shifted one cell downward and settles) is not
implemented — the plain mask-reveal is strictly simpler, settles exactly, and
at 140 ms the shift reads as a trail (DC-088). The "turn's overlay owns the
pane" gate is `self.turn.is_none()` at the feed tap (the overlay is composed
per frame and has no field of its own). Both open questions are settled as
recommended: the threshold is 3 and the duration 140 ms (tune with the owner
on a real `ls` if it ever reads as lag), and the cascade applies to the
output only — the prompt appears instantly.

Verified: `cargo test` 1354 passed / 0 failed / 3 ignored (six new
`anim::output` tests: the burst count's hits and misses, the reveal
schedule's endpoints and monotonicity, the settle within the duration, a
mask that stays inside its recorded region and never touches the prompt row,
a pane reaching past the frame clipping harmlessly, a foreign goal starting
nothing); `cargo fmt --check` clean. `scripts/smoke_animation_settings.py`
**21/21 pass** — three new checks: a 20-line burst lands in full (its last
line `L20` and the prompt both appear within a generous 3 s budget) with
animations on, under `NO_ANIMATIONS=1`, and with `ui.animation.output: false`.

## Definition of done

- [x] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [x] Registered in `:settings` under `ui.animation.output` (DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## References

- 097 (framework), 100 (the same feed tap), `src/app.rs:2268`,
  `src/terminal/state.rs`, DC-047, DC-072.
