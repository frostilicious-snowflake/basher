# 043 — AI output: a readable content width and true streaming scroll

- **Type**: bugfix + feature (owner-reported 2026-11-11: "Can we make the AI
  output a little bit prettier? Right now text is just flowing across the
  entire width of the terminal and quickly becomes hard to read. Let's set a
  reasonable width maybe? Additionally, when we've reached the bottom of the
  page and the AI is spitting out text everything is overwritten on the
  bottom-line until the stream is finished, at which point the display
  scrolls.")
- **Origin**: owner's real sessions on a wide terminal.

## Root causes (verified)

**No width cap exists anywhere.** The live overlay wraps at `term_area.width`
(`src/app.rs:5794`); the turn-end commit wraps at the raw tty width
(`src/app.rs:5140`). There is no margin, gutter, padding, or max-width concept
in the code or the config schema (`src/config/mod.rs` `UiConfig` has only
`theme` + `splash`). The only indent is the answer's
`ANSWER_INDENT = "  "` (`src/ai/markdown.rs:214`).

**Nothing scrolls during a stream.** `compose_overlay` (`src/app.rs:5703`)
anchors the transcript one row below the shell cursor
(`overlay_anchor_row`, `src/app.rs:1331`) and tail-trims it to the rows below
the cursor (`src/app.rs:5866-5871`), which `draw_overlay`/`overlay_area`
(`src/app.rs:1309-1325`) then paint as a plain `Paragraph`. The anchor is
pinned to a cursor that does not move during a turn, so once the content
exceeds the capacity the older lines fall off the top of the overlay and the
newest keeps landing on the last row. The emulator finally scrolls only at
turn end, when `commit_transcript` (`src/app.rs:5133`) erases from the cursor
down and feeds the whole body (`src/app.rs:5180-5192`) — the visible jump.
`Term::scroll_display` is wired only to the mouse wheel (`src/app.rs:2651`).

## Design (DC-038)

1. **`ui.text_width`** (default **100**; `0` = the terminal width). Applied to
   everything the AI writes, in both the live overlay and the commit:
   `wrap_ansi_line(…, width.min(max))`, the markdown renderer
   (`to_ratatui_lines`), the reasoning lines, and the tool-step lines. Shell
   output is untouched — it is a real terminal. Editable in the wizard's
   appearance step and `:settings`.
2. **Stream like real output.** Completed transcript lines are fed into the
   grid as they arrive, so the emulator scrolls naturally: the text grows
   downward, the page moves up, the shell prompt scrolls up with it, and the
   end-of-turn commit has nothing left to reflow (no jump). The overlay keeps
   only the in-progress tail line and the spans still being rewritten
   (reasoning + live tool steps).
3. Verified at 200×50 and 80×24 with a pyte E2E (the existing
   `scripts/smoke_*.py` harness). Fallback if the incremental grid feed proves
   unstable against the commit's cursor bookkeeping: a bottom-pinned tail
   window (no pileup; the end-of-turn scroll remains).

## Requirements

1. No AI text line exceeds `ui.text_width` visible columns.
2. Streaming output scrolls continuously; no line is overwritten in place; no
   jump or reflow at turn end.
3. Reasoning, tool steps and the answer all respect the cap; the 2-space answer
   indent is preserved.
4. `ui.text_width` round-trips through the config, the wizard, and `:settings`;
   `0` keeps today's full-width behaviour.

## Verification

- pyte E2E: a long answer at 200×50 and 80×24 — assert every rendered line is
  ≤ the cap, that the last line advances downward as the answer grows (no
  repeated identical bottom row), and that the screen does not jump at commit.
- Unit tests for `wrap_ansi_line` at capped widths and for the config default.

## Definition of done

- [x] Code implemented and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written: DC-038
- [x] Task card moved to `tasks/done/`

## References

- `src/app.rs` (overlay, commit, wrap), `src/ai/markdown.rs` (indent +
  renderers), `src/config/mod.rs` (`UiConfig`), DC-019 (inline transcript),
  DC-029 (compaction), task 033 (mobile UX wrapping).
