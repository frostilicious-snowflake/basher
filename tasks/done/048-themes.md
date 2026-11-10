# 048 — Four themes, and `ui.theme` finally does something

- **Type**: feature (owner: "Why not add a couple of more themes if that's an
  easy thing to do? 3-4 standard themes (at least one light theme).")
- **Origin**: `ui.theme` was written to the config, cycled by the wizard and
  read by nothing — `theme.rs` was three compile-time constants, and the
  prefs row literally said "(placeholder — themes come later)".

## Design (DC-042)

1. **`Theme`** = a name, a one-line description, a background, a foreground and
   a 16-color ANSI ramp. **`THEMES`** holds four: `tokyo-night` (the original,
   default), `gruvbox-dark` (warm), `nord` (cool desaturated) and
   `solarized-light` (the light one).
2. **The active palette lives in an atomic index**; `bg()`, `fg()`, `ansi(i)`
   and `ansi_ramp()` are a relaxed load plus an array index, so they are safe
   to call per cell (the terminal renderer copies the ramp in bulk). The old
   `theme::BG` / `theme::FG` / `theme::ANSI[i]` constants became those
   accessors across ~150 call sites — one mechanical rewrite, and the
   compiler proved it complete.
3. **Selection**: `theme::set_by_name(&config.ui.theme)` at startup, after a
   settings save (hot reload), when the wizard's Look row cycles (live
   preview — the whole wizard repaints), and back to the saved value if the
   wizard is aborted. Unknown names and the pre-048 placeholders `dark`/`light`
   resolve sensibly instead of failing.
4. **The Look step and `:settings`** show the real name + description;
   `:settings` gained a Theme row (Enter cycles it, previewing in place).

## Verification

- Unit tests: every theme has a unique name and 16 colors; the default matches
  the old palette exactly; aliases and unknown names fall back; the light theme
  really is light; an out-of-range `ansi()` index wraps instead of panicking;
  the wizard cycle walks the real list both ways; the settings Tab order.
- `cargo test`: 999 pass. The five smoke suites stay green (the default palette
  is byte-identical to the old constants, so screenshots and color assertions
  are unchanged).
