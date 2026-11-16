# 101 — Animation: new output drops in line by line

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Scoped — no implementation. Depends on 097.** The riskiest
  effect (it delays output), so its gating matters most.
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

## Definition of done

- [ ] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [ ] Registered in `:settings` under `ui.animation.output` (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Card moved to `tasks/done/`

## References

- 097 (framework), 100 (the same feed tap), `src/app.rs:2268`,
  `src/terminal/state.rs`, DC-047, DC-072.
