# 156 — A table uses the whole width and never truncates a cell

- **Type**: feature
- **Phase**: Phase 2
- **Origin**: BR-022 (owner screenshot, 2026-11-24: a table's `Vad` column
  ended in `…` on a 198-column terminal while half the row sat empty)

## Description

The owner's screenshot showed a three-column table on a 198×61 terminal whose
last column stopped around column 80 and every cell longer than 40 characters
ended in `…`. Two caps caused it, and neither was about lack of room:

1. **`CELL_CAP = 40`** (`src/ai/markdown.rs`) capped every table column at 40
   screen columns, so a long cell was cut with an ellipsis *even when the row
   had 100 columns to spare*. The exact symptom: `coreaudiod … Ljudservern –
   spelar upp något just nu.` (39 chars) rendered whole, everything longer was
   cut at 39 + `…`.
2. **`ui.text_width`** (default 100, `src/config/mod.rs`) capped the whole
   answer block, so on a 198-column terminal the table was laid out to ~98
   columns and the rest was wasted.

The fix is three layers, each doing one job:

- **A — no per-cell cap.** A column is as wide as its widest cell needs. The
  existing "shrink the widest column" fit is what keeps a long cell from
  pushing the others off the row; the fixed cap was redundant *and* harmful.
- **B — measure against the terminal.** A table is structured data, not prose:
  it is laid out to the terminal width (minus the answer indent), independent
  of the `ui.text_width` prose cap.
- **C — wrap, never truncate.** When the columns still do not fit, the widest
  are shrunk (fair, floor `MIN_COLUMN`) and their cells **wrap** onto
  continuation rows with the other columns aligned beside them. Every cell is
  shown in full; a table is never cut.

Acceptance: a long cell is always shown in full (wrapped when needed), never
with `…`; a table wider than the prose block beside it is emitted verbatim by
the renderer (never re-wrapped, which would shatter the columns).

## Architecture

- `src/ai/markdown.rs`
  - `MdLine` gains a `fixed` flag and a `preformatted` constructor: a line
    already laid out to its final columns (a table row or its rule).
  - `emit_table` rewritten: **A** natural widths (no cap), **B** fit to
    `self.width`, **C** wrap each cell via the new `wrap_cell` (word-aware,
    hard-breaking a long word), emitting as many physical rows as the tallest
    cell needs.
  - `cell_width` drops its `.min(CELL_CAP)` (the live-overlay maxima are now
    the true cell widths); `CELL_CAP` and `truncate_display` are removed.
  - `to_ratatui_lines` / `to_ansi_lines_wrapped` emit a `fixed` line verbatim,
    bypassing `wrap_line`.
- `src/app.rs` (`commit_transcript`): the parse is given `term_width - indent`
  as the table width (B) while prose still wraps at `ui.text_width - indent`;
  the final safety wrap runs at the terminal width, so a table row is a no-op
  there.
- `src/app/draw.rs` (inline overlay): same split — `term_area.width - indent`
  for the table, `content_width - indent` for prose — and the fit assertion is
  bounded by the terminal width (a table row may be that wide).
- `src/app/panel.rs`: unchanged — the panel already lays tables out to its pane
  width (it never applied `ui.text_width`).
- `src/ai/markdown.rs` `parse_with_width`: its `width` is documented as the
  **table** width, which is independent of the later wrap width.

Amends DC-045 (the markdown intermediate form). The live-overlay context of
task 125 is unchanged: `cell_width` and the maxima are simply no longer capped.

## Requirements

1. A column is as wide as its widest cell needs, up to the available width —
   no fixed per-cell cap.
2. A table is measured against the terminal width, not `ui.text_width`.
3. A cell that does not fit its column wraps onto continuation rows (the other
   columns padded blank beside it), never truncated with `…`.
4. The renderer never re-wraps a table row, even when it is wider than the wrap
   width it is given.
5. The live overlay's windowed parse and per-column maxima still produce the
   committed layout (DC-045's row-for-row agreement).

## Implementation plan

1. `MdLine.fixed` + `MdLine::preformatted`.
2. `cell_width`: drop the cap; remove `CELL_CAP`.
3. `emit_table`: A (natural widths), B (fit), C (`wrap_cell`); remove
   `truncate_display`.
4. `to_ratatui_lines` / `to_ansi_lines_wrapped`: emit fixed lines verbatim.
5. `app.rs` / `draw.rs`: pass the table width; wrap/assert at the terminal
   width.
6. Tests: a wrapped over-long cell, an uncut long cell with room, a table row
   not re-wrapped; update `smoke_markdown.py`'s over-long-cell check.

## Open questions

None.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-045 amendment)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- BR-022, DC-045 (markdown rendering), task 052 (tables), task 125 (the live
  window's block context and per-column maxima), `scripts/smoke_markdown.py`.
