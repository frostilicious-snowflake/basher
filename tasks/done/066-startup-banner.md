# 066 — The wordmark settles into a startup banner above the first prompt

- **Type**: feature (UX)
- **Phase**: Phase 2
- **Origin**: owner request — "Can we have the BASHER sort of 'move' to the top of
  the page on the left side, like just above the prompt? Cause it disappears a
  bit too quickly too. And also, we should have that basher ascii above the
  prompt every time the app is started?"
- **Status**: Done (2026-11-13)

## Description

The splash (card 040) ended by clearing the alternate screen, so the wordmark
vanished. Make it settle into a startup banner above the first prompt instead,
shown on every launch, scrolling away with output (a MOTD).

## Decisions (owner)

- **MOTD — scrolls away** (not fixed chrome, not always-sticky).
- **Keep the full-size art** (6 rows) during the move — no shrink.
- **~3.3 s** start sequence (centred ~2.5 s, then the ~0.8 s move).

## Design

- Splash: the last ~0.8 s glides the wordmark from centre to the grid's
  top-left origin (eased S-curve); the tagline fades out and the starfield
  stops; the final frame is the pure diagonal gradient the app paints, so the
  handoff has no flash. Total ≈3.3 s; still skippable after the 300 ms grace.
- App: inject the art into the terminal state before the shell's first output
  (`TerminalState::feed`), so it is grid content that scrolls away with output
  and the prompt lands below it.
- One shared origin: `brand::CHROME_TOP_ROWS` (topbar + gap), pinned by a
  `grid_rect` test.
- `ui.banner` = `always` (default) / `first_launch` / `never`, with a
  `:settings` "Startup banner" row in Appearance (own `.seen-banner` marker for
  `first_launch`). Startup-only, so it applies on the next launch.

## Requirements

1. The splash's final frame puts the wordmark at `brand::CHROME_TOP_ROWS`, x=0.
2. The banner is injected once, before the shell's first output, and scrolls
   away with output.
3. Shown every launch by default; `never` suppresses it; `first_launch` uses the
   banner marker.
4. All card-040 degradations still hold (`NO_COLOR`, reduced motion, narrow,
   non-UTF-8, non-tty).
5. Settings parity: the new option has a panel row; a test covers the cycle.

## Implementation plan

1. `brand`: `banner_bytes`, `CHROME_TOP_ROWS`.
2. `splash`: the move phase + eased settle; banner marker helpers.
3. `app`: inject the banner; `banner_enabled`; the `grid_rect` pin test.
4. `config`: `BannerMode` + `UiConfig.banner`.
5. `settings`: `CycleBanner` row + label + test.
6. Docs: `smoke_splash.py` (banner checks), README, CHANGELOG, DC-055.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All affected tests pass (1183 / 2 ignored); clippy + fmt clean
- [x] `scripts/smoke_splash.py` 9/9 (wordmark, tagline, banner above prompt,
      every-start, `never`, narrow ASCII, skip, plain)
- [x] CHANGELOG `[Unreleased]` entry
- [x] ADR written (DC-055)
- [x] Card moved to `tasks/done/`

## References

- Card 040, DC-055, DC-046 (chrome gaps), DC-050 (settings parity),
  `scripts/smoke_splash.py`.
