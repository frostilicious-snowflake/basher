# 093 — A spacey line whose first word is a command asks before it runs

- **Type**: bugfix
- **Phase**: Phase 2 (the intent router)
- **Origin**: owner report — "sometimes a prose sentence might start with
  something that incidentally is a command as well, for example in swedish: 'du
  kan kan läsa README.md åt mig och sammanfatta' is a prose sentence that should
  go the AI, but is misread as the 'du' command. This is a case were heuristics
  should tell basher to double check with the user if it's a command or if it
  should be sent to the AI. A reasoable heuristic is to count the number of
  spaces, don't you agree?"

## Description

DC-068's sentence test is strict on purpose: every token after the first must be
a plain word, so a file name (`README.md` carries a `.`), an absolute path or a
flag disqualifies the line from being a sentence. That is right for
`ls -la /tmp` and wrong for the owner's sentence, which ran in the shell and
died with `du: kan: No such file or directory`.

Acceptance: such a line asks (`y` → the assistant with the whole line, ⏎/`n` →
the shell), and a deliberate command shape never asks.

## Architecture

- `src/input/intent.rs` — `AskReason::Prose` (+ its `ask_line` prompt naming the
  colliding word), `pub struct Context { ai_enabled, after_ai }` replacing
  `route`'s third argument, `PROSE_SPACES`/`PROSE_SPACES_AFTER_AI`/
  `PROSE_SPACES_TRAP`/`PROSE_TRAPS`, `pub fn looks_spacey(line, after_ai)`, and
  `pub fn has_shell_operator(line)` (also used by the non-command branch).
- `src/app.rs` — `App::last_was_ai`, set in `start_turn_inner` and cleared when a
  line reaches the shell (including a declined ask), passed to the router in the
  submit path.
- Decisions: DC-080 (new), extending DC-044 and DC-068.

## Requirements

1. The owner's sentence (and its `man` twin) asks; `y` sends the whole line to
   the assistant, `n`/Enter runs it in the shell.
2. Five spaces always ask; two when the previous line went to the assistant;
   three for a command whose name is an ordinary word.
3. A flag, an absolute/home path, a quote or a shell operator never asks,
   whatever the space count.
4. A line whose first word is unknown but which carries an operator goes to the
   shell (the 127 seam escalates), not to the assistant.
5. With the assistant off, every line is the shell's, exactly as before.

## Implementation plan

1. The pure heuristics + the context argument, with unit tests.
2. The app wiring (`last_was_ai`).
3. The smoke checks (`y` returns the whole line via the echo stub; `n` runs it
   in the shell) — the `y` check fails against the previous build.
4. ADR (DC-080), README, CHANGELOG, version bump `0.6.2` → `0.6.3`, smokes.

## Open questions

- The owner's two-space rule has a documented cost: a real command with three or
  more spaces mid-conversation (`git add a b c d e`) asks. It is asserted in a
  unit test as the accepted trade; lower the threshold or add a "all tokens are
  plain words" escape if it annoys in use.
- Suggested but **not** taken: a verb/pronoun heuristic (unverifiable and
  locale-bound), a "the last token is an existing file" signal (it argues for a
  real command, the opposite direction), and lowering the bar by the *number of
  words* (the sentence test already covers all-plain-word runs).

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-080)
- [x] Task card moved to `tasks/done/`

## References

- DC-080 (this change), DC-044 (route before the shell), DC-068 (the sentence
  test), DC-070 (the line mirror), DC-020 (the quote gate).
- `scripts/smoke_intent_routing.py` (now 11 checks).
