# 080 — Localize the command palette and topbar

- **Type**: bugfix
- **Phase**: Phase 1
- **Origin**: owner report after the 078/079 localization pass — "ingenting i
  'commands' (när man trycker F1) är uppdaterad till svenska" (nothing in the
  F1 command palette is in Swedish).

## Description

The F1 command palette and the topbar labels were never in the 078/079 scope
(they were not listed in the plan's "Surfaces"). They still render English
when the language is Swedish. Localize them, and translate the new strings to
Swedish.

## Architecture

- `src/input/palette.rs` — the `ENTRIES` const and the `help` field. The
  `help` text is shown in the palette and searched by `refilter`, so it must
  be resolved through the i18n seam at render/search time.
- `src/app.rs` — `palette_view_lines` (the overlay chrome: header, no-match,
  footer, and the row's help text).
- `src/hud/mod.rs` — `left_segments` (the topbar segments) and `right_items`
  (the `(AI active)` badge).
- New catalogues: `locales/en/commands.ftl`, `locales/sv/commands.ftl`,
  `locales/en/hud.ftl`, `locales/sv/hud.ftl`.

## Requirements

1. The palette's help text and overlay chrome resolve in the active language.
2. The palette search matches the localized help text (so a Swedish user can
   filter by Swedish words).
3. The topbar labels resolve in the active language.
4. English is the default and tests keep passing (the English-pinned default).
5. Key names (`:export clip`, `Ctrl+Space`, `Alt+S / Alt+A / Alt+R`) are not
   copy — they stay as-is.

## Implementation plan

1. `Entry.help` → `Entry.help_key`; add `help_text(entry)` via `i18n::t`.
2. `refilter` searches `help_text(entry)`.
3. `palette_view_lines` resolves header/footer/no-match/row via `t`/`ta`.
4. `left_segments`/`right_items` resolve via `t`.
5. Add `locales/{en,sv}/commands.ftl` and `locales/{en,sv}/hud.ftl`.
6. Extend the extractor's key/command verdict rules so `keys` are not flagged.
7. Run `cargo fmt --check`, `cargo test`, `scripts/i18n_check.py`,
   `scripts/i18n_selftest.py`.

## Open questions

- The `:undo` / `:sessions` / `:resume` overlays in `app.rs` are also still
  English. Out of scope for this card; they need their own pass.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (no new decision; DC-066
      already covers the seam)
- [x] Task card moved to `tasks/done/`

## References

- `plans/078-localization.md`, `DECISIONS.md` DC-066, `docs/i18n-glossary.md`.
