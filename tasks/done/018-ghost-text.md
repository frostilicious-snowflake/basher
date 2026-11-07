# 018 — Ghost-text NL→command in the shell prompt

- **Type**: feature (research pick #1 — "the demo that sells basher", effort M)
- **Phase**: after the quick wins; hero feature
- **Context**: the market's most-praised pattern (Fig/Cursor-Tab/fzf lineage), but no
  AI terminal delivers it *inside the real prompt* — they replaced the prompt. Basher
  can: the line editor machinery already exists (AI-mode), and the shell prompt is
  mirrored.

## Requirements

1. In **shell mode** (not AI-mode), when the typed line looks like natural language
   (no leading command word, or after a debounce), basher makes a small async model
   call: "translate to a single shell command". After ~0.5 s a **dim ghost suffix**
   appears after the cursor showing the suggested command (or the remaining suffix
   when it extends the typed text).
2. `Tab`/`→` at end-of-line accepts (buffer becomes the suggestion, ghost clears);
   any other key dismisses it; a new keystroke cancels the in-flight request
   (debounce ~300-400 ms, min input length ~4 chars). While pending, a tiny spinner
   glyph can sit at the row end.
3. The Enter key must never submit a ghost — only the actual buffer. If the user
   hits Enter before accepting, the typed line runs as-is (existing quote/404
   machinery still applies).
4. Keep it cheap: only when AI is enabled; cache the last suggestion per buffer
   prefix; abort on toggle/turn start. No suggestions while a turn runs.
5. The ghost is display-only — it must never leak into the PTY (bytes to the shell
   remain exactly the user's typed text until acceptance inserts real bytes).
6. Tests: trigger heuristics (command word vs NL), debounce/cancel semantics,
   suffix vs full rendering, acceptance byte insertion, dismissal, PTY-inertness.
   E2E: type a phrase, see ghost, Tab, command runs.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## Files

`src/input/mod.rs` (trigger + ghost state), `src/app.rs` (async suggestion, render
in the mirror row), `src/llm/` (small call), E2E driver.
