# 158 — The transcript's lane rail

- **Type**: feature
- **Phase**: Phase 3
- **Origin**: owner request, 2026-11-25 (screenshot `~/Downloads/skärmdump.png`):
  *"there is no formatting at all… difficult to get an overview… which output is
  showing commands, the AI output, the terminal output"*
- **Design**: `plans/transcript-lanes.md`; ADR DC-111.

## Description

A live turn is one flat column: the user's prompt, every tool step and every
notice share the `> ` marker and differ only in colour, and the most numerous
lane (the tool steps) is drawn in the dimmest colour on screen. The committed
scrollback is worse — `commit_transcript` flattens the head to plain text, so
the scrollback has no lanes at all.

Give the transcript a **lane rail**: every line carries the same two-cell
gutter, and the gutter is the lane — a glyph in the lane's colour on its first
row, the `▏` rail on its continuation rows. The user's own row becomes the
loudest thing on screen (a bold accent `▌`); the assistant's prose becomes a
thin dim `▏`; commands and results become glyphs (`▸`, `✓`, `✗`). Reading the
left edge tells you whose block you are in without reading a word.

Acceptance:

- Every transcript row (overlay, side panel and committed scrollback) starts
  with a lane gutter; a wrapped line's continuation rows carry the rail, never
  a bare space.
- The user's prompt and live lane line are the strongest row on screen (accent
  `▌`, bold); the assistant's answer is a dim `▏`.
- The overlay, the panel and the scrollback render the same lane for the same
  event (one `Lane` table; no per-call-site colours).
- The committed head is ANSI-styled, matching the live overlay.
- No row changes width: `HEAD_INDENT`/`ANSWER_INDENT` stay two cells, so every
  DC-045/DC-091 row-for-row agreement and width budget is unchanged.

## Architecture

- `src/app/turn_render.rs`
  - new `Lane` enum (the visual role) + `Lane::from_kind(TKind)` for the head,
    plus `Lane::glyph()`, `Lane::style()` (ratatui) and `Lane::sgr()` (ANSI) —
    one table, three consumers.
  - `compose_turn_head`: prepend the gutter (glyph on row 0, rail after) to each
    wrapped head line; `head_lines`/`head_line_to_line` stop authoring the `> `
    prefix.
  - `wrap_head_line(line, indent, width)` gains the continuation marker.
  - `compose_gate_lines`: the same gutter.
  - new `line_to_ansi(&Line) -> String` for the commit path.
- `src/app/panel.rs`: `panel_input_line`'s `> ` becomes the `▌` gutter;
  `push_panel_turn`/`push_live_panel_turn` gain the turn spacer.
- `src/app/draw.rs`: the overlay composes through the same path (no change to
  geometry — only `ANSWER_INDENT`).
- `src/ai/markdown.rs`: `ANSWER_INDENT` becomes `▏ ` (still two cells; the
  `render_width` arithmetic is untouched).
- `src/app.rs` (`commit_transcript`): render the head via `line_to_ansi`.
- `src/theme.rs`: `ansi(8)` dim and the accent/alert accessors already exist;
  add nothing unless the lane table needs a new semantic accessor.
- `locales/{en,sv}/app.ftl`: the strings lose the leading `> `
  (`app-reasoning`, `app-reasoning-2`, `app-error-err`, `app-stopped`,
  `app-stopped-2`, `app-stopped-3`) and the `$prefix` argument
  (`app-prefix-you-lane`, `app-prefix-queued-line`).

Amends DC-019 (the inline transcript) and DC-091 (the one width-aware
composer). Records DC-111.

## Requirements

1. One `Lane` table owns the glyph, the ratatui `Style` and the ANSI SGR of each
   lane; no render path invents its own colour or marker.
2. The gutter is two cells in every lane, so no wrap width changes.
3. A wrapped line's rows after the first carry the `▏` rail in the lane's
   colour.
4. The user's prompt and live lane line render in the accent/alert colour,
   bold; the answer body behind the rail.
5. The commit path emits the head's ANSI, so the scrollback keeps the lanes.
6. A blank (rail-only) row separates consecutive turns in the overlay, the
   panel and the commit.
7. The lane glyphs are language-neutral: no locale string carries a marker
   glyph; both `locales/en` and `locales/sv` lose the `> ` prefix.
8. `cargo test`, `cargo fmt --check` and `scripts/smoke_human_lane.py`,
   `smoke_panel.py`, `smoke_ai.py` (the transcript surfaces) stay green.

## Implementation plan

1. `Lane` table in `turn_render.rs` + `from_kind`; unit-test the glyph, style
   and SGR of every lane, and that the three agree on the colour.
2. `wrap_head_line` gains the continuation marker; update the two callers.
3. `compose_turn_head` applies the gutter; drop the `> ` from `head_lines`.
4. `ANSWER_INDENT` → `▏ `; check `render_width` arithmetic and the markdown
   tests.
5. `compose_gate_lines` gutter + `APPROVAL_INDENT` from the content column.
6. Panel prompt `> ` → `▌ `; the turn spacer.
7. `line_to_ansi` + `commit_transcript`.
8. Locale strings: drop `> ` / `$prefix` in `locales/{en,sv}/app.ftl`.
9. Update the tests that assert on a marker (`app.rs` `starts_with("┆ …")`,
   `starts_with("│> p")`, the i18n round-trips) and the smoke harnesses.
10. Bump to **0.27.0**; CHANGELOG `[Unreleased]` bullet; DC-111 in
    `DECISIONS.md`; move this card to `tasks/done/`.

## Open questions

- The Block-Elements glyphs are East-Asian-width ambiguous (`┆`/`▌` already
  ship); confirm on the owner's terminal and fall back to ASCII only if the
  gutter visibly misaligns.
- A one-line lane legend in the panel's empty state, or does the rail teach
  itself? (Deferred to the owner's read of the first build.)

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] New config options reachable from `:settings` (none added)
- [x] Crate version bumped (`0.26.0` → `0.27.0`)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-111)
- [x] Task card moved to `tasks/done/`
- [ ] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `plans/transcript-lanes.md` (the design), DC-019 (inline transcript), DC-045
  (markdown), DC-091 (the shared composer), DC-104 (overlay/picker geometry),
  task 110 (the human lane), task 106 (the panel render audit),
  `scripts/smoke_human_lane.py`.
