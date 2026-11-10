# 056 — Make the command overlay a visible, clickable bar item

- **Type**: UX / feature (discoverability)
- **Phase**: Phase 1 (small, independent)
- **Origin**: owner, 2026-11-10: "we need a shortcut + an item on the top or
  bottom bar that shows an overlay window with all shortcuts and commands. Can
  you see if there's a task card for this? There should be one!"
- **Status**: open — approved for the 2026-11-10 sprint.

## First, the card that already exists

**Task 046 (done) already built the overlay.** It shipped:

- `F1` opens the command palette (`src/input/mod.rs::is_palette_key`);
- `:help` / `:commands` open the same palette;
- the palette lists every built-in command and key binding, filterable
  (`src/input/palette.rs`);
- the topbar's always-kept right-hand info block contains the *passive* text
  `F1 commands` (`src/hud/mod.rs::right_items`);
- `scripts/smoke_palette.py` covers open/filter/run/close.

So the missing thing is **not the overlay**. It is a first-class, visible,
**clickable bar item** — the current hint is plain system info with
`action: None`, so it cannot be clicked, and it is easy to miss at the far
right of the bar. This card closes that gap.

## Description

Put a real **Commands** item on the top bar. Clicking it opens the existing
palette. The label carries the shortcut (`Commands(F1)`) so the key and the
click affordance teach each other. Keep `F1` and `:help` working unchanged.

Acceptance criteria:

1. A `Commands(F1)` segment is visible in the topbar's left group.
2. Clicking it opens the palette; hovering it gets the same reverse-video
   feedback as `Settings(S)` / `AI(A)` / `RO(R)`.
3. The item works over a full-screen app: the topbar row always belongs to
   Basher (DC-022), so it is the mouse escape hatch into Basher's commands
   while `nano`/`vim`/`htop` own the grid.
4. On narrow terminals, the Commands segment should be the **last survivor**
   of the left group (it is the discovery entry point; losing `RO`/`AI` first
   is acceptable).
5. `F1` and `:help` still open the same palette; no duplicate implementation.
6. The palette gains any new keys introduced by tasks 057/058 (the app-mode
   escape hatch and, if approved, the side-panel toggle) so the list stays the
   single source of truth.
7. README's keyboard reference and the topbar screenshot/description are
   updated when implemented.

## Architecture

- `src/hud/mod.rs` — add `TopbarAction::Commands`; add the segment in
  `left_segments`; keep label/key coupling in one place. `segments()` already
  handles hover ranges and narrow-width dropping.
- `src/app.rs` — `activate_topbar_action` handles the new action by calling
  `open_palette()`; `handle_topbar_mouse` needs no special case (it already
  maps the hovered action).
- `src/input/palette.rs` — the entry list; add rows when 057/058 add keys.
- `src/input/mod.rs` — `is_palette_key` stays the one F1 gate.
- Existing tests to extend: `hud` segment/hit tests and the palette unit
  tests; add a smoke assertion that clicking the segment opens the palette.
- Related decisions: DC-022 (topbar always Basher over apps), DC-040 (one
  command surface).

## Requirements

1. Add `Commands` to the topbar action enum and the left segment list.
2. Label it `Commands(F1)` and give it the normal interactive style.
3. Order the left group so Commands survives the longest when the row is
   narrow.
4. Wire the click to `open_palette()`; never fake the F1 key press.
5. Keep the existing right-side hint or remove it once the segment exists —
   decide visually (two hints may be noise).
6. Do not make the bottom strip clickable for this; it is documented as
   read-only and would need its own hit-testing.
7. Update `README.md` (Features + Keyboard reference) and `CHANGELOG.md`
   `[Unreleased]`.

## Implementation plan

1. Add the enum variant and segment; unit-test the label, action, and its
   position under width pressure.
2. Handle the action in `activate_topbar_action`; unit-test that it opens a
   palette and is a no-op over another modal.
3. Add a click test (existing topbar mouse tests as the pattern) and a
   `smoke_palette.py` step that clicks the segment over the shell prompt.
4. Verify it still opens over `nano` (DC-022 topbar routing) after task 057
   gates the keyboard.
5. Update docs and changelog.

## Open questions

- **Top or bottom bar?** Topbar is recommended: it already has hit-testing and
  stays Basher's over full-screen apps. The bottom strip is explicitly
  read-only in `src/hud/strip.rs`; making it interactive is a larger change.
- **Label:** `Commands(F1)`, `? Commands`, or `Keys`? The owner said "all
  shortcuts and commands"; `Commands(F1)` is explicit.
- **Keep the right-side `F1 commands` hint?** Probably remove it once the
  clickable segment is visible; otherwise the same fact is printed twice.
- **Grouping in the overlay:** should commands and key bindings get section
  headers? Nice-to-have, not required for this card.

## Definition of done

- [ ] Topbar segment visible, hoverable, clickable, opens the palette
- [ ] Works at the shell prompt and over a full-screen app
- [ ] Narrow-width behaviour tested
- [ ] `F1` / `:help` unchanged; palette tests and smoke pass
- [ ] README + CHANGELOG updated
- [ ] No new ADR needed unless the bar interaction model changes
- [ ] Task card moved to `tasks/done/`

## References

- `tasks/done/046-command-palette-and-compress.md` (the overlay that exists)
- DC-022 (topbar priority over full-screen apps)
- DC-040 (one command surface)
- `src/hud/mod.rs`, `src/app.rs`, `src/input/palette.rs`