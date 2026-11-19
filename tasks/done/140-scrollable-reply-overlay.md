# 140 — A command's reply is readable: scrollable overlay for listings

- **Type**: feature
- **Phase**: Phase 3
- **Origin**: BR-017 (owner: "a reply flashes too briefly in red at the bottom — impossible to read; some need to be interactive, e.g. `:notes`")

## Description

A `:`-command's reply was a single dim-red line at the bottom-left of the grid
for `NOTICE_DURATION` (1.5 s), and a listing longer than the terminal was clipped
to that one row. `:notes`, `:memory` and `:skills` are listings that need to be
read slowly and can grow past a screen.

**Fix**: split replies in two.
- **Listings** (`:notes`, `:memory`, `:skills`) open a new scrollable **reply
  overlay** (`InfoView`): a pinned hint row, the wrapped listing (one item per
  line), Esc/q to close, ↑/↓ (and k/j), PageUp/PageDown, Home/End to scroll. It
  owns the keyboard like the other pickers.
- **Status notices** (toggles and short confirmations) stay the bottom-left
  line, but no longer expire on a timer: a notice stays until the next key event
  (or Esc) clears it, so it can be read in full.

The listing modules gain `render_lines(...) -> Vec<String>` (all entries, one
per line); the old one-line `render_listing` is removed.

## Requirements

1. `:notes`/`:memory`/`:skills` open a scrollable overlay listing **all**
   entries, one per line, with a pinned hint.
2. Esc/q close it; arrows/PageUp/PageDown/Home/End scroll it.
3. A status notice persists until the next key, instead of vanishing after
   1.5 s.
4. New i18n keys exist in both `en` and `sv` (catalogue parity).

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## References

- BR-017, DC-024 (`:undo` picker pattern), DC-050 (i18n)
