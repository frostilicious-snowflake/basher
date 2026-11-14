# 088 — Basher selects and copies text itself

- **Type**: feature
- **Phase**: Phase 4 of `plans/086-ai-surfaces-and-terminal-control.md`
- **Origin**: owner report — "Ibland kan man inte markera i basher och kopiera
  text. Ibland kan man det. DEt är flaky. Det borde alltid gå." (and, asked
  which terminal: "Detta ska inte spela någon roll. Det här är inte en
  skräddarsydd app för mig, utan en app som ska lanseras och folk kan ju
  använda vilken terminal de vill.")

## Description

Two mechanisms made selecting text flaky, and both are fixed here:

1. Basher enables the hosting terminal's mouse reporting for the whole session
   (so the wheel, the topbar and app-mode forwarding work) and had **no
   selection of its own**. Selecting was therefore the *terminal's* job, and a
   terminal only selects while its bypass modifier is held — `⌥` on
   Terminal.app/iTerm2, `Shift` on kitty/WezTerm/Ghostty, and tmux has its own.
   "Sometimes I can select" was "sometimes I happened to hold the right
   modifier".
2. The abnormal-exit guard installed SIGINT and SIGTERM only, so a closed
   window, `kill -HUP` or a dropped SSH session could leave the host in raw
   mode with `?1000h` plus the alternate screen — the sticky "I cannot select
   anything any more" state (inside tmux it survives in the pane).

Acceptance: a drag over the grid always selects, releasing always copies, and
nothing about it depends on which terminal runs Basher.

## Architecture

- `src/terminal/state.rs` — the grid's selection is alacritty's own
  `Term::selection` (a public field): `start_selection`/`extend_selection`
  convert a *viewport* point with `viewport_to_point(display_offset, …)`, so a
  selection follows the text when the view scrolls or the grid changes
  (alacritty rotates and clears it); `selection_text` is
  `Term::selection_to_string`.
- `src/terminal/render.rs` — one `renderable_content()` per frame supplies the
  display iterator *and* the selection range; the selected cells get
  `Modifier::REVERSED`. `contains_cell`'s second argument is the *cursor*
  point, not the cell's (that is what leaves a block cursor at a selection
  boundary un-inverted).
- `src/app.rs` — `handle_selection_mouse` (press/drag/release, with
  `selection_dragging`/`selection_moved` so a stray click never copies),
  `copy_selection`, the free `write_clipboard` (the one OSC 52 path, shared
  with `:export clip`), the mouse routing (`MouseRoute::Ignore` for anything
  nothing else wants; `Shift`+drag wins over a mouse-tracking app), the
  `Ctrl+Shift+C` route and the `SIGHUP`/`SIGQUIT` handlers.
- `src/input/builtins.rs` + `src/input/palette.rs` + `locales/*/commands.ftl` —
  the `:copy` built-in and its palette row.
- Decisions: DC-075 (new), amending DC-022 (mouse routing) and DC-047 (app mode
  owns the mouse).

## Requirements

1. A plain drag over the grid selects; the cells highlight like a real terminal.
2. Releasing copies to the host clipboard via OSC 52 (no `pbcopy`; works over
   SSH); a stray click copies nothing.
3. Over an app that tracks the mouse, a plain drag stays the app's and
   `Shift`+drag is Basher's — the same escape hatch `Shift`+wheel has.
4. `:copy` and `Ctrl+Shift+C` re-copy the selection (it can be dropped by a
   later click or a scroll); the palette lists `:copy`.
5. In app mode nothing changes about keys (DC-047); the drag is the mouse path.
6. SIGHUP and SIGQUIT restore the terminal (cursor, colors, mouse capture,
   alternate screen, termios) before exiting.

## Implementation plan

1. E2E first: `scripts/smoke_selection.py` (real SGR mouse reports, pyte for the
   screen, `Session.raw` for the OSC 52 payload) — 8 of 10 checks fail against
   the previous build.
2. `TerminalState` selection methods; the renderer highlight.
3. The app's mouse selection, the copy path, `:copy` + `Ctrl+Shift+C`.
4. The signal guards.
5. ADR (DC-075), README, CHANGELOG, version bump `0.3.0` → `0.4.0`, smokes.

## Open questions

- None outstanding. Phase 5 (selection inside the panel/overlay transcripts,
  which are Basher-drawn strings rather than grid cells) is the follow-up.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-075)
- [x] Task card moved to `tasks/done/`

## References

- DC-075 (this change), DC-022 (mouse routing), DC-047 (app mode owns the
  mouse), DC-019 (the transcript in the grid).
- `scripts/smoke_selection.py`, `plans/086-ai-surfaces-and-terminal-control.md`
  (phases 1-5).
