# 166 — The picker and the text layout

- **Type**: fix + polish (rendering) — applies **DC-114**; fifth card of
  **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish.
- **Severity**: `S3` — the model picker read as "mashed together with other
  elements" (owner), and the panel's value/hint columns could collide or clip.

## Description

The picker and the panel's text layout were unpolished and inconsistent:

- `src/widgets/combobox.rs`'s `render` never cleared its rect and had **no
  frame**, so the dropdown bled into the rows beneath it;
- the wizard's value column (`VALUE_COLUMN`) and the panel's (`value_column_x`)
  were two independent rules;
- a row hint that did not fit was **clipped**;
- the toggle renderer advanced the hint past a value it had just clipped
  (`value_end += row.value.chars().count()`).

DC-114 folds the picker and the text layout into the one surface grammar.

## What changed

- **A framed picker.** `Combobox::render` now draws a `bar_bg`-backed, all-sides
  bordered dropdown (the panel's own frame vocabulary), fills its inner rect
  with a solid background, and scrolls with a `combobox-more` (`+N more`) row
  when the list runs past `MAX_VISIBLE`. `Combobox::outer_height()` sizes it; the
  callers (the panel's Model row and the wizard's endpoint screen) align it with
  the value column and clamp it inside the surface.
- **One value-column rule.** New `crate::widgets::layout::value_column_after`
  (with `wrap_lines`/`wrapped_rows`) is the single implementation;
  `wizard::value_column` and the panel's `value_column_x` both delegate to it.
- **Hints wrap, not clip.** `settings::layout::row_height` reserves the rows a
  wrapped hint needs, and `render_row` draws the continuation from the label
  column — `layout` and the paint agree on the wrap.
- **The toggle advance.** `value_end` advances by the **drawn** width (`min(len,
  max)`), so a clipped value never pushes the hint past the edge.

## Architecture

- `src/widgets/layout.rs` (new): `wrap_lines`, `wrapped_rows`,
  `value_column_after`.
- `src/widgets/combobox.rs`: framed/solid render, `outer_height`, `+N more`.
- `src/settings/layout.rs`: `layout` uses per-row heights; `row_height`;
  `value_column_x` delegates.
- `src/settings/mod.rs`: `render_row` wraps hints and fixes the toggle advance;
  the picker call aligns with the value column.
- `src/wizard/mod.rs`, `src/wizard/llm.rs`: delegate to the shared rule; the
  picker call aligns/sizes.
- Locales: `combobox-more` (`en` + `sv`).

## Requirements

1. The picker has a border, a solid background, a `+N more` count, and aligns
   with the value column.
2. The wizard and the panel share one value-column rule.
3. Hints wrap instead of clipping; the toggle advance is exact.
4. Tests cover the wrap, the value-column rule, and the picker height.
5. A product change bumps the crate version.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` / `probe_*.py` harnesses run for the touched
      surfaces
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; DC-114 applied
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped (`0.29.2` — a fix/polish)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114; `DECISIONS.md` DC-064
- `docs/ux-overview.md` §9 (the grammar)
- `plans/done/114-interaction-grammar.md`
