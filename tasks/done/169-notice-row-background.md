# 169 — The notice row wears the chrome background, not the grid's

- **Type**: bugfix
- **Phase**: Phase 3
- **Origin**: owner report, 2026-11-29 (a follow-up to card 168)

## Description

Card 168 moved the short-lived notice onto the gap row, but left that row on the
terminal background (`theme::bg()`), so the notice read as a piece of terminal
output rather than as Basher's chrome.

Give the whole row the **chrome background** — `theme::bar_bg()`, the same
subtle step the top and bottom bars use (and the fill behind every bordered
surface) — so the notice reads as chrome. The kind colour and glyph are
unchanged, and the contrast guarantee (already checked against `bar_bg`) now
matches the row the notice actually sits on.

## Architecture

- `src/app/draw.rs` — the notice branch sets the row's background to
  `theme::bar_bg()` before writing the label.
- `src/hud/strip.rs` — `NoticeKind::style()` returns `bg(theme::bar_bg())`.

## Requirements

1. The notice row's background is `theme::bar_bg()` (chrome), never `theme::bg()`.
2. The notice keeps its kind colour + glyph; `bar_bg` is the background the
   notice colours are already contrast-tested against.

## Definition of done

- [x] Code written and run (`cargo test --bin basher`, `cargo fmt --check`)
- [x] The touched `scripts/smoke_go_mode.py` passes
- [x] CONVENTIONS.md rules respected
- [x] CHANGELOG.md `[Unreleased]` bullet
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean

## References

- card 168; BR-034; `src/app/draw.rs`; `src/hud/strip.rs`; DC-093.
