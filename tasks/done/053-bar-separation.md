# 053 — The bars are chrome: a distinct surface, separated from the terminal

- **Type**: feature (owner: "the top and bottom bars would look better / more
  distinct if separated from the terminal by say one row … and with a subtle
  difference in background, so it reads as a bar rather than terminal output.")
- **Origin**: the owner's visual review of the running app.

## Design (DC-046)

1. **A distinct surface.** `Theme` gains `bar_bg` — a subtle step from the
   terminal background: lighter on the dark themes (Tokyo Night
   `1a1b26` → `242636`), darker on the light one (Solarized Light
   `fdf6e3` → `eee8d5`). Both bars fill their whole row edge to edge with it.
2. **One row of terminal background on each side.** The vertical layout is
   `topbar · gap · grid · gap · strip`: the gaps take `theme::bg()`, so the
   spacing reads as the terminal rather than as a stretched bar. The grid gives
   up two rows (20 at 80×24).
3. `terminal_area` reserves four chrome rows; the hit-testing is untouched (the
   topbar and the strip keep their own areas).

## Verification

- `scripts/smoke_chrome.py` (4/4) reads the real cell backgrounds: the topbar
  and the strip share one surface, it differs from the terminal's, the rows
  between them carry the terminal background, and the dark theme's bar steps
  lighter.
- A theme unit test pins the invariant for every palette: the bar differs from
  the page by a *subtle* amount (6–90 per-channel sum), lighter on dark themes
  and darker on the light one.
- Full suite green (1048 tests) plus every other smoke.
