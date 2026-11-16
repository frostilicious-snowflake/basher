# 091 — Basher's chords are the ones the platform's default terminal can send

- **Type**: bugfix
- **Phase**: Phase 5 (portability)
- **Origin**: owner report — "ctrl+alt+b doesn't work on a mac. This goes for all
  ctrl+alt+win shortcuts. Can we detect if it's a mac and change to appropriate
  key binding and text?"

## Description

Basher's chords were `Ctrl+Alt+B` (the panel, DC-047), `Ctrl+Alt+↑/↓` (the
scrollback, DC-058) and plain `Alt+S`/`Alt+A`/`Alt+R` (the topbar hotkeys) — and
a *default* macOS terminal can deliver none of them:

- `⌥` composes text (`⌥B` is `∫`, `⌥S` is `ß`) unless *Use Option as Meta key*
  (Terminal.app) or *Left Option key: Esc+* (iTerm2) is enabled;
- `⌘` never reaches an application at all;
- the tempting `Ctrl+Shift+<letter>` substitute arrives, without the extended
  keyboard protocol, as the *plain* control byte (Terminal.app sends `0x02` for
  `⌃⇧B`) — indistinguishable from readline's `Ctrl+B`, so it would do nothing or
  steal a key the shell needs.

What is left on a default Mac terminal is the plain `Ctrl`-byte space (mostly
taken: signals, EOF, readline, and Basher's own `Ctrl+Q`/`Ctrl+X`/`Ctrl+K`/
`Ctrl+R`/`Ctrl+Space`) and the function-key row, which works (the owner uses
`F1`).

Acceptance: the panel, the scrollback and the topbar toggles are reachable on a
default macOS terminal, and no user-facing text names a key the platform cannot
send.

## Architecture

- `src/input/mod.rs` — the new chord policy: `MACOS` (`cfg!(target_os =
  "macos")`), `Chord` (`Panel`/`Settings`/`AiMode`/`ReadOnly`) with `label()`
  (prose) and `hint()` (the compact topbar parenthesis, empty when the
  platform's *default* terminal cannot send it), `PANEL_CHORD_TEXT` (a
  compile-time const so a `const` table can use it), `is_chord`/`is_chord_char`
  (`Ctrl+Alt` everywhere + `Ctrl+Shift` on macOS), `is_panel_key` (renamed from
  `is_app_menu_key`; adds macOS `F12`), the platform-aware scrollback in
  `from_key` and the platform-aware `topbar_action`.
- `src/hud/mod.rs` — labels built with `i18n::ta(key, [("keys", hint)])`.
- `locales/{en,sv}/hud.ftl` — `Panel{ $keys }`, `Settings{ $keys }`,
  `AI{ $keys }`, `RO{ $keys }` (Linux output byte-identical).
- `src/input/palette.rs`, `src/app.rs` — the panel row's chord and the three
  notices that pointed at `Ctrl+Alt+B` now use the shared text.
- Decisions: DC-078 (new), amending DC-047 and DC-058 for macOS.

## Requirements

1. The panel answers `Ctrl+Alt+B` everywhere and, on macOS, `Ctrl+Shift+B` and a
   plain `F12`.
2. The scrollback answers `Ctrl+Alt+↑/↓` everywhere and `Ctrl+Shift+↑/↓` on
   macOS.
3. The topbar toggles answer `Alt+S/A/R` everywhere and `Ctrl+Shift+S/A/R` on
   macOS; `Ctrl+Alt+*` is never a hotkey.
4. No user-facing text (topbar, palette row, notices) advertises a chord the
   platform's default terminal cannot send.
5. `Ctrl+B` alone is never the panel chord (it is readline's and vim's).

## Implementation plan

1. The `Chord` policy + matchers in the input seam, with both-platform tests.
2. The topbar labels through `i18n::ta`; the palette row and notices.
3. The macOS forms in the smoke; the HUD tests' expectations from `Chord::hint`.
4. ADR (DC-078), README, CHANGELOG, version bump `0.6.0` → `0.6.1`.

## Open questions

- The `plugins/` folder (reserved, DC-023) gets no chord treatment; it has no
  surface yet.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-078)
- [x] Task card moved to `tasks/done/`

## References

- DC-078 (this change), DC-047 (the app-mode chord), DC-058 (the scrollback
  chord), DC-076 (the panel everywhere).
- `scripts/smoke_split_panel.py` (30 checks), `AGENTS.md` § Portability.
