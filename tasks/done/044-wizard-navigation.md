# 044 — The wizard navigates like a form: `Enter` always continues

- **Type**: bugfix (owner-reported 2026-11-11: "the wizard is still pretty
  fucking annoying when it comes to finishing a step AND MOVING TO THE NEXT.
  I was stuck for several minutes on the searxng step after it was configured,
  simply because every time I pressed enter I was entering a specific field.
  …there's no clear indication at all in the first windows (the AI wiring) that
  one is simply supposed to type away to change the placeholder open-ai-link.
  The entire wizard TUI UX/UI is unnecessarily difficult to navigate.")
- **Origin**: the owner's first launch on a new machine. Mockups were reviewed
  and approved before implementation.

## Root cause (verified)

`src/wizard/tools.rs` overloaded `Enter`: on the web-search row it **toggled**
the tool, on the setup row it opened the sub-flow, and only on the Open
Terminal row did it advance. Focus started on the web-search row, so pressing
Enter repeatedly flipped web search on and off forever — the one way forward
(land on the "Open Terminal" row, then Enter) was invisible. The AI screen had
the matching defect: `field_row` drew values as plain text (`> Base URL:
http://…`) with no brackets, caret, or hint, so nothing said the field was
editable.

## Design (DC-039)

1. **`Enter` = continue.** Everywhere, on every screen: it commits the focused
   text field and advances the step. Nothing else. Values are changed with
   `←`/`→` (drawn as `‹ value ›`), rows are walked with `↑`/`↓`, and every
   screen ends with an explicit `▸ Continue` action row (focus starts there on
   summary screens, so hammering Enter walks the whole wizard).
2. **Fields look editable.** Text fields render as `[ value▊ ]` with a
   "type to edit" hint on the focused row; the Model field hints `d pick`.
3. **A step bar.** The header shows `1 Welcome · 2 AI · 3 Tools · 4 Look ·
   5 Review` with the current step bright, so the position in the flow and the
   way forward are both visible.
4. **No row is a hidden toggle.** The Tools screen's web-search row is
   informational; the mode is set only in the guided sub-flow, which has its
   own explicit ways out (`s` to skip, `Esc` back).
5. The Model picker no longer opens just because the field gained focus
   (`d` opens it), so `Enter` can never land inside a dropdown by surprise.

## Verification

- `cargo test` (982 pass) with the navigation tests rewritten for the new
  model: Enter never toggles the web-search row, arrows never change it, the
  continue row advances from every screen, focus clamping includes it.
- `scripts/smoke_wizard_searxng.py`: the full first-run walk (Welcome → AI →
  Tools → web search → Appearance → Review → the shell) driven with nothing
  but Enter, arrows and `s` — 14/14.
- Screen dump at 80×24 confirms the step bar, the bracketed fields and the
  Continue rows.

## Definition of done

- [x] Code implemented and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written: DC-039
- [x] Task card moved to `tasks/done/`

## Follow-up (not in this card)

The web-search sub-flow's own phases still use the older hint-line style
(`Enter` = activate the focused option, with `s`/`Esc` as the exits) rather
than explicit action rows; the owner's trap was the Tools screen, which this
card fixes. Tracked for the next wizard pass.
