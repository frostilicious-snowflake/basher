# 099 — Animation: the transcript flows between the terminal and the panel

- **Type**: feature
- **Phase**: Phase 4 — UI polish.
- **Status**: **Done — 0.11.0 (2026-11-16, DC-087).** A ~150 ms cross-fade of
  the overlay's own lines (not a per-cell tween): the surface captures the
  transcript's lines at the moment of the switch and the effect blends them
  toward the frame's background.
- **Origin**: owner request — *"Is there anyway to have the output in the
  terminal, if it's a conversation, smoothly flow over to the panel if it's
  opened? And smoothly flow back to the terminal when it's closed?"*

## Description

Make the conversation *move* between its two homes instead of teleporting: when
the panel opens, the inline transcript that was on the grid visually hands off to
the panel's column; when it closes, the reverse. Today the surface switch is
instant (DC-076: the panel is the conversation's surface while open, and closing
pops it back inline).

**Honest feasibility.** A true per-cell tween of text from inline rows into the
panel column is a lot of machinery (two coordinate systems, reflow, live
streaming). The tractable, still-tasteful version: a short **cross-fade / wipe**
— the inline overlay fades or wipes out while the panel's transcript wipes in
(left-to-right, the 098 idiom), ~150 ms. That reads as "flowing" without owning
a tween engine. If the owner wants the full tween, that is a separate, larger
card.

## Requirements

1. On open, the inline transcript (if any) fades/wipes out as the panel's
   transcript wipes in; on close, the reverse. Settle ≤ ~200 ms.
2. The text itself is never lost or re-ordered — this is paint-only; the
   transcript model and the session store are untouched.
3. Reduced motion / non-tty / `tmux` → instant. Full-screen-app mode → the panel
   split animation (098) runs; the transcript effect is skipped (there is no
   inline transcript over an app, DC-072).
4. Registered under `ui.animation.transcript`; a keypress or a new streaming
   chunk mid-animation snaps to the settled frame (never a half-painted answer).

## Implementation plan

1. Add `src/anim/transcript.rs`; `start` on panel open/close when a transcript
   exists on the outgoing surface.
2. Paint: mask the outgoing overlay's fade against the incoming panel's wipe.
3. Test: pure progress tests; a smoke check that a turn's answer is present in
   the panel before the animation ends (snap-on-input).

## Open questions

- Cross-fade, wipe, or both? (Recommend: a wipe in the direction of travel —
  inline → right into the panel, right → left back inline.)
- Is the full per-cell tween worth a follow-up card? (Owner to decide.)

## Definition of done

- [x] Code written and run (smoke-verified) · tests + `cargo fmt --check`
- [x] Registered in `:settings` under `ui.animation.transcript` (DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## Landed

- **The frame is not the source — the lines are.** The inline transcript is a
  composed overlay, and the instant the panel opens it is no longer composed at
  all, so the effect cannot read the frame. `App::capture_overlay` composes the
  overlay for the current layout at the moment of the switch and hands its
  `lines` (plus the screen rect) to the effect; `open_panel` captures *before*
  `panel_open` flips, `collapse_panel` captures *after* `apply_layout` (the
  overlay is composed again then). Painting the captured lines — not blending
  the frame's cells — is also what keeps this paint-only: the grid beneath is
  never damaged, and the settled frame is the composed frame in both
  directions (DC-087).
- **The panel's wipe-in is 098's job** (DC-086): this effect only cross-fades
  the outgoing/incoming inline overlay; the panel's own surface is masked by
  the panel wipe it composes with.

## References

- 097 (framework), 098 (the panel wipe it composes with), DC-076 (one surface at
  a time), DC-072 (no paint over an app), `src/app.rs`
  (`compose_overlay`, `compose_panel_view`).
