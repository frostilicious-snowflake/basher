# 068 — The splash is a plain on/off, on by default

- **Type**: bugfix / refactor
- **Phase**: Phase 4
- **Origin**: owner report (2026-11-13): "är det inställt nu att splashen bara
  visas första gången? Ändra i så fall det att det som standard visas vid varje
  start. I inställningarna ser du att finnas en inställning för att visa om
  splashen ska visas eller inte men den är konstig och går inte att ändra."
  And: "Man ska bara kunna välja att splashen visas eller inte visas (inget
  alltid, bland första gången, osv osv) … Som standard ska det visas."

## Description

Two defects, one report:

1. `SplashMode::FirstLaunch` was the default, so the splash played once per
   install and never again. It must play on **every** launch by default, with a
   single on/off choice — no "always / first launch / never" vocabulary.
2. The `:settings` row looked dead. It was not: `RowAction::CycleSplash`
   cycled the draft and the value was saved. The panel's `RowKind::Action`
   arm drew only `row.hint`, never `row.value`, so **Splash intro** displayed
   its static hint ("first launch → always → never") where the value belonged —
   pressing Enter changed nothing visible. **Theme** (only its description) and
   **Startup banner** were hidden the same way.

Acceptance criteria:

- `ui.splash` is a bool, on by default; the splash plays on every launch.
- Both surfaces (panel + wizard) show and flip the same switch.
- The row shows its current state and pressing Enter visibly changes it.
- An existing config with the old words still loads.

## Architecture

- `src/config/mod.rs` — `SplashMode` (deleted), `UiConfig::splash`,
  `splash_default`, `de_splash` (legacy-word tolerant deserializer).
- `src/main.rs` — `show_splash = cli.splash || config.ui.splash`.
- `src/splash/mod.rs` — `has_been_seen`/`mark_seen` and `.seen-splash`
  (deleted with the mode).
- `src/settings/{mod,layout}.rs` — `RowKind::Action` rendering,
  `RowAction::ToggleSplash`, the `Splash intro` row.
- `src/wizard/{prefs,review}.rs` — the Appearance switch and the Review line.
- DC-040 (`ui.splash` mode), DC-055 (the row), DC-058 (this change).

## Requirements

1. Bool config field, default `true`, tolerant of the legacy words.
2. Panel: a `Toggle` row with the standard chip; the value must be visible.
3. Wizard: the same bool, flipped by either arrow (parity, DC-050).
4. No dead code: the marker, the enum, the label helpers and their tests go.
5. No `unwrap`/`expect` in production paths.

## Implementation plan

1. Replace the enum with `bool` + `deserialize_with`; migrate the default.
2. Drop the marker helpers and the `mark_seen` call in `main`.
3. Panel row → `Toggle`/`ToggleSplash`; fix `RowKind::Action` to draw
   `value` then `hint`.
4. Wizard row → the same bool; update the Review line.
5. Update tests (config migration, panel toggle, wizard toggle, Review).
6. Docs: README config reference + sample, `docs/ux-overview.md`, CHANGELOG,
   DC-058, `scripts/smoke_settings_parity.py`.
7. Verify with the panel probe and the splash/banner probes.

## Open questions

- None. Collapsing `ui.banner` to a bool too was deliberately left out (see
  DC-058's alternatives).

## Definition of done

- [x] Code written and run (panel probe + splash smoke)
- [x] All affected tests pass (`cargo test`: 1186 passed, 0 failed)
- [x] CONVENTIONS.md rules respected (parity, no `unwrap`)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-058)
- [x] Task card moved to `tasks/done/`

## Verification

- Panel probe (pyte, 110x34): the row renders `Splash intro [ ON ] the wordmark
  reveal at startup`; Enter flips it to `[ OFF ]` (visible) and Save writes
  `"splash": false` to `config.json`.
- Legacy config: `{"ui": {"splash": "first_launch"}}` loads as on;
  `"always"` as on; `"never"` as off; `true`/`false` round-trip.
- Fresh config: the splash plays on the second and later launches too.

## References

- `DECISIONS.md` DC-040, DC-055, DC-058
- `tasks/done/040-splash-wordmark.md`, `tasks/done/059-settings-parity-with-wizard.md`
- `scripts/smoke_splash.py`, `scripts/smoke_settings_parity.py`
