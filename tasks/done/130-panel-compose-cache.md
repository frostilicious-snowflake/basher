# 130 — The panel must compose its body once per change, not once per frame

- **Type**: perf / refactor (the panel render path)
- **Phase**: Phase 4 — presentation.
- **Severity**: S3 — a rough edge: correct output, but every keystroke, hover and
  animation tick re-parses the whole panel transcript; it costs CPU and, on a
  long conversation, latency the user can feel.
- **Origin**: `BR-005` (2026-11-17, card 106 — "requirement 12 left unlanded") —
  "there is no compose cache. Every draw re-parses up to six history turns
  (4 000 characters each) plus the live answer — on every keystroke, hover and
  animation tick."

## Description

`App::draw` calls `compose_panel_view` every frame (src/app.rs:12176), which
calls `panel_body_lines` (src/app.rs:6643). `panel_body_lines` rebuilds the whole
transcript from scratch on each call: it runs `push_panel_turn` over up to
`PANEL_HISTORY_MAX = 6` history turns (src/app.rs:153), each already bounded to
`PANEL_TURN_MAX_CHARS = 4_000` (src/app.rs:157), and then pushes the live turn.
The markdown renderer (`src/ai/markdown.rs`) runs inside that push. Nothing is
cached, so a redraw that changes one input cell still re-parses up to ~24 000
characters of history.

This is card 106's requirement 12, deliberately deferred and recorded open in
DC-091 ("Caching the composed body now (the card's requirement 12) — deferred,
not rejected: it needs a precise invalidation key … and shipping it half-correct
would risk the very invariant this ADR establishes").

Acceptance criteria:

1. The body is composed once per `(composed turn identity, width, theme)` and
   reused across frames that do not change the transcript.
2. The cache invalidates on: a stream delta to the live turn, a step change or
   turn transition (live → history), a resize (width), and a theme change.
3. Output is byte-identical to the uncached path — the DC-091 width invariant
   (`debug_assert_fit`) still holds for every composed line.
4. The improvement is **measured before it is optimised**: a `BASHER_TRACE=1`
   timing line (or a smoke assertion) records the compose time for a 6-turn
   panel at 32 columns, before and after.

## Architecture

> **Post-split note (2026-11-28):** `src/app.rs` was split into `src/app/`
> (cards 143–152). Locate symbols by name — the module paths below are current.

- `src/app.rs` — `compose_panel_view` (`:3739`) → `panel_body_lines` (`:3853`);
  the draw call site (`App::draw`); `PANEL_HISTORY_MAX` (`:176`),
  `PANEL_TURN_MAX_CHARS` (`:180`); `PanelTurn` (truncation state), `self.turn`
  (the live turn), `self.panel_history`.
- `src/app/panel.rs` — `push_panel_turn` (`:545`) / `push_live_panel_turn`.
- `src/ai/markdown.rs` — the renderer invoked per line (`push_panel_answer`).
- `app.panel_scroll` / `panel_scroll_base` / `panel_body_len` (`src/app.rs:771`+)
  — the windowing state; a cache must not break the sticky-scroll arithmetic.
- DC-091 (the render invariant and the shared composer), card 106 (the audit;
  requirement 12), DC-045 (one renderer for overlay/panel/commit).

## Requirements

1. A compose cache on `App`: `Option<PanelBodyCache>` keyed on a cheap identity
   of the inputs — e.g. `(panel_history.len(), a hash of each history turn's
   text+truncated flag, the live turn's text length + a streaming revision
   counter, width, theme name)`. The exact key is the design work; it must not
   be a full re-hash of the very text it is trying to avoid walking (a
   length + revision counter is enough).
2. Invalidation is precise: a wrong key breaks a render invariant, which is worse
   than a slow frame (DC-091's reasoning) — so bias toward invalidating.
3. Selection painting and windowing stay outside the cache (they depend on the
   scroll offset and the transient selection, not on the composed body).
4. No new configurable option, so DC-050 is untouched.

## Implementation plan

1. Add a `BASHER_TRACE=1` timing sample around `panel_body_lines` (the
   measurement first, per the card's own instruction).
2. Introduce a revision counter bumped on every stream delta and every turn
   transition, and a `PanelBodyCache` holding the composed `Vec<Line<'static>>`
   plus the `marker_index` and the key it was built for.
3. On a cache hit, clone (or share by `Arc`) the composed lines; on a miss,
   rebuild and store.
4. Tests: a cache-hit test (two composes, one rebuild), an invalidation test per
   input dimension (stream delta, resize, theme, live→history), and a
   byte-identical assertion against the uncached composer.
5. Record the before/after compose time in the card's Landed section.

## Resolved (2026-11-28)

- **Clone first.** Store the composed `Vec<Line<'static>>` and clone on a hit;
  the point is to avoid the markdown parse, not the clone. Revisit `Arc` /
  copy-on-write only if the before/after timing shows the clone dominating.
- **Version: `z`** — a pure internal optimisation, no new surface. If a cache
  key ever becomes a binding rule, extend DC-091 rather than mint a new ADR.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass (`cargo fmt --check` clean)
- [x] CONVENTIONS.md rules respected (no `unwrap`)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped (perf/feature → `y` if it adds a cache surface; a pure
      internal optimisation may be argued as `z` — decide at hand-off)
- [x] ADR only if the cache key becomes a binding rule (extend DC-091)
- [x] Task card moved to `tasks/done/`

## Implementation notes (as built, 2026-11-28)

**Version `z` (0.29.11).** A pure internal optimisation: no new surface, no new
config, so nothing to extend DC-091 with (its width invariant is unchanged —
the cached lines are byte-identical to the uncached composer).

**What was built.** A `PanelBodyCache` on `App` (`src/app.rs`) holds the
composed **committed-history** lines, keyed on `PanelBodyKey { serial, width,
theme }`:

- `serial` — a `Cell<u64>` bumped on every mutation of `panel_history`
  (`record_panel_turn`'s push/evict, and the `:resume` clear), so a turn commit
  or a `:resume` rebuilds.
- `width` — a resize reflows the composed lines.
- `theme` — `theme::active_index()`, so a palette switch rebuilds.

`App::panel_history_lines(width)` composes through the cache and
`App::panel_body_lines(width)` appends the live turn on top. The cache is a
`RefCell` so the `&self` copy/selection path (`App::panel_lines`) shares it with
the `&mut self` draw path.

**Why the live turn is not cached (the design work the card left open).** The
live turn carries the animation spinner (advanced on `SPINNER_TICK`), the
streaming window, the human lane and the gate — it is genuinely per-frame, and a
key that captured all of that would miss on every animation tick, re-parsing the
history the cache exists to avoid. Caching only the immutable history is exactly
the win the card names ("every keystroke, hover and animation tick re-parses the
whole panel transcript"), with no spinner regression.

**Measurement (card's requirement 4).** A `BASHER_TRACE=1` line
(`panel body: composed history`, plus a `panel body` total) records the compose
time and logs a hit. Measured for a 6-turn panel at 32 columns (6×4 000-char
answers), 200 frames each:

- uncached: ~1.68 ms/frame → cached: ~0.15 ms/frame (≈10.8×).

**Tests.** `the_panel_body_cache_composes_once_per_key` (a matching key does not
rebuild; each of `serial`/`width`/`theme` invalidates) and
`the_panel_body_cache_is_byte_identical_to_a_fresh_compose`.

**Verification.** `cargo test --bin basher` → 1596 passed, 1 failed (the known
environment-only `sidecar::tests::sweep_reaps_an_orphaned_registry_entry`);
`cargo fmt --check` clean; `scripts/smoke_split_panel.py` → 30/30 PASS (the panel
render, scroll, selection and copy paths all exercise the cache).


## References

- `BR-005` (the report), DC-091 (the render invariant; the cache is recorded
  open), card 106 (the audit; requirement 12, and its "E — not landed" note),
  DC-045 (one renderer).
- `src/app.rs` (`compose_panel_view` 6534, `panel_body_lines` 6643,
  `PANEL_HISTORY_MAX` 153, `PANEL_TURN_MAX_CHARS` 157, draw site 12176),
  `src/ai/markdown.rs`.
