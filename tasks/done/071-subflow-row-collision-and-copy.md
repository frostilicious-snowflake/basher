# 071 — The settings sub-flow rows stop colliding and the copy de-jargons

- **Type**: bugfix
- **Phase**: Phase 4
- **Origin**: owner report (2026-11-13): "Settingen för page fetcher är
  garbled och svårt att navigera i FORTFARANDE (trots flera gånger som vi
  gått igenom UI)".

## Description

The web-search and page-fetching sub-flows (`src/settings/subflow.rs`)
garble the screen: `layout_subflow` gives every line exactly one row, but
`render_subflow` draws a mode option's note one row below its label. The
note therefore lands on the row that belongs to the next line, and the last
option's note lands on the `Skip` row. Hit-testing is row-exact on the
label row only, so the note rows are dead and navigation feels broken.

On top of the collision, the copy leaks internal detail: a `URL: …` meta
line in both connect phases, and jargon like `not tested yet (Ctrl+T tests
/md)` / `the JSON search API answered` (DC-054 forbids developer shorthand
in user-facing text).

Acceptance criteria:

- A mode option with a note consumes two rows in the layout; no line is
  drawn on a row belonging to another line; nothing is drawn outside the
  viewport (the note is clipped at the viewport bottom).
- Hit-testing maps both of an option's rows to the option; fields, skip,
  cancel, scrolling, and the `[Cancel]`/hint rows are unchanged.
- The `URL: …` meta lines are gone from both sub-flows; no internal
  endpoint (`/md`, `/search`) or "JSON API" jargon in the sub-flow copy.
  The user is told what to do next, not what the machine does.
- The panel rows (`Page fetching` + `Set up page fetching…`) stay — the
  parity suite and the settings smoke pin them — with clearer hints.

## Architecture

- `src/settings/subflow.rs` — `line_rows` (rows consumed per line),
  `layout_subflow` (cumulative consumed rows, `max_scroll` from total rows,
  viewport bounds on the layout), `hit_test` (row-span check),
  `render_subflow` (note clipped at the viewport bottom), connect-phase
  copy, tests.
- `src/settings/mod.rs` — setup-row hints only.
- DC-050 (one behaviour engine, many skins — the sub-flow skin is the
  panel's), DC-054 (copy rules). No state machine in `src/setup/` changes.

## Requirements

1. `SubflowLine::Option` with a non-empty note consumes 2 rows; every other
   line consumes 1.
2. `line_y`, `max_scroll`, and `subflow_scroll` stay correct for the new
   row accounting.
3. `hit_test` returns the option for both of its rows and keeps finding
   fields, skip, and cancel.
4. The renderer never draws a note past the viewport bottom.
5. Copy: no `URL: …` meta line, no `/md`/`/search`/`JSON API` in the
   sub-flow strings (the one connect-test success message owned by
   `src/setup/fetch.rs` is out of scope for this card).
6. Tests: note rows do not collide with the following line; hit-testing
   finds options (label and note row), fields, skip, cancel.

## Implementation plan

1. Add `line_rows`; recompute `layout_subflow` from consumed rows; store the
   viewport bottom on the layout.
2. Make `hit_test` span-aware; clip the note in `render_subflow`.
3. Drop the `URL:` meta lines and de-jargon the connect-phase strings.
4. Refresh the two setup-row hints in `mod.rs`; align the ux-overview
   mockup hints.
5. Extend the sub-flow tests; run the settings smoke.

## Open questions

- No new DC: this fixes a rendering-contract bug inside an existing skin;
  the documented contracts (DC-050/DC-054) are unchanged.

## Definition of done

- [x] Code written and run (sub-flow renders without collisions; smoke
      settings parity green)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (n/a — rendering-contract fix, no new DC)
- [x] Task card moved to `tasks/done/`

## Verification

- `cargo test`: 1193 passed, 0 failed, 2 ignored (3 new sub-flow tests:
  note rows do not collide with the following line, hit-testing covers the
  option's note row plus skip/cancel, and the row-clamped layout keeps every
  visible line inside the viewport with the note clipped at the bottom).
- `scripts/probe_subflow_layout.py` (new): the sub-flow opens from the
  panel; every option's note owns the row below its label with the next
  option exactly two rows down; no `URL:` line and no `/md` jargon; the
  connect screen keeps its three fields and the plain "not tested yet
  (Ctrl+T)" status. 4/4 checks.
- `scripts/smoke_settings_parity.py`: 13/13 (the sub-flow, the connect
  test, and the saved config all still work).

**Completed 2026-11-13.**
