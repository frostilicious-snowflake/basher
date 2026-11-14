# 083 — The line mirror follows the cursor

- **Type**: bugfix
- **Phase**: Phase 3
- **Origin**: owner bug report (screenshot: prose typed at the prompt, then
  `zsh: unknown file attribute:`, no assistant turn)

## Description

Typing prose at the prompt and pressing Enter works — the line is routed to the
assistant. Pressing **any cursor key first** (`Left`/`Right`/`Home`/`End`,
`Ctrl+A`/`Ctrl+B`/`Ctrl+E`/`Ctrl+F`, or even `Delete`) silently breaks it: the
Enter goes to the shell, the prose runs as a command, and the user sees a
cryptic shell error instead of an answer. Acceptance: a line composed with any
of those keys must still be routed exactly like the same line typed with no
cursor movement.

## Architecture

- `src/input/builtins.rs` — `LineWatcher`, the readline mirror. It feeds the
  pre-shell router (DC-044) and the `:`-builtin interception (DC-011).
- `src/input/intent.rs` — `route`, unchanged (a prose first word already goes to
  the assistant; the bug is that the line never arrived).
- `src/ai/seam.rs` — the 127 `command not found` seam. zsh's glob diagnostics
  (`unknown file attribute:`, `no matches found:`) exit 1, so the seam never
  sees them.
- `src/app.rs` — the submit path (~line 2515) consumes
  `watcher.take_submitted_line()`; `None` means no routing, no journal, no
  pending line, and the Enter is forwarded verbatim.
- New ADR: DC-070.

## Requirements

1. A pure cursor move (`Left`/`Right`/`Home`/`End`, `Ctrl+A/B/E/F`) must not
   disarm the mirror, and the mirrored line must match readline's.
2. `Delete` and insertion at the cursor must match readline.
3. Multi-byte characters (Swedish prose) must not be split by the byte cursor.
4. Keys whose semantics differ between bash and zsh (`Ctrl+U`, `Ctrl+W`),
   history recall (`Up`/`Down`), completion (`Tab`), `Esc`, and unmodelled
   chords must keep disarming — a miss, never a false fire.
5. A paste while the cursor is mid-line lands where readline puts it.

## Implementation plan

1. `LineWatcher` gains `cursor: usize` (byte offset) and insert/delete/move
   helpers; `sync` sets the cursor to the end, `observe_paste` inserts at the
   cursor, Enter/disarm reset it.
2. `observe` models the keys of requirement 1–2 (verified against `bind -p` and
   `bindkey`); everything else keeps the conservative disarm.
3. Unit tests: arrow/Home/End/Delete/Ctrl-twin edits still reach Enter, the
   retained keys still disarm, multi-byte edits stay intact.
4. `scripts/smoke_intent_routing.py`: the owner's prose, edited with the arrows,
   must still reach the assistant as the whole line (echo stub).
5. Version bump 0.1.0 → 0.2.0; CHANGELOG + DC-070.

## Open questions

- None. (Extending the 127 seam to zsh's glob diagnostics was considered and
  deliberately not done — see DC-070's alternatives.)

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (DC-070)
- [x] Task card moved to `tasks/done/`

## References

- DC-011 (built-in `:`-commands and the mirror), DC-044/DC-068 (route before the
  shell), DC-070 (this fix), DC-016/DC-032 (the 127 seam).
- `tasks/done/` cards 051 (router), 064 (paste feeds the mirror), 082 (routing).
