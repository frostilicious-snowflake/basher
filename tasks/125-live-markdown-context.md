# 125 — The live overlay keeps its Markdown block context across the tail cut

- **Type**: bugfix
- **Phase**: Phase 1 — the transcript (DC-019, DC-045, DC-069)
- **Origin**: owner report — *"basher's AI renders colors, and bold, italics etc,
  but only once it's finished. Anyway to have everything rendered beautifully
  while it's going?"* Reproduced in a PTY probe (below); the streaming renderer
  itself is fine — the cut is what loses the styling. Amends DC-069, which
  accepted this residual explicitly.

## Description

While a turn streams, the live overlay (and the side panel) render the answer
from a **bounded window of its last raw lines** (`ai::markdown::overlay_tail`,
DC-069: the cut is what keeps frame time flat instead of O(answer)). That window
is parsed **standalone**, so any construct that *opened above the cut* loses its
context and the visible tail renders as reflowed plain text — until the turn
commits, when the full answer is parsed and everything is styled. That is
exactly the "beautiful only once it's finished" the owner sees.

Three reproductions (stub LLM, pyte, sampled *mid-stream* while the stub is
parked; 100×24 terminal, release binary):

| Answer | Live (mid-stream) | Committed |
|---|---|---|
| a 60-line ```` ```rust ```` fence | the code lines **joined into one paragraph** (`let x39 = 39; let x40 = 40; …`), no bar, no code styling | the code block, styled |
| a 40-row GFM table | the rows as **literal pipes** joined into prose (`\| row18 \| 126 \| \| row19 \| 133 \| …`) | the aligned table |
| one dense paragraph with `**bold …**` spanning the cut | the trailing `**` printed literally, the text **not bold** | bold |

The same window feeds the side panel (`push_panel_answer` →
`overlay_tail(&turn.answer, 80)`), so a long code answer reads as prose there
too. Nothing is *wrong* in the committed transcript (the full parse is
correct), which is why this is invisible in scrollback and in every existing
test.

**What to fix**: make the live parse see the block/inline context that the cut
removed, without giving up DC-069's bounded per-frame cost.

## Architecture

- `src/ai/markdown.rs` — `overlay_tail(text, min_lines)` (the cut),
  `parse_with_width`, `to_ratatui_lines` / `to_ansi_lines_wrapped` (the two
  targets, DC-045's agreement rule), and the walker's `Builder`.
- `src/app.rs` — `compose_overlay` (the inline path: `overlay_tail` with
  `horizon = height - 1 max capacity + 4`) and `LivePanelTurn::from_active`
  (`overlay_tail(…, 80)`); both then `parse_with_width` + `indent_*_lines`.
  `commit_transcript` parses the **full** answer — the reference the live view
  must agree with (DC-045: "the answer never morphs when the turn commits").
- The per-frame budget is a hard constraint: DC-069 exists because a full
  re-parse per frame measured **40–54 ms at ~24k chars**. The fix must stay
  O(window), not O(answer), and must not re-scan the answer on every frame.
- The answer only ever **grows** (`AgentEvent::ContentDelta` appends), which is
  what makes an incremental context scan possible: state can be carried forward
  as deltas arrive instead of recomputed.

## Performance budget — the hard constraint

**Zero added latency, no matter what.** The terminal is smooth today and must
stay smooth; a prettier overlay that costs a frame is a failed change. This is
the owner's requirement and it outranks every other item here — including
requirement 1: if correctness and the budget ever collide, the budget wins and
the overlay falls back to today's behaviour (see "Degradation" below).

The work is affordable because it moves *off* the frame path:

- **The context is fed by deltas, not by the frame.** `BlockContext::feed` runs
  when `ContentDelta` arrives (O(delta), on the same place the answer already
  accumulates) — never inside `draw()`. By the time a frame is composed, the
  context is one O(1) lookup. This is the whole trick: the frame does no new
  scanning at all.
- **No O(answer) work anywhere in the draw path.** No per-frame full scan, no
  per-frame allocation proportional to the answer, no re-wrapping of the whole
  answer. The window, the preamble (≤ a handful of lines) and the column-width
  table (O(columns)) are the only new per-frame costs, all bounded by the
  window, not the answer.
- **Measured gate.** The DC-069 measurement is the acceptance test: at
  ~150k characters the overlay must stay flat. Concretely — with the trace
  harness, mid-stream — **no frame's render work may exceed 5 ms, and the p99
  must not exceed the pre-change p99 by more than 10%.** The DC-069 numbers
  (40–54 ms at 24k) are the "before" this must not return to. Add the timing
  assertion to the unit tests (`overlay_context` at 150k chars) *and* keep a
  frame-time trace in the PTY smoke so a regression is visible, not inferred.
- **Degradation, not a stall.** If the context is ever unavailable, or a future
  construct makes the preamble expensive, the code falls back to the bare
  `overlay_tail` window of today. The overlay is cosmetic; the committed
  transcript is authoritative (DC-069's own reasoning). Never trade a frame for
  a styling nicety.

## Requirements

1. **The live tail parses as the full answer does.** For a window cut inside
   any block, the rendered tail must be row-for-row what the full parse
   produces for those same rows: fenced code (with its `· lang` label and `| `
   bar), GFM tables (aligned columns, dashed rule), indented code, blockquotes,
   nested lists, and inline emphasis/links that opened above the cut.
2. **The performance budget holds** (section above): O(window) per frame, no
   O(answer) scan, no frame over 5 ms, p99 within 10% of today's.
3. **No new "morph" at commit.** The committed transcript is unchanged
   (byte-identical), and the live tail still ends exactly at the answer's end
   (the DC-045 agreement property the existing `overlay_tail_suffix_parse_
   matches_full_parse_tail` test protects for the blank-line case). The one
   deliberate exception is the trailing-delimiter polish below, which by
   construction only removes an *incomplete* marker.
4. **Both surfaces.** The inline overlay and the side panel go through the same
   function, so the panel cannot keep the defect.
5. **No regression in the DC-069 cases**: a single giant block (no blank lines)
   must still bound its window; a wrapped-source-line paragraph must still
   reflow with spaces (soft breaks), not join code.

## Implementation plan

The shape that fits the codebase: a **pure context function**, not a parser
rewrite.

1. **`markdown::BlockContext`** — a small incremental scanner over the answer
   that tracks, at a byte offset: open fence (or none) + its info string, open
   table (header row + delimiter row), open blockquote depth, the current list
   marker/nesting, and open indented code. `feed(delta)` is O(delta);
   `at(offset)` is O(1) (or `Option`), and `overlay_context(text, cut)` returns
   the state at the cut. Unit-test it directly (pure, no terminal).
2. **A context preamble instead of a bare window.** `overlay_tail` (or a new
   `overlay_window`) returns the window **plus the openers it lost** — the
   synthetic ```` ```lang ```` line, the table header + delimiter rows, `> `,
   the list marker, four spaces for indented code, and the unmatched `**`/`*`/
   `` ` ``/`[` prefix for an inline construct that opened above the cut. Parse
   `preamble + window`, then **drop the lines the preamble produced** (the
   preamble contributes exactly `n` leading lines; a debug assertion checks it).
   Cost stays O(window); the property to test is that the result equals the
   full parse's tail for the same rows.
3. **Wire it in**: `compose_overlay` and `LivePanelTurn::from_active` call the
   new function; the context object lives on `ActiveTurn` (reset per turn,
   advanced in `apply_event_to_turn`'s `ContentDelta` arm — one place, so the
   overlay and the panel cannot drift, and so the feed happens on the delta,
   not on the frame — the budget depends on this).
4. **Hide the incomplete trailing delimiter** (required, not optional): the
   streamed head flashes `**bold`, `*italic` or `` `code `` until the closer
   arrives. Drop a *trailing* run of `*`, `_` or `` ` `` at the very end of the
   live text — a pure function over the last visible line only, applied in the
   live path and never in the committed path and never to a preamble line. It
   is safe precisely because it only ever removes an *incomplete* marker: the
   committed parse still sees the real bytes, and the moment the closer arrives
   the styled text takes over. Bounded and O(last line).
5. **Column widths only grow.** A table's columns are as wide as its widest
   *seen* cell; keep the per-column maxima on the turn so a cell that scrolls
   off the top of the window can never narrow the table (which would re-flow
   every row and look like a flicker). Because the committed parse computes the
   same maxima over the whole table, the live widths converge *to* the committed
   widths and never overshoot — DC-045 stays intact. O(columns) per frame.
6. **Do not touch** `commit_transcript`, the walker's output, `ANSWER_INDENT`,
   or the wrapper — the committed bytes are the reference and must stay
   byte-identical (compare before/after in a test).

## Decisions (the open questions, closed)

- **Table column jitter**: *not accepted*. Widths grow monotonically (step 5);
  an intact table never re-flows. The per-column maxima live on the turn.
- **Where the context lives**: on `ActiveTurn`, advanced in
  `apply_event_to_turn`'s `ContentDelta` arm. It is already the one place the
  answer accumulates, and feeding there keeps the work off the frame path.
- **The side panel's window** stays at 80 raw lines. Now that the context is
  carried, a larger window buys little and costs the budget; changing it is a
  separate, measurable change. Out of scope, deliberately.
- **The cosmetic fix** is in scope (step 4).

## Definition of done

- [ ] Unit tests: `BlockContext` (fence open/closed, fence with info string,
      table open, indented code, blockquote, nested list) and the
      tail-with-preamble equals the full parse's tail for the same rows — a
      fence, a table, an indented block, a blockquote, a spanning `**`.
- [ ] Unit tests for the polish and the widths: a trailing `**`/`` ` `` at the
      end of the live text is dropped and the committed bytes are unchanged;
      a table whose wide cell scrolls off the top keeps its column width.
- [ ] `cargo test` all green; the existing `overlay_tail_*` tests still pass
      (including `overlay_tail_without_boundaries_still_bounds_the_window`).
- [ ] A PTY smoke (extend `scripts/smoke_ai_output.py`, or add
      `scripts/smoke_stream_markdown.py` with the same stub/pyte harness) that
      streams, **while parked mid-stream**: (a) a 60-line code fence on a
      24-row screen and asserts the visible tail has the code bar/label and no
      joined lines; (b) a 40-row table and asserts aligned columns; (c) the
      same two with the side panel open (`Ctrl+Alt+B`).
- [ ] The lag gate, measured, not argued: mid-stream frame-time trace shows
      **no frame over 5 ms** and a p99 within 10% of the pre-change binary on
      the same answer; the DC-069 ~150k-char timing stays flat. Record the
      before/after numbers in the card when done.
- [ ] `cargo fmt --check` clean; `cargo build --release` clean.
- [ ] DC-069 amended (the "may render as plain text for a moment" residual is
      closed) and the new decision recorded as a DC-xxx entry.
- [ ] CHANGELOG `[Unreleased]` session summary; version bump per AGENTS.md
      (bugfix → `z`).
- [ ] Task card moved to `tasks/done/`.

## References

- `src/ai/markdown.rs` — `overlay_tail`, `parse_with_width`, `MdLine`, the
  `Builder`, `ANSWER_INDENT`; the module header explains the two-target rule.
- `src/app.rs` — `compose_overlay` (the `horizon` calculation),
  `push_live_panel_turn` / `push_panel_answer`, `commit_transcript`,
  `apply_event_to_turn`.
- `DECISIONS.md` — DC-019 (inline transcript), DC-045 (the answer is a
  document), DC-069 (the bounded tail; the residual this card closes),
  DC-048/DC-058 (the side panel), DC-091 (one composer, width agreement).
- `scripts/smoke_ai_output.py` (task 043: the stub LLM + pyte harness),
  `scripts/smoke_markdown.py` (the renderer's own checks).
