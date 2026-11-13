# 067 — The splash settles only into a banner that will paint

- **Type**: bugfix
- **Phase**: Phase 4
- **Origin**: owner report (2026-11-13), reproduced immediately: "vid första
  körning dyker wizarden upp och då flyttas den [wordmarken] till [övre vänstra
  hörnet] men sen töms skärmen direkt efter. När det är first-run och wizarden
  körs så ska den animationen helt enkelt inte äga rum."

## Description

DC-055's splash settle glides `BASHER` to the top-left origin the app's
startup banner paints (`brand::CHROME_TOP_ROWS`), so the wordmark hands off
without a flash. Nothing paints that banner when the onboarding wizard takes
the screen right after the splash (first launch, `--wizard`) or when
`ui.banner` is `never` — the glide is then erased by the next draw, spending
0.8 s of the timeline on a frame nobody sees.

Acceptance criteria:

- On a first launch the splash ends on the centred wordmark; the glide never
  runs and the wizard appears without a pointless move.
- A normal launch (the banner follows) is unchanged, glide included.
- One predicate decides it, and it cannot drift from the banner's own rule.

## Architecture

- `src/splash/mod.rs` — `run`, `animation_loop`, `render_frame`,
  `MOVE_START_MS`/`MOVE_END_MS`, `ease_in_out`, `draw_tagline`.
- `src/app.rs` — `banner_enabled` (the banner's own predicate), the banner
  injection in the grid, `grid_rect`/`brand::CHROME_TOP_ROWS`.
- `src/main.rs` — the splash/wizard order (`show_splash`, `first_launch`).
- DC-055 (the settle), DC-057 (this refinement).

## Requirements

1. The ending is explicit at the call site: `Ending::{Settle, Stay}`.
2. `Stay` pins the move progress at 0 for every frame.
3. `Stay` ends the timeline at `MOVE_START_MS` instead of `SPLASH_DURATION`.
4. The decision is one predicate that reuses `banner_enabled`.
5. No `unwrap`/`expect`; the wizard path and the banner path stay untouched.

## Implementation plan

1. Add `pub enum Ending` to the splash and thread it through `run` →
   `animation_loop` → `render_frame`.
2. Pin `move_t` to 0 and cut the duration to `MOVE_START_MS` under `Stay`.
3. Add `app::splash_ending(wizard_runs, banner)` next to `banner_enabled`,
   with a unit test.
4. Compute `wizard_runs = cli.wizard || first_launch` once in `main` and use
   it for both the splash ending and the wizard.
5. Verify with a PTY probe (trace timing + pyte wordmark rows) and
   `scripts/smoke_splash.py`.
6. Document: CHANGELOG `Fixed`, DC-057, README "First Launch".

## Open questions

- None. The owner asked for the glide to be skipped on the wizard path; the
  `ui.banner: never` case is the same defect and was fixed with it.

## Definition of done

- [x] Code written and run (PTY probe + smoke verified)
- [x] All affected tests pass (`cargo test`: 1185 passed, 0 failed)
- [x] CONVENTIONS.md rules respected (no `unwrap`, seam routing untouched)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-057)
- [x] Task card moved to `tasks/done/`

## Verification

- Trace (`BASHER_TRACE=1`), first launch: `splash: 2534 ms` → `wizard: start`
  (no glide); normal launch: `splash: 3423 ms`; `ui.banner: never`:
  `splash: 2526 ms`.
- pyte snapshot, 100x30: the wordmark sits on rows **11–15** (centred) at
  2.4 s in the wizard case, rows **2–6** (the banner origin) at 3.25 s in the
  normal case.
- `scripts/smoke_splash.py`: 9/9 checks pass.

## References

- `DECISIONS.md` DC-055 (the settle), DC-057 (this fix)
- `tasks/done/040-splash-wordmark.md`, `tasks/done/066-startup-banner.md`
- `scripts/smoke_splash.py`
