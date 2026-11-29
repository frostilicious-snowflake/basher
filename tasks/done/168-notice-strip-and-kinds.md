# 168 — Short-lived notices ride their own row, coloured by kind

- **Type**: bugfix
- **Phase**: Phase 3
- **Origin**: BR-034 (owner, 2026-11-29) — a notice overprints the prompt, in warning-red

## Description

A short-lived notice (`App.notice`, e.g. "AI mode on — type a message …") was
painted as a one-row overlay on the **last row of `main_area`**: when the prompt
sits at the bottom of the grid the notice is written over it. Its style was
`theme::ansi(1)` — the **raw ANSI red** — on `theme::bg()` with `Modifier::DIM`,
so on Tokyo Night it read as a dim, alarming red, and it contradicted the
palette's own `alert` doc ("Never use the raw `ansi` red for a line that *must*
be seen"). A notice is also mostly informational: "AI mode on" is not a warning.

Give the notice its **own full-width row** — the existing gap row between the
grid and the status strip — so it never overprints the prompt, and give it a
**kind** so the colour means something: a plain status stays calm, a blocked
request is amber, a failure is the theme's contrast-checked `alert`.

> The status strip itself was the first cut, and the harnesses rejected it: on
> the 140-column go-mode harness the refusal notice (≈132 cols) and the
> never-dropped `AUTO` banner (DC-096) cannot share one row — a long notice both
> clips its own tail and pushes the `AUTO` banner off-screen. The gap row
> (`areas[3]` in the layout) is already reserved, so this costs no grid row.

## Architecture

- `src/hud/strip.rs` — `NoticeKind { Info, Warn, Error }` with `glyph()`
  (`i` / `!` / `✗`) and `style()`.
- `src/app/draw.rs` — the overlay used to sit on `main_area`'s last row; it now
  draws on the `bottom_gap` row (full width, `set_stringn`).
- `src/app.rs` — `App.notice: Option<(NoticeKind, String, Instant)>`; the
  BR-017 lifetime (until the next key) is unchanged.
- `src/theme.rs` — a new contrast-checked `warn` token. `Info` reuses the theme
  `fg`, `Error` reuses the existing `alert`.

## Requirements

1. The notice never overprints the prompt — it owns the gap row above the strip.
2. Three kinds, coloured by meaning: `Info` = theme `fg`; `Warn` = the amber
   `warn` token; `Error` = the theme `alert`; each **bold** and carrying a
   leading glyph so colour is never the only channel. `DIM` is gone.
3. Every theme's `warn` clears WCAG 4.5:1 (checked against the stricter bar
   background).
4. Every existing notice site keeps its meaning: the blocked requests become
   `Warn`, the failures `Error`, the rest stay `Info`.

## Implementation plan

1. Add the `warn` token to each palette plus a contrast test.
2. Add `NoticeKind` and draw the notice on the gap row in `draw.rs`.
3. Point `App.notice` at the kind.
4. Default all 93 notice sites to `Info` mechanically, then retag the blocked
   requests to `Warn` and the failures to `Error` (55 of 93).

## Definition of done

- [x] Code written and run (`cargo test --bin basher`, `cargo fmt --check`)
- [x] All affected tests pass (1603 passed; the one failure is the known
      environment-only `sidecar::tests::sweep_reaps_an_orphaned_registry_entry`)
- [x] The touched `scripts/smoke_*.py` pass (`smoke_go_mode`, `smoke_export`,
      `smoke_notes`, `smoke_selection`, `smoke_clipboard`, `smoke_palette`,
      `smoke_undo_drift`, `smoke_turn_control`, `smoke_cancel_command`,
      `smoke_storage`, `smoke_gate_ownership`; `smoke_memory` and `smoke_afk`
      fail identically on the pre-change binary — environment, not this card)
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean

## References

- BR-034; `src/hud/strip.rs`; `src/app/draw.rs`; `src/theme.rs`; DC-093 (the
  strip's state note); DC-096 (the never-dropped `AUTO` banner).
