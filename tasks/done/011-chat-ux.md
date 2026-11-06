# 011 — Chat UX: wrap long input, indent AI output

- **Type**: feature (owner UX complaint)
- **Phase**: high priority (directly visible)
- **Reported**: 2026-11-06. (1) Long typed input is not visible — text disappears off
  the right edge (owner can't see the whole line they wrote). (2) AI output should be
  indented slightly so it is visually distinct from shell output.

## Requirements

1. **Find where long input is lost.** Candidates: the AI-mode line editor
   (`compose_ai_row` cursor windowing shows a window around the cursor — verify),
   and shell-mode typing (bash readline wraps natively, so shell mode should be
   fine — confirm). Fix the Basher-owned editor: long buffers must **word-wrap**
   across as many rows as needed (bounded by terminal bottom), with cursor row/col
   math that keeps the caret on the wrapped layout (home/end/arrows across wrap
   boundaries).
2. Keep the `(AI active)` prefix + shell prompt on the first row; wrapped
   continuation rows are aligned under the editor start column (not column 0).
3. **AI output indent**: overlay answer lines and the committed transcript answer
   lines get a uniform small indent (e.g. two spaces or a dim left-bar glyph `▎`)
   so AI text is distinct from shell output at a glance. Tool-step and reasoning
   lines keep their existing markers; the indent applies to markdown-rendered
   answer blocks.
4. Wrapped editor rows must not break the overlay anchor math or the commit
   transcript; test interaction with a running turn above the editor.
5. Unit tests: wrap points (exact width, CJK/wide chars), cursor movement across
   wraps, indent rendering, degradation when the terminal is too small.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none needed — indent
      style is a CHANGELOG note, not an architectural decision)
- [x] Task card moved to `tasks/done/`

## Files

`src/input/editor.rs` (wrap + cursor), `src/app.rs` (`compose_ai_row`, overlay,
commit), `src/ai/markdown.rs` (indent), E2E driver.
