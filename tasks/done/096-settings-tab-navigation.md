# 096 — Tab walks every settings row, and Shift+Tab works

- **Type**: bugfix
- **Phase**: Phase 4 — settings polish (follows DC-054/DC-064's navigation work).
- **Status**: **Done** (0.7.1, DC-082).
- **Origin**: owner report — *"In the settings/wizard tab moves the marked
  setting, but it doesn't move to Save and Cancel properly, only down-arrow
  does. Make sure Tab moves all the way to the end and cycles. Additionally,
  shift+tab doesn't work. It should trigger a jump back to previous."*

## Description

Three defects in the settings/wizard keyboard navigation:

1. `:settings`' `Tab` called `PanelModel::sections`-only `jump_section`, so the
   Save/Cancel buttons were unreachable and the walk never wrapped.
2. `Shift+Tab` matched `KeyCode::Tab` + `SHIFT`, but a default terminal sends
   `ESC[Z` (`KeyCode::BackTab`), so it did nothing.
3. The wizard's Tools screen had the pair inverted: plain `Tab` moved backwards.

## Requirements

1. `Tab` moves the focus one focusable row at a time — section rows **and**
   Save/Cancel — and wraps from the last row to the first.
2. `Shift+Tab` (delivered as `BackTab`, and the `SHIFT`-modifier spelling)
   moves one row back and wraps to the last.
3. The same rule applies in the wizard's LLM and Tools screens and every
   searxng/fetch setup sub-flow.
4. The footer legends and `?` help copy say "row", not "section".

## Implementation plan

1. `src/settings/mod.rs`: map `BackTab` / `SHIFT`+`Tab` / `Tab` to
   `move_focus(∓1)`; delete `jump_section`; add the mappings to the searxng and
   fetch sub-flow key handlers; rewrite the navigation test.
2. `src/wizard/llm.rs` + `src/wizard/tools.rs`: the same mappings; correct the
   Tools inversion; extend/add tests.
3. `locales/{en,sv}/settings.ftl`: six `settings-footer-*` lines and
   `settings-help-tab`.
4. README § Settings panel; DC-082; CHANGELOG; version `0.7.0` → `0.7.1`.

## Definition of done

- [x] Code written and run (unit tests; the change is keyboard-only)
- [x] `cargo test` 1319 passed / 0 failed / 3 ignored; `cargo fmt --check` clean
- [x] `python3 scripts/i18n_check.py` OK (494 keys, placeholders match)
- [x] CONVENTIONS.md rules respected (no `unwrap`, no new config)
- [x] ADR written: DC-082 (supersedes DC-054's Tab clause, extends DC-078)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped `0.7.0` → `0.7.1` (a bugfix)

## References

- `DECISIONS.md` DC-054 (section-jump navigation, superseded here), DC-064
  (the one-screen panel), DC-078 (chords the default terminal can send).
- `src/settings/mod.rs`, `src/settings/layout.rs`, `src/wizard/{llm,tools}.rs`,
  `src/input/mod.rs:590` (the existing `BackTab` → `ESC[Z` PTY mapping).
