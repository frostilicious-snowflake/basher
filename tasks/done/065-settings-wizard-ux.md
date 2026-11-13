# 065 — Settings & wizard navigation, copy, and overview

- **Type**: refactor (UX)
- **Phase**: Phase 2
- **Origin**: owner request — "the settings and wizard are still a bit hard to navigate. Unclear copy, not very smooth to navigate freely and set things up, change settings, overview is bad … Everything in wizard should be possible to change in the settings. … an overview of the entire ui/ux."

## Description

Make the settings panel and the onboarding wizard legible and quick to move
through, and keep the DC-050 parity invariant (everything the wizard sets is
settable in `:settings`). Deliver a whole-interface UX overview with mockups.

## Architecture

- `src/settings/mod.rs` — panel state, model, keys, render (section bar, unsaved
  marker, `/` filter, `?` help).
- `src/settings/layout.rs` — the pure layout/hit-test model (unchanged geometry).
- `src/wizard/mod.rs` (+ `welcome/llm/tools/prefs/review.rs`) — flow, chrome,
  step bar, copy, free step navigation.
- `src/setup/{llm,searxng,fetch}.rs` — the shared behaviour engine both surfaces
  drive (DC-050).
- `docs/ux-overview.md` — the surface map, conventions, mockups, follow-ups.

## Requirements

1. Settings shows an overview of every section and its state at a glance.
2. Settings can be navigated freely: section jumps, row search, key legend, save.
3. Settings honestly reports unsaved changes.
4. User-facing copy is plain (no `DC-xxx`, no config-key names; every value
   explained).
5. The wizard can be stepped back/forward freely without losing the draft or
   bypassing validation.
6. Parity is unchanged and still test-enforced.
7. A written UI/UX overview with mockups.

## Implementation plan

1. Settings: add `original`/`filter`/`help` state; section bar, unsaved marker,
   `1..9`, `/`, `?`, `Ctrl+S`; split Behavior into Appearance + General; rewrite
   labels/hints.
2. Tests for the new behaviour (section bar, jumps, filter, help, dirty).
3. Wizard: `Ctrl+←`/`Ctrl+→` free step navigation; `Look` → `Appearance`; copy
   pass on Welcome/AI/Tools/Appearance; grouped Review.
4. `docs/ux-overview.md` + README + CHANGELOG + DC-054.

## Definition of done

- [x] Code written and run (`cargo test`: 1172 passed, 2 ignored)
- [x] All affected tests pass; clippy `--all-targets -- -D warnings` and fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-054)
- [x] Task card moved to `tasks/done/`

## References

- DC-050 (settings parity), DC-054 (this pass), DC-026 (the panel as the control
  surface), DC-053 (native mode).
- `docs/ux-overview.md`.
