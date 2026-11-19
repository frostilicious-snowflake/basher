# 141 — A picker anchors at the top of the grid

- **Type**: bugfix
- **Phase**: Phase 3
- **Origin**: BR-018 (owner: "if there are few lines left in the terminal and I run `:help`, only the bottom line is visible; the terminal should make room")

## Description

The palette and the other in-grid pickers (`:undo`, `Ctrl+R`, `:resume`, and the
new reply overlay) were anchored one row below the shell cursor and clamped to
the grid's bottom (`compose_overlay` / `overlay_area`). When the prompt sits near
the last row, the picker has ~one row of capacity, so `:help` showed only its
last line.

**Fix**: a picker is a modal that owns the keyboard, so it is anchored at the
**top of the grid** and may use its full height. `capacity` is the whole grid
height, so the largest amount of the list that fits is always shown.

## Requirements

1. An open picker (palette, undo, history, resume, info) anchors at grid row 0.
2. Its capacity is the full grid height.
3. The modal animation (`picker_rect`) follows the same geometry.
4. The transcript overlay, the choices and the lane are unchanged (still below
   the cursor).

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## References

- BR-018, DC-089 (modal animation), DC-024 (`:undo` picker)
