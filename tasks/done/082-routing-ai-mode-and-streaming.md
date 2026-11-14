# 082 — Questions reach the AI; AI-mode typing and streaming cost

- **Type**: bugfix (routing, AI-mode input, streaming performance)
- **Phase**: Phase 4
- **Origin**: owner report (2026-11-14): (1) "a question mark in the prompt
  sends the prompt to the terminal instead of the AI … if it's a sentence or a
  question, regardless of parentheses, apostrophes, question marks, etc., it
  should probably be considered a language sentence and sent to the AI";
  (2) "when I type and the AI is active (Ctrl+Space) there are sometimes two
  spaces, the cursor disappears"; (3) "it is STILL laggy, especially when the
  AI is active, at least on macOS".

## Description

Three defects plus a crash found while investigating them:

1. **Routing** (`src/input/intent.rs`): the sentence heuristic disqualified any
   line containing `?`, `!`, `'`, `"`, `(`, `)`, `,` or `.`. When the first word
   was also a command (`who`, `find`, `make`, …), a question ran in the shell.
   An apostrophe also tripped the unterminated-quote stop.
2. **AI-mode editor** (`src/input/editor.rs`): the word wrap dropped trailing
   whitespace, so a typed space rendered nothing and the caret did not move,
   then jumped two cells on the next character. An all-whitespace buffer
   indexed an empty word list and **panicked the main thread**.
3. **Streaming overlay** (`src/ai/markdown.rs`, `src/app.rs`): `overlay_tail`
   scanned the whole answer every frame and fell back to the whole text when
   the visible window had no blank line, so frame time grew with the answer.
   The prompt-capture plausibility compared a cell column with a char count and
   accepted only `== width`/`== width+1`, forcing a redraw loop on prompts with
   wide glyphs or several trailing spaces.

## Acceptance criteria

1. A punctuated sentence/question whose first word is a command routes to the
   assistant; a plain ≥4-word command-shaped run still asks; shell quoting and
   operators still route to the shell; an unterminated quote on a real command
   still asks.
2. Typing a space in AI mode advances the caret exactly one cell; an
   all-whitespace buffer lays out without panicking; internal multiple spaces
   count toward the row width.
3. A streaming answer's per-frame parse cost is bounded regardless of blank
   lines; the committed transcript still parses the full answer.
4. AI-mode prompt capture settles promptly for wide-glyph and trailing-space
   prompts.
5. `cargo test` and `cargo fmt --check` clean; the intent-routing smoke still
   passes.

## Implementation

- `src/input/intent.rs`: `looks_like_a_sentence` compares against shell
  operators only; `is_plain_word` distinguishes boundary quotes (shell) from
  inner apostrophes (prose); `route` checks prose before the quote stop and
  returns `Ai` for punctuated prose, `Ask(Sentence)` otherwise.
- `src/input/editor.rs`: `wrap_rows` preserves trailing whitespace (and lays
  out all-space buffers), measures fit by exact display width; `push_space_rows`
  helper.
- `src/ai/markdown.rs`: `overlay_tail` scans backwards, bounded, and returns
  the window when no blank-line boundary exists.
- `src/app.rs`: `prompt_capture_plausible` uses `editor::char_width` and
  `column >= width`.

## Verification

- `cargo test`: 1249 passed, 0 failed, 3 ignored.
- `cargo fmt --check`: clean.
- `scripts/smoke_intent_routing.py`: 8/8 (with the Open Terminal sidecar
  disabled; the unmodified harness times out on a cold sidecar install before
  the first model call in the isolated temp config, not on routing).
- PTY probe: the AI-mode caret advances one cell per space; an all-spaces
  buffer does not crash.
- `BASHER_TRACE=1`: no frame over 25 ms during a 23 k-char streaming turn with
  a reader that keeps up; key→screen-change p50 ~1 ms (shell) / ~0.5–0.7 ms
  (AI mode).

## References

- DC-068 (punctuated prose), DC-069 (AI-mode editor + bounded overlay),
  DC-044/DC-020 (routing and quote stop), DC-021 (AI-mode editor),
  DC-019/DC-043 (inline overlay streaming cost).
