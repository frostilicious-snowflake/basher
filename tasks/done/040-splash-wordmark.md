# 040 — Splash and Welcome: one legible big wordmark with a first-launch reveal

- **Type**: UX / chore (owner)
- **Origin**: owner review of the wizard mockups + the existing splash. Owner
  follow-up (2026-11-13): "Kort 040 är inte tillräckligt bra. Det står rasher
  istället för basher … jag vill ha det lite mer fancy med en wow-effekt vid
  första lanseringen."
- **Status**: **Done (2026-11-13).** Owner picked
  **A (ANSI Shadow)**, kept a **reduced starfield** behind the wordmark, and
  capped the reveal at **≤ 2.8 s**. (The "rasher" root cause is in Findings.)

## Findings

### Why it reads "RASHER"

The art proposed in this card was a **mis-transcribed ANSI Shadow rendering**:
the first glyph (intended `B`) used the lower half of `R`. In ANSI Shadow the
two letters differ only in rows 5–6, and the card's `B` copied `R`'s:

```
correct B            correct R            the card's "B" (wrong)
██████╗              ██████╗              ██████╗
██╔══██╗              ██╔══██╗              ██╔══██╗
██████╔╝              ██████╔╝              ██████╔╝
██╔══██╗              ██╔══██╗              ██╔══██╗
██████╔╝  ← closes    ██║  ██║  ← leg       ██║  ██║  ← R's row
╚═════╝   ← closes    ╚═╝  ╚═╝              ╚═╝  ╚═╝
```

So the word genuinely rendered as `RASHER`. Any regenerated art must be copied
verbatim from a real font (or hand-checked glyph by glyph), and a test must pin
the `B` so this cannot regress.

### Current state (nothing implemented)

- **Welcome** (`src/wizard/welcome.rs`): a plain bold `Basher` (the old
  double-draw was already removed in card 037).
- **Splash** (`src/splash/mod.rs`): 140 flying ASCII particles + the lowercase
  word `basher` typed one character at a time; `SPLASH_DURATION` 3.5 s, 300 ms
  skip grace, marker `~/.config/basher/.seen-splash`, type-ahead preserved and
  handed to the shell.

## Wordmark options (owner picks one)

All are pure text, equal-width rows, and fit 80 columns with margins. A and C
are Unicode (block/box-drawing); B and D are pure ASCII for maximum fallback.

### A — ANSI Shadow `BASHER` · 48×6 · Unicode blocks · **recommended**

```
██████╗  █████╗ ███████╗██╗  ██╗███████╗██████╗
██╔══██╗██╔══██╗██╔════╝██║  ██║██╔════╝██╔══██╗
██████╔╝███████║███████╗███████║█████╗  ██████╔╝
██╔══██╗██╔══██║╚════██║██╔══██║██╔══╝  ██╔══██╗
██████╔╝██║  ██║███████║██║  ██║███████╗██║  ██║
╚═════╝ ╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝
```

Filled, bold, the "hacker-terminal" look the splash wants; `B` and `R` are
unmistakable. Needs a UTF-8 terminal (the default).

### B — banner3 `BASHER` · 57×7 · pure ASCII (the fallback + max compatibility)

```
########     ###     ######  ##     ## ######## ########
##     ##   ## ##   ##    ## ##     ## ##       ##     ##
##     ##  ##   ##  ##       ##     ## ##       ##     ##
########  ##     ##  ######  ######### ######   ########
##     ## #########       ## ##     ## ##       ##   ##
##     ## ##     ## ##    ## ##     ## ##       ##    ##
######## ##     ##  ######  ##     ## ######## ##     ##
```

Renders in any monospace font, any color depth, any `TERM`. This is the art the
splash falls back to when Unicode/color is unsafe.

### C — big `basher` · 33×6 · classic FIGlet lowercase

```
 _               _
| |             | |
| |__   __ _ ___| |__   ___ _ __
| '_ \ / _` / __| '_ \ / _ \ '__|
| |_) | (_| \__ \ | | |  __/ |
|_.__/ \__,_|___/_| |_|\___|_|
```

Compact, retro, lowercase (matches the current typed `basher`). Thin outline —
the least "wow", the most charming.

### D — 3d-ascii `BASHER` · 64×7 · pure ASCII, 3D outline

Wider and fancier than B, still ASCII. (Preview in the research notes.)

> Alternatives considered and rejected: Bloody (10 rows, noisy drips) and
> Poison (12 rows, ornate) — both too tall for 24-row terminals once the
> tagline and margins are counted.

## Chosen design (implementation, pending A/B/C/D)

1. **`src/brand.rs` (new) is the single source of truth.**
   - The chosen `WORDMARK` (`&[&'static str]`), plus `ASCII_WORDMARK` (option B)
     and `COMPACT_WORDMARK` (option C) for the fallback ladder.
   - `wordmark_for(width, height, unicode: bool) -> Option<&'static [&'static str]>`
     returns the widest art that fits with margins, else `None` (caller uses a
     plain bold `basher`).
2. **Welcome** uses `brand::wordmark_for_width` (one wordmark, never doubled),
   tinted with the theme accent; below it the existing pitch/notes/footer.
3. **Splash** keeps its contract (duration cap, 300 ms skip grace, type-ahead
   buffered, marker only when it ran) and gains the reveal below.

## The "wow" reveal (splash)

30 fps (33 ms poll cadence), hard cap **2.8 s**, skippable by any key after the
300 ms grace (unchanged):

| t (ms) | Layer |
|---|---|
| 0–500 | **Gradient wipe**: the art reveals left→right, ~4 columns/frame, with a 2-column bright "comet" edge. Behind the edge the glyphs take a diagonal truecolor gradient from the active theme. |
| 500–1600 | **Shimmer**: a sinusoidal brightness sweep travels along the gradient (period ≈1.2 s, ±15%). |
| 1200–2000 | **Tagline**: "your terminal, with an AI in your corner." fades in, centered below the art. |
| 2000–2800 | **Settle**: the gradient freezes to the theme accent, one soft flare frame, then the screen clears to the shell (or the wizard's Welcome). |

- **Gradient math**: per cell `t = (x + y) / (width + height)`, lerp three RGB
  stops taken from `theme::current().ansi` (e.g. blue → purple → cyan; each
  theme gets its own). Truecolor emits `38;2;r;g;b`.
- **Degradation**: 256-color → nearest-cube index (`16 + 36r + 6g + b`) with a
  4×4 Bayer dither to kill banding; 16-color → a single accent, no gradient.
- The existing particle field is **reduced to ~30 dim glyphs** (a starfield
  behind the art) rather than removed, so the splash keeps its motion identity
  without competing with the wordmark. (Owner can veto — see open questions.)

## Robustness (gate before any animation)

| Condition | Behaviour |
|---|---|
| `NO_COLOR` set | static wordmark, no gradient/shimmer |
| stdout not a tty, `TERM=dumb`, or `CI` set | plain one line `Basher v<version>` (no alt-screen, no escape codes) |
| `LANG`/`LC_*` not UTF-8, or `TERM=vt100` | ASCII art (option B) instead of Unicode |
| width < chosen art + 4 | next smaller art (A→B→C), then plain bold |
| height < art rows + 5 | plain bold `basher` |
| `tmux`/`screen` (`$TMUX`/`$STY`) | static art, no wipe/shimmer (multiplexer tearing) |
| reduced motion (`BASHER_REDUCE_MOTION=1` or `NO_ANIMATIONS=1`) | instant static art |
| `ui.splash = never` | no splash (existing behaviour) |

Never panic on a tiny/empty area: clip the splash to `area.intersection(splash)`.

## Files

- **new** `src/brand.rs` — art constants, width/capability ladder, gradient +
  quantization helpers, tests.
- `src/splash/mod.rs` — the reveal layers, the capability gate, particle field.
- `src/wizard/welcome.rs` — use the shared wordmark; drop the duplicate row.
- `src/theme.rs` — (small) a `gradient()`/`stops()` helper per theme.
- `src/cli.rs` — (optional) `--no-splash`; `ui.splash` already covers disabling.
- Tests: `brand` unit tests; splash reveal tests; `scripts/smoke_mobile_ux.py`
  (44-column) plus a new `scripts/smoke_splash.py`.

## Requirements

1. `brand::WORDMARK` renders the chosen word legibly; **a regression test pins
   the `B` glyph** (rows 5–6 of the ANSI Shadow form) so "RASHER" cannot return.
2. Every art row has equal width; a test asserts the width and a glyph
   whitelist (no East-Asian-ambiguous characters).
3. The fallback ladder picks the widest art that fits; plain bold below that.
4. The reveal is ≤ 2.8 s, skippable after 300 ms, restores the terminal on every
   path, and preserves type-ahead (all unchanged from today).
5. `NO_COLOR` / non-tty / `TERM=dumb` / `CI` never emit escape codes and never
   enter the alternate screen.
6. `ui.splash` (`first_launch`/`always`/`never`) and `--splash` behave exactly as
   before; the marker is written only when the splash actually ran.
7. The Welcome screen draws the wordmark once.
8. No new dependency (gradient math is a few lines; no `rand`).

## Implementation plan

1. `src/brand.rs`: chosen art + ASCII/compact fallbacks + `wordmark_for` +
   gradient/quantize helpers + tests (including the `B`-glyph pin and the
   "RASHER" negative test).
2. `src/theme.rs`: gradient stops from the active palette.
3. `src/splash/mod.rs`: capability gate, then the wipe → shimmer → tagline →
   settle layers; keep the grace/marker/type-ahead code paths.
4. `src/wizard/welcome.rs`: shared wordmark, single draw.
5. Tests + `scripts/smoke_splash.py`; re-run `smoke_mobile_ux.py` (44×24).
6. Manual check at 80×24, 100×30, 44×24, `NO_COLOR=1`, `TERM=dumb`.

## Decisions (owner, 2026-11-13)

- **Wordmark**: A — ANSI Shadow `BASHER` (48×6). B (ASCII banner3) stays the
  fallback, C (big `basher`) the compact fallback.
- **Particle field**: keep a reduced starfield (~30 dim glyphs) behind the art.
- **Duration**: ≤ 2.8 s (wipe 0–500 · shimmer 500–1600 · tagline 1200–2000 ·
  settle 2000–2800).

## Definition of done

- [x] Owner picked the wordmark and answered the open questions
- [x] Code implemented and run end-to-end (`scripts/smoke_splash.py` 6/6)
- [x] All affected tests pass (1180 / 2 ignored); clippy + fmt clean
- [x] No `rasher` regression (the `B` glyph pinned by a test)
- [x] CHANGELOG `[Unreleased]` entry
- [x] Card moved to `tasks/done/`

## References

- The "rasher" root cause: mis-transcribed ANSI Shadow `B` (this card's Findings).
- DC-036 (wizard chrome / single wordmark), card 033 (44-column mobile matrix),
  DC-042/DC-046 (chrome surfaces), README "Themes".
- Research (qwen-35b, 2026-11-13): patorjk TAAG / taag.fun / ASCIIForge font
  galleries; ANSI Shadow + banner3 + big previews; half-block/braille rendering;
  kintsugi-tui and phosphor-tui splash sources (block-fill + color bloom +
  narrow/`NO_COLOR` degradation); Omegon (glitch/scan-line, terminal-size
  tiers); gradient math + 256-color Bayer dithering; `NO_COLOR`/`TERM=dumb`/
  reduced-motion conventions.
