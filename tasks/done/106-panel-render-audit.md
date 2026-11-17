# 106 — The side panel's rendering needs an audit, not a patch

- **Type**: refactor + bugfix (audit)
- **Phase**: Phase 4 — presentation.
- **Status**: **Done (0.15.1).**
- **Origin**: owner, live — *"The panel (ctrl + alt b) has several UI hiccups.
  Long lines disappear, etc. We need an overview over how things are rendered in
  the panel, to find bugs and overall improvements. This needs its own card as
  well."*

## Description

The panel is the second surface for the same transcript the inline overlay
draws, but it is composed by a different code path with different rules, and
the differences produce visible defects. The reported one — *long lines
disappear* — is the first: only the answer body is width-aware. Every head line
(`> {prompt}`, `> ran: {command}`, `· {note}`) and the approval line are emitted
at natural width and then painted by a `Paragraph` **without `.wrap()`**, so
anything wider than the panel is silently clipped at the right edge. The worst
case is the approval prompt: the command you are being asked to approve loses
its tail.

This card is the audit the owner asked for: document the pipeline end to end,
fix the width class of bugs by construction rather than one call site at a time,
then the smaller defects the audit surfaces (compaction note placement, header
overflow, one-row prompt, silent truncation, scroll stickiness, degenerate
heights, selection columns, empty-state hints), with tests that lock the
invariant down at three panel widths.

## Architecture

The pipeline, in call order (all `src/app.rs` unless noted):

1. **Geometry** — `panel_width` (3344): 38 % of the terminal, clamped to
   `[32, 60]`, panel only when the terminal is ≥ 80 columns, `MAIN_MIN_COLS =
   40`, one gap column; `split_areas` (3368). At 80 columns the panel is 32 →
   `width = area.width - 2 = 30` → markdown renders at `30 - ANSWER_INDENT = 28`.
2. **Shell** — `compose_panel_view` (4616): builds the header (`AI · side panel`
   or `AI · app mode`, two spaces, `panel_context_label()` = `no screen` or
   `screen: N lines`), then `panel_body_lines(width)`, then
   `panel_body_window(height)` (6891; 0 = newest, offset by `panel_scroll`),
   then optional selection paint, then `panel_input_line(width)` (6955).
3. **Body** — `panel_body_lines` (4689): up to `PANEL_HISTORY_MAX = 6` past
   turns via `push_panel_turn` (6923; each answer keeps only its last
   `PANEL_TURN_MAX_CHARS = 4 000` chars), then the live turn: `head_lines` →
   reasoning expansion via `wrapped_reasoning_lines` → compaction note → answer
   via `push_panel_answer` on `overlay_tail(&turn.answer, 80)` → error or
   `> stopped` → approval line and describe rows → one trailing blank line.
   With no content it prints one sentence (`Ask about what is on screen. Esc
   returns to the app.`) — no key hints.
4. **Answer width** — `push_panel_answer` (6942) parses markdown at `width - 2`
   (`ANSWER_INDENT`), indents the result back, so answer lines are exactly
   `width` wide; `parse_with_width` shrinks tables to fit (task 052);
   `wrap_line` (`src/ai/markdown.rs` 315) word-wraps and hard-breaks overlong
   words.
5. **Paint** — `paint_panel` (7006): fills `theme::bar_bg()`, `inner` = area
   minus one column each side, header on row 1, body in `inner.height - 2`
   rows, prompt on the last row, each via `Paragraph::new(...)` **without
   `.wrap()`**. The inline overlay paints the same way (1549).
6. **Prompt** — `panel_input_line` calls `wrap_buffer(buffer, cursor,
   width - 2, width - 2, max_rows = 1)`: only the caret's wrapped row is
   visible, so a long prompt reads as truncated while typing.
7. **Scroll** — `panel_scroll` is reset on submit (4554) and the open/close
   paths (4238, 4285, 4351), but not when output arrives;
   `panel_scroll_by` (4562) clamps only at compose time;
   `PANEL_SCROLL_STEP = 5`.
8. **Selection** — `handle_panel_selection_mouse` (3996) maps rows through
   `panel_body_point` (6905) and columns through `line_char_count` — character
   count, not display cells.

The inline overlay and the commit path (`commit_transcript`, 8212) use the same
`head_lines`, so a head fix belongs in one shared width-aware composer
(DC-045: overlay, panel and commit must agree row for row).

## Requirements

1. **The overview exists in the tree**: a module-level comment above
   `compose_panel_view` walking the eight stages above, the one invariant
   ("every composed line fits `width`"), and where each stage's width comes
   from. The card's Architecture section is the seed, not the deliverable.
2. **Width invariant by construction**: one composer (e.g.
   `compose_turn_head(width, ...)`) produces head lines that never exceed
   `width`; a `debug_assert!` in the compose path checks display width
   (`unicode-width`, already a dependency) for *every* line in the body and
   the header. Clipping in `paint_panel` becomes impossible, not just unlikely.
3. **Head lines wrap** (owner decision, this session — "wrapping is fine"):
   `> {prompt}`, `> ran: {command}`, `· {note}` and the approval line wrap with
   a hanging indent under the marker (the answer's convention), so no head
   content is ever shortened. The approval command must be fully readable —
   that is the acceptance case: approve a 300-character `git commit -m` and see
   every character. A step that runs a *huge* command may take several rows;
   that is the accepted cost of never hiding what ran.
4. **Compaction note placement**: `panel_body_lines` must insert the note at
   the top of *the live turn's* body (as `commit_transcript` does with
   `body.insert(0, note.line())` at 8233), not `splice(0..0)` above all
   history. Keep the marker index arithmetic (`head_start + pos +
   note_count`) intact.
5. **Header**: truncate the context label before the title, so a 30-column
   header keeps `AI · side panel` and a shortened `screen: 1 234 lines`
   (`screen: 1.2k` or `screen: 12…`); never wrap the header row.
6. **Prompt box**: show up to N wrapped rows (3 is the recommendation) when the
   caret needs them, bottom-aligned, growing into the body; the body shrinks by
   exactly the rows used. Never paint over the header.
7. **Silent truncation is over**: history answers capped at 4 000 chars, the
   live answer tail (80 lines) and the step list (200) get an explicit marker
   line (`… (truncated)`) when clipped. If the tail is dropped, the user must
   see that it was.
8. **Sticky scroll**: while `panel_scroll == 0` new output keeps the newest row
   visible (already true); once the user scrolls back, the live turn must not
   drag the viewport — the offset counts from the bottom of a *stable*
   composed body, and a one-glyph affordance (e.g. `↓ new` in the header) says
   content arrived below. Scrolling to the bottom clears it. `panel_scroll`
   stays reset on submit (existing).
9. **Degenerate geometry never panics and never lies**: at any panel height
   (including 0-4 body rows) the compose and paint paths draw only rows that
   exist; when the prompt cannot be shown, a static hint replaces it (not a
   half-painted row). Add the smallest-size case to the tests.
10. **Selection uses display cells**: `line_char_count` → display width so a
    drag over CJK/emoji/tabs maps to the right characters; a round-trip test
    copies the selected text.
11. **Empty state earns its space**: show the two things that are not
    discoverable — `Esc` returns to the app, wheel/`PgUp` scrolls, `Shift+wheel`
    when an app tracks the mouse, `Ctrl+Alt+B` closes.
12. **Render cost is bounded**: compose once per (composed turn identity,
    width, theme) and reuse across frames that do not change the transcript;
    invalidate on a stream delta, a step change, a resize, or a theme change.
    A measurement in the smoke harness (or a `trace` line) records compose time
    for a 6-turn panel at 32 columns; no per-keystroke re-parse of 24 000
    characters.
13. No behaviour change outside the panel except where the shared head
    composer improves the overlay/commit path; any new configurable option
    lands in the settings panel (DC-050).

## Implementation plan

1. **Write the audit down**: add the pipeline comment above
   `compose_panel_view`, then a `docs/` free-standing section only if the
   comment outgrows readability. Enumerate the defects A-I below in the card's
   Landed section as they are fixed (this list is the working checklist):
   - A. head/approval lines unwrapped → clipped (the reported symptom);
   - B. compaction note at the top of the whole panel instead of the turn;
   - C. header overflow at 32-40 columns;
   - D. one-row prompt box;
   - E. no compose cache (6 turns × 4 000 chars re-parsed per draw);
   - F. silent truncation markers missing;
   - G. live-vs-history scroll jumps under a stale offset;
   - H. degenerate heights;
   - I. selection by char count; empty state without key hints.
2. **Golden harness first**: a test helper that builds a synthetic panel
   (long prompt, long `ran:` command, approval, note, one history turn, a table)
   and renders it at 32/45/60 columns, asserting (a) no line exceeds width,
   (b) a golden text snapshot per width. These tests fail on today's build at
   case A — that failing test is the bug report made executable.
3. **The composer**: extract `compose_panel_body(width, ...)` returning lines
   already fitted (wrap with hanging indent for head entries, ellipsis where
   declared), used by both the panel and the overlay; add the `debug_assert`.
   Fix B in the same pass (it is index arithmetic inside the composer).
4. **Header and prompt** (C, D): truncation helper for the label; prompt rows
   with bottom alignment and body shrink.
5. **Truncation markers** (F) and **sticky scroll** (G) with the `↓ new`
   affordance.
6. **Degenerate heights and selection** (H, I), including the empty-state
   hints.
7. **Cache** (E): key on the composed turn's length/hash plus width/theme;
   invalidate precisely; measure before/after with `BASHER_TRACE=1` (a trace
   line around compose) and keep the number in the Landed section.
8. Tests: the golden harness, a selection round-trip, a scroll-stability test
   (append while scrolled back), a tiny-height panic test, and a cache
   invalidation test.
9. PTY smoke: open the panel against a stub turn containing the 300-character
   `git commit -m`, scroll to the approval row, assert the command's last
   characters are on screen; resize to 80 columns and repeat.
10. Version `0.14.x` → `0.15.0` (new rendering capability); CHANGELOG under
    Fixed (A, B, C, D, F, G, H, I) and Changed (one composer, cache); a DC entry
    if the "every composed line fits by construction" invariant is adopted as
    binding (recommended: DC-091).

## Open questions

- ~~Head lines: wrap or truncate with `…`?~~ **Resolved by the owner: wrapping.**
  Every head line wraps with a hanging indent; nothing in the head is elided.
- Should the panel and the overlay share the *entire* composer, or only the
  head? Recommendation: start with the head; the answer renderer already
  agrees, and unifying further is a second refactor.
- Prompt box: 3 rows fixed, or grow up to a third of the body? Recommendation:
  grow up to 3, then scroll inside.
- Does "long lines disappear" also cover the *history* turns (4 000-char cap)
  or only the live head? The cap is intentional; the marker (F) makes it
  honest. Confirm with the owner after the head fix lands.

## Definition of done

- [x] Code written and run (PTY smoke: long approval command readable at 80
      and 120 columns; panel usable at 32 columns) — `scripts/smoke_split_panel.py`
      30/30; the head composer's golden tests pin 32/45/60 columns.
- [x] Golden tests at 32/45/60 columns, selection round-trip, scroll stability,
      tiny-height and cache-invalidation tests pass — **except** the
      cache-invalidation test (the cache is open work, below).
- [x] `cargo test` and `cargo fmt --check` clean; no `unwrap`
- [x] CONVENTIONS.md rules respected; configuration parity if an option is added
      (no option was added)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped `0.15.0` → `0.15.1` (the card's plan said `0.15.0`, which
      task 105 had already taken; a refactor + bugfix bumps `z`)
- [x] ADR written (the width invariant and the shared composer, DC-091)
- [x] Task card moved to `tasks/done/`

## Landed

**0.15.1 (task 106, DC-091).** The panel's rendering is an audit, not a patch:
the width invariant is now a property of construction, and the defects the
audit surfaced are fixed by rule.

- **A — the reported symptom (head lines clipped).** `compose_turn_head`
  (prompt, reasoning marker + stream, steps, notices) and
  `compose_gate_lines` (describe row, approval line) are the **one** composer
  the inline overlay, the side panel and `commit_transcript` share (DC-045).
  `wrap_head_line` fits each line to the target width with a hanging indent
  under its marker (2 cells for a head line, the 17-cell
  `allow? [y/N/d/a] ` prefix for the approval line). Nothing in the head is
  elided, so the card's acceptance case holds: a ~300-character
  `git commit -m` round-trips character for character (a test asserts it at
  32/45/60 columns). `debug_assert_fit` checks the display width of every
  composed line in the panel's body and header and in the overlay.
- **B — compaction placement.** The note is spliced at `head_start` (after the
  committed history, before the live head), matching `commit_transcript`'s
  `body.insert(0, …)`; the marker arithmetic (`head_start + pos + note_count`)
  is preserved and tested.
- **C — the header never clips.** `compose_panel_header` keeps the title
  (`AI · side panel` / `AI · app mode`) and shortens the context label:
  `screen: 1234 lines` → `screen: 1234` → `screen: 1.2k` → a `…`-marked form →
  dropped. A 1–60 column matrix test asserts the header never exceeds its
  width.
- **D — a three-row prompt box.** `panel_input_line` returns up to
  `PANEL_PROMPT_MAX_ROWS` (3) wrapped rows with a hanging indent and reports
  the caret's row; the body shrinks by exactly the rows used.
- **E — not landed (open work).** No compose cache: the body is still rebuilt
  per frame. Deliberately not half-done — it needs a precise invalidation key
  (turn identity, width, theme, stream deltas) and a wrong key would break the
  very invariant this card establishes. This is the card's requirement 12 and
  the remaining item.
- **F — truncation is never silent.** `… (truncated)` marks the 4 000-char
  history answer cap (`PanelTurn::truncated`), the 80-line live answer tail and
  the 200-step list (`head_lines`).
- **G — sticky scroll.** `panel_scroll_base` anchors the offset to the body as
  it was when the scroll began, so new output never drags a scrolled-back
  viewport (clamped at the top and on live→history); a `↓ new` affordance in
  the header says content arrived below and clears at the bottom.
- **H — degenerate heights.** `paint_panel` partitions the rows (header, body,
  prompt) explicitly, so at any height — one row included — it draws only rows
  that exist and never paints a body row over the prompt row. A `TestBackend`
  paint test covers heights 1–4.
- **I — selection by display cells + empty-state hints.** `cell_range_to_chars`
  maps cell ranges to characters, so a CJK/emoji drag selects the right
  characters; the empty state teaches `Esc` returns to the app, wheel/arrows
  scroll and the panel chord closes it (from `Chord::Panel`, DC-078).
- **The audit is in the tree:** an eight-stage pipeline comment above
  `compose_panel_view` (geometry → header → prompt → body → window → selection
  → paint → invariant) and a section comment above the composer.
- **Verification:** `cargo test` 1384 passed / 0 failed / 3 ignored (nine new
  tests), `cargo fmt --check` clean, `cargo build` and `cargo build --release`
  clean, `scripts/smoke_split_panel.py` 30/30, `scripts/smoke_ai_output.py`
  5/5, `scripts/smoke_selection.py` 10/10.
- **Deviation from the plan:** the plan's step 10 said `0.14.x` → `0.15.0`;
  task 105 had already taken `0.15.0`, so this landed as `0.15.1` (refactor +
  bugfix). The cache (step 7) is the one requirement not landed, reported
  rather than half-done.

## References

- DC-019 (inline transcript overlay), DC-045 (one renderer for overlay, panel
  and commit), DC-048 (panel width and geometry), DC-060 (reasoning marker),
  DC-072 (a full-screen app owns the screen), DC-073 (turn state/stop), DC-077
  (panel selection and copy), DC-084/DC-086 (animations, panel paint post-pass),
  DC-050 (settings parity).
- Tasks 058 (the panel), 090 (panel copy), 098/099 (panel effects), 103 (prompt
  accent), 105 (the running-step glyph — the head composer this card extracts
  feeds it).
- `src/app.rs`: `panel_width` 3344, `split_areas` 3368, `compose_panel_view`
  4616, `panel_body_lines` 4689, `panel_body_window` 6891, `push_panel_turn`
  6923, `push_panel_answer` 6942, `indent_ratatui_lines`, `panel_input_line`
  6955, `paint_panel` 7006, `head_lines` 1098, `commit_transcript` 8212,
  `handle_panel_selection_mouse` 3996.
- `src/ai/markdown.rs`: `parse_with_width` (task 052), `to_ratatui_lines`,
  `wrap_line` 315, `ANSWER_INDENT`.
- `src/hud/strip.rs`, `src/theme` (`bar_bg`), `scripts/smoke_*.py`.
