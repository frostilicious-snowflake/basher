# 090 — The panel's transcript is selectable and copyable

- **Type**: feature
- **Phase**: Phase 5 of `plans/086-ai-surfaces-and-terminal-control.md`
- **Origin**: owner request — "bara fortsätt med fas 2 och fas 5 också"
  (phase 5 of the plan: "selection inside the panel/overlay transcripts").

## Description

DC-075 made the *grid* selectable (alacritty's `Term::selection`), which covers
the shell's output, a full-screen app's screen and every transcript that commits
inline — but not the **panel's transcript**, which is Basher-composed `Line`s
rendered into the panel pane. With DC-076 the panel is the conversation's home
whenever it is open, so a panel turn's answer never reaches the grid: it had no
copy path at all, which is exactly the answer a user most often wants to paste
somewhere.

Acceptance: a drag over the panel's transcript selects and copies it, the same
keys re-copy it, and the selection survives scrolling and a live turn's stream.

## Architecture

- `src/app.rs` — `LineSelection` (body-line coordinates: anchor + moving head),
  `line_chars`/`line_char_count`, `line_selection_text` (the copied characters,
  trailing blanks trimmed), `selected_line` (the paint: spans split at the
  selection's character boundaries, `Modifier::REVERSED` on the selected part),
  `panel_body_window` (the window shared by the composer, the mouse and the
  copy), `panel_body_point` (the pointer→body mapping); `App::panel_selection`,
  `panel_body_width`, `panel_lines`, `panel_selection_text`,
  `handle_panel_selection_mouse`; `compose_panel_view` windows through the shared
  helper and paints the selection; `copy_selection` prefers the panel's text.
- Decisions: DC-077 (new), extending DC-075; DC-076 places the panel.

## Requirements

1. A drag in the panel selects; the cells invert exactly over the selection.
2. The release copies via OSC 52 (the existing path), with the usual notice.
3. `:copy` (from the panel's own prompt, or the shell's) and `Ctrl+Shift+C`
   re-copy it.
4. The selection is addressed in body lines, so the panel's scroll and a live
   turn's streaming window do not invalidate or shift it.
5. Starting a drag on either surface clears the other's selection (one
   selection at a time).

## Implementation plan

1. E2E first: four new checks in `scripts/smoke_split_panel.py` — 3 of the 4
   fail against the previous build.
2. The pure model + helpers, with unit tests.
3. The App wiring (the panel's mouse branch, the composer's paint, the copy
   preference).
4. ADR (DC-077), README, CHANGELOG, version bump `0.5.0` → `0.6.0`, smokes.

## Open questions

- The inline overlay's *live* text is not separately selectable: it is derived
  from the running turn, and `end_turn` commits it inline (or into the panel,
  where this model covers it), so the gap is the live pixels and it heals at the
  turn's end. Revisit only if that feels missing in use.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-077)
- [x] Task card moved to `tasks/done/`

## References

- DC-077 (this change), DC-075 (Basher owns selection), DC-076 (the panel is the
  assistant's surface everywhere), DC-048 (the original panel),
  `scripts/smoke_split_panel.py` (now 28 checks),
  `plans/086-ai-surfaces-and-terminal-control.md` (phases 1-5, all done).
