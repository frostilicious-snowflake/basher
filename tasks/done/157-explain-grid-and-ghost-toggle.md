# 157 — `Ctrl+X` reads the grid, and ghost text gets a switch

- **Type**: bugfix + feature
- **Phase**: Phase 4
- **Origin**: owner report (BR-023) + an explicit request in the same message:
  "Om det här har med ghost commands att göra, så måste man kunna stänga av
  ghost commands från settings. Fixa det också (oavsett om du hittar ett fix
  eller inte på den faktiska buggen)."

## Description

The owner typed `sudo lsof -nP …`, deleted `sudo` before pressing Enter (so the
shell ran `lsof -nP …`), then pressed `Ctrl+X`. Basher's answer said the command
was `ssudo lsof …` — the text the owner *deleted*, mangled. Two things are
wrong:

1. `Ctrl+X` / `:explain` attached the wrong command to the turn.
2. There was no way to turn the ghost-text suggestion off.

Fix (1) by reading the **grid** instead of a byte-stream capture, and make (2) a
config switch with a settings row.

## Architecture

- The explain block was `src/ai/capture.rs`'s `OutputCapture`: a byte stream fed
  from the same display tap as the grid, split on `\n`/`\r`, ANSI escapes
  stripped. The strip keeps raw C0 bytes (a backspace), and it cannot represent
  cursor movement — so the shell's line editing mangles the line.
- The grid (`crate::ai::screen::snapshot`, `src/ai/screen.rs`) holds what the
  terminal actually resolved: the final command and its output, no artifacts.
  It is already the source for the side panel (task 058, DC-048), which
  explicitly rejected the byte-stream capture for the same reason. See DC-108.
- Ghost text's guards live in `src/input/ghost.rs::allowed`; the config switch
  is `ui.ghost` (DC-050 parity: a `:settings` row, `src/settings/layout.rs`'s
  `RowAction::ToggleGhost`).

## Requirements

1. `:explain` / `Ctrl+X` describes the command that actually ran (the final grid
   line), never a deleted or edited fragment.
2. The byte-stream `OutputCapture` is gone (no dead code).
3. `ui.ghost` (default `true`) turns the suggestion off: no request, no paint,
   no acceptance; `Tab`/`→` stay the shell's.
4. A **Ghost text** row in `:settings` → **AI** (only while the assistant is on),
   with `ui.ghost` in the DC-050 parity list.

## Implementation plan

1. `git mv src/ai/capture.rs src/ai/explain.rs`; keep only `format_explain_input`
   and its tests; `ai/mod.rs` names the new module.
2. `App::explain_last_output` reads `ai::screen::snapshot(self.state.term())`.
3. Remove the `capture` field, its initialisation, the two `feed` calls, and the
   `OutputCapture` import; update the explain test to build a `TerminalState`.
4. `ui.ghost` in `config/mod.rs` (`ghost_default`), threaded through
   `ghost::allowed` and `App::ghost_key_action`.
5. The settings row + the two toggle handlers + the locale keys (en/sv).

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-108)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean

## References

- BR-023, DC-108, DC-048 (the panel's grid snapshot), DC-050 (settings parity),
  task 017 (the original explain turn), task 018 (ghost text), task 058.
