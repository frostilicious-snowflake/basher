# 040 — Splash and Welcome: one big ASCII wordmark

- **Type**: UX / chore (owner: "Why does it say Basher twice — should be only
  once. And why don't you also look over the splash screen. My original idea was
  some ascii art, where basher is typed in large AS an ascii art, not the way it
  is now.")
- **Origin**: owner review of the wizard mockups + the existing splash.
- **Status**: PARKED (owner, 2026-11-10: "let's ignore 040 for now … I'll do that in a later session"). The Welcome screen was already reduced to a single wordmark in card 037 (DC-036); the ASCII art and the splash wipe are still open.

## Findings

- The **Welcome screen** draws the wordmark on two consecutive rows
  (`src/wizard/welcome.rs:35-36`, a "double height" trick) — it reads as the word
  printed twice. Owner wants it once.
- The **splash** (`src/splash/mod.rs`) animates 140 flying particles and types the
  lowercase word `basher` one character at a time (`WORD = "basher"`,
  `TYPE_EVERY_FRAMES = 5`, `SPLASH_DURATION = 3.5 s`, skippable after a 300 ms
  grace). The word is plain 1-row text, not artwork.

## Design

1. **One shared wordmark constant** — `src/brand.rs` (new): the large ASCII art
   for `BASHER` as a `&[&str]` of 6 rows (~57 columns), plus
   `wordmark_for_width(width) -> Option<&[&str]>` returning `None` below the
   required width so callers fall back to plain bold `basher` (the 44-column
   mobile case must keep working — task 033's matrix).
2. **Splash**: the art replaces the typed word. The reveal keeps the "typed on"
   feel — the art is revealed **column-by-column** (a wipe across the letterforms)
   over the existing particle field, with the tagline fading in after it. The
   duration, the 300 ms skip grace, type-ahead collection and the marker-file
   behaviour are unchanged.
3. **Welcome**: one centered wordmark (the doubled draw is removed), followed by
   the existing pitch, notes, and the card-037 footer.

The art (6 rows, block/box-drawing glyphs only, all single-width):

```
 ██████╗  █████╗ ███████╗██╗  ██╗███████╗██████╗
 ██╔══██╗██╔══██╗██╔════╝██║  ██║██╔════╝██╔══██╗
 ██████╔╝███████║███████╗███████║█████╗  ██████╔╝
 ██╔══██╗██╔══██║╚════██║██╔══██║██╔══╝  ██╔══██╗
 ██║  ██║██║  ██║███████║██║  ██║███████╗██║  ██║
 ╚═╝  ╚═╝╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝
```

## Requirements

1. The wordmark constant is the single source of truth for both surfaces.
2. Every art row has the same width; a test asserts the width and the glyph set
   (no East-Asian-ambiguous characters).
3. Width fallback: art when it fits with margins, plain bold text otherwise.
4. The splash animation still runs ≤ 3.5 s, is skippable after 300 ms, restores
   the terminal on every path, and collects type-ahead unchanged.
5. `splash::mark_seen()`/`has_been_seen()` and `--splash` behave exactly as before.

## Implementation plan

1. `src/brand.rs` with the art + width helper + tests (equal row widths, width
   fallbacks, glyph whitelist).
2. `src/wizard/welcome.rs`: use `brand::wordmark_for_width`, drop the duplicate row.
3. `src/splash/mod.rs`: render the art with a column wipe; tagline below; keep the
   particle field and the timing constants.
4. Tests: reveal progression (frame → visible columns monotonic), fallback at
   narrow widths, no change to skip/marker semantics.
5. Manual check at 80×24 and 44×24 (`scripts/smoke_mobile_ux.py` already drives the
   splash).

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All affected tests pass; clippy + fmt clean
- [ ] CHANGELOG `[Unreleased]` entry
- [ ] Card moved to `tasks/done/`

## References

- Task 033 (mobile 44-column matrix), `src/splash/mod.rs`, `src/wizard/welcome.rs`,
  card 037 (wizard chrome).
