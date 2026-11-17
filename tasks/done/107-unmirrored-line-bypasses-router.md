# 107 — A prose line can reach bash without ever being routed

- **Type**: bugfix (routing; the same class as DC-070)
- **Phase**: Phase 3 — routing/trust.
- **Status**: **Done (0.15.2).**
- **Origin**: owner, live — *"When writing a prompt that had open and close
  parenthesis - that is `(` and `)` - it was interpreted as a command although
  it was a long prose sentence. This shouldn't happen."*

## Description

The owner typed a long prose sentence at the shell prompt and bash tried to run
it:

```
can you search online fo the three most popular powered-up shell (terminal emulators) and show me a table of features and comparisons?
```

Bash answered `syntax error near unexpected token '('`, which reads as "the
parentheses turned my sentence into a command". The parentheses are not the
cause — and neither is the router: `intent::route` returns `Ai` for that exact
line (the first word is not a command, and no shell-operator character is
present). The line simply never reached the router.

The mirror is the cause. `LineWatcher` disarms on **any** key it cannot model
(Tab, Up/Down, `Ctrl+U/W/K`, Esc, an `Alt` chord, any non-character key) and
stays disarmed for the rest of the line. On Enter, `take_submitted_line()`
therefore returns `None`, and the app's shell path forwards the Enter to the
PTY with **no routing, no journal entry, no `push_shell_log`, no prompt accent
and no `last_exit` reset**. Bash then gets the prose, fails on `(`, and exits 2
— not the 127 the `command not found` seam watches — so the safety net that
would have offered the line to the assistant never fires (the same gap DC-070
found for zsh's glob qualifier).

The forensics are unambiguous: `~/.bash_history` line 267 holds the sentence,
while `~/.config/basher/journal/commands.jsonl` for that session
(`basher-1484249`: `clear`, then `exit` twelve hours later) has no entry for
it. The line ran in the shell and Basher never knew it existed.

A second hole of the same family: keys typed during the splash are collected
as **raw bytes** (`typeahead`, `src/splash/mod.rs` 239-262, `src/main.rs` 157)
and written straight to the PTY at startup (`src/app.rs` 2101-2103). Those
bytes are never mirrored, so the first line typed quickly after launch is
unrouted for exactly the same reason.

## Architecture

- **The mirror** — `src/input/builtins.rs`, `LineWatcher`: char insert with a
  byte cursor, cursor movement, Enter. The wildcard arm clears the line and
  sets `armed = false`; the comment says why ("we cannot track what readline
  did with it"). Disarm is the whole bug: it is sticky and silent.
- **The Enter path** — `src/app.rs` 2790-2900: routing, `push_shell_log`, the
  journal snapshot and `record_human` all live inside
  `if let Some(line) = take_submitted_line()`. `None` ⇒ plain forward.
- **The 127 seam** — `on_command_not_found` (`src/app.rs` ~5190) only reacts to
  `command not found` + exit 127, so a syntax error (exit 2) is invisible to
  it. DC-070 explicitly refused to widen the seam to shell diagnostics; this
  card keeps that refusal and fixes the mirror instead.
- **Splash typeahead** — `src/splash/mod.rs` collects `Vec<u8>`
  (`collect_event`: chars, arrows, paste, `Ctrl+C`), `src/main.rs` passes it to
  `app::run`, `run_inner` writes it. A `Vec<u8>` cannot be fed to the mirror —
  it must become key events (plus paste text) to be replayed.
- **The grid can recover the truth**: `TerminalState` (`src/terminal/state.rs`)
  owns a real alacritty `Term` with 10 000 lines of scrollback and the cursor
  position, and `App::snapshot_grid` (`src/app.rs` 4193) already reads rows out
  of it. The prompt row (after the shell's prompt string) is the line bash is
  about to execute — the only ground truth available at Enter.
- **Prompt text** is known to Basher (it is rendered into the grid from the
  same bytes), so "row minus prompt" is derivable; wrapped lines need the rows
  between the prompt anchor and the cursor.

## Requirements

1. **Model the keys whose semantics are defined** instead of disarming on them:
   `Ctrl+U` (kill to line start), `Ctrl+W` (delete word before the cursor),
   `Ctrl+K` (kill to end), `Alt+B`/`Alt+F` (word motion), `Alt+D` (kill word),
   `Ctrl+H` (backspace), `Ctrl+Y`? (yank — **not** modelled: content unknown,
   degrades). Emacs line editing is the default in both bash and zsh; a shell
   in vi mode (`set -o vi`) is a documented residual (miss, never false fire).
2. **Disarm becomes degrade**: a key that rewrites the line unpredictably
   (Tab completion, Up/Down history recall, `Ctrl+R`, yank) sets a
   `Confidence::Stale` flag and **keeps** the best-known text rather than
   wiping it. `Confidence::Exact` stays the normal state. The mirror must
   never go back to "armed but empty" as if nothing was typed.
3. **Enter is never silently forwarded when the mirror is unsure.** If
   `Stale` or empty while characters were seen, the line is resolved before
   routing:
   - first choice: read it from the grid — the rows from the prompt anchor to
     the cursor, prompt prefix stripped, joined in wrap order (only when the
     shell owns the tty and no turn/choice owns the keyboard);
   - fallback when the grid cannot be trusted: raise the existing ask gate
     (DC-080, `[y = assistant · ⏎/n = shell]`) with the best-known text, and
     say it may be incomplete.
4. **Unattributed shell lines are recorded.** If a line reaches the shell with
   no mirrored text at all, journal an explicit unmirrored entry (text from the
   grid when available, otherwise a marker) and emit a `trace` line. The next
   incident must be diagnosable from the journal alone: *a line ran and Basher
   did not see it* is a fact worth recording, not silence.
5. **Splash typeahead is mirrored.** The splash collects key events (and paste
   text) in addition to (or instead of) bytes; `run_inner` feeds each one
   through `LineWatcher` before writing the bytes, so the first quick line is
   routed exactly like any other.
6. **One test for the exact regression**: type the owner's sentence, press Tab
   in the middle, type the rest, Enter → the line is offered to the assistant
   (no PTY write of the sentence). The same test with Up-arrow recall must go
   to the shell (a recalled command is a command), proving the two `Stale`
   cases differ.
7. **The password rule is untouched** (DC-083): while a foreground program owns
   the tty there is no mirror, no grid read and no routing; keys are the
   program's.
8. **No new config.** This is a correctness fix; DC-050 is untouched.
9. **Trace coverage**: `BASHER_TRACE=1` logs the mirror's confidence at Enter,
   the resolved line, the route chosen and whether a grid read was used, so a
   future report is one log away. Key *contents* are user prose — log
   confidence and route, not the text (the journal already holds the text when
   it is attributable).

## Implementation plan

1. `LineWatcher`: replace the boolean `armed` with `Armed`/`Disarmed` plus a
   `Confidence` for the armed case; implement the key models in requirement 1;
   Tab/history/`Ctrl+R`/yank set `Stale` and keep text. Unit tests per key
   against the readline semantics (kill-to-start, kill-word, kill-to-end).
2. `App` Enter path: when `take_submitted_line()` yields a line, behave as
   today. Add the "no line but the mirror saw something" branch: grid read via
   `TerminalState` (a `fn prompt_row_text(&self) -> Option<String>` next to the
   existing snapshot helpers), then route; if the grid read fails, the ask
   gate; if nothing at all, the unmirrored journal entry + trace and forward.
3. Grid read: anchor on the shell prompt (the last prompt Basher rendered),
   walk to the cursor row, strip the prompt on the first row, join wraps. Test
   with a 200-column line at 80 columns, and with a coloured prompt.
4. Splash: change the typeahead collection to key events + paste, replay
   through the watcher at `run_inner`, keep the byte write so behaviour is
   byte-identical. Test: splash-type a prose line with `(`, Enter → assistant.
5. Journal: an `unmirrored` record type (or a flag on the existing record) and
   the `:journal` rendering; no change to the human/AI entries.
6. Tests: the two Enter cases (Tab-stale prose → assistant; Up-arrow recall →
   shell), grid resolution (wrapped, coloured prompt), splash replay,
   `Ctrl+U/W/K` modelling, and a regression test that fails on the current
   build with the owner's exact sentence.
7. PTY smoke: reuse the stub-LLM harness, type the sentence with an injected
   `Tab`, assert the assistant receives it and bash's history does not get it.
8. Version bump (bugfix: `0.14.x` → `0.14.x+1`) unless it ships with a card
   that bumps `y`; CHANGELOG under Fixed; a DC entry only if the confidence
   model is adopted as a binding rule (recommended, as the successor to
   DC-070's partial fix).

## Open questions

- Is the grid read acceptable as a routing input, or is it "too clever"? The
  alternative is the ask gate on every stale line, which is honest but noisy.
  Recommendation: grid read, gate as fallback, and both are tested.
- Should a line recovered from the grid be *journaled as human input*? It ran
  in the shell, so yes — but mark it `recovered` so the snapshot provenance is
  honest.
- Bash's `stty -a` can tell vi from emacs mode; is it worth one `stty` read at
  session start to model vi keys too, or is vi mode a documented residual?
  Recommendation: residual now, a card later if the owner ever uses it.

## Definition of done

- [ ] Code written and run (the owner's sentence with a Tab in the middle goes
      to the assistant, not to bash)
- [ ] All affected tests pass; the regression test fails on the previous build
- [ ] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [ ] CONVENTIONS.md rules respected; DC-083's password rule verified by the
      existing foreground tests
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (bugfix, or the feature digit if shipped with one)
- [ ] ADR: the confidence model and the grid-read fallback (successor to
      DC-070's rejected seam widening)
- [ ] Task card moved to `tasks/done/`

## References

- DC-070 (prose with parentheses failed because the mirror disarmed; the exact
  ancestor of this bug), DC-068 (prose signals), DC-080 (the ask gate this
  reuses), DC-083 (foreground passthrough — the rule that must not regress),
  DC-044 (route before the shell), DC-020/DC-032 (the 127 seam).
- `src/input/builtins.rs` (`LineWatcher`), `src/app.rs` (the shell path
  2790-2900, `on_command_not_found` ~5190, `snapshot_grid` 4193),
  `src/terminal/state.rs` (the grid), `src/splash/mod.rs`
  (`collect_event`/typeahead), `src/main.rs` (157-235), `src/input/intent.rs`
  (the router, unchanged).
- Cards 105-106 (same session's other reports), 108 (the y-flood — the other
  half of "input went to the wrong place").

## Landed

- **Status**: **Done (0.15.2).**
- **What landed**: the sticky `armed: bool` + `line.clear()` disarm is gone.
  `LineWatcher` now carries a `Confidence` (`Exact` | `Stale`; `None` =
  disarmed): an unmodelled key degrades to `Stale` and **keeps** the line and
  cursor; the readline edits `Ctrl+U`/`Ctrl+K`/`Ctrl+W`/`Ctrl+H` and
  `Alt+B`/`Alt+F`/`Alt+D` are modelled and stay `Exact`; Enter records a public
  `Submission { line, confidence }` (empty → none, built-in Enter still
  swallowed, and a built-in is intercepted only from `Exact`).
- **Grid reconciliation**: `recover_line_from_grid` (`src/app.rs`) reads the
  typed line off `TerminalState` at a **`Stale` Enter only** — rows from the
  prompt anchor to the cursor, joined in wrap order, prompt stripped, taken up
  to the cursor (wrap-pending handled). The anchor is the settled `ai_prompt`,
  else the nearest row above the cursor with a `$`/`%`/`>`/`#` marker. An
  unreadable line opens DC-080's gate with the new `AskReason::Unsure`; it is
  **never** forwarded blind. A recovered line routes normally and is
  journaled/`push_shell_log`-ed exactly as an `Exact` line.
- **Splash**: `splash::run` returns `Vec<SplashInput>` (`Key(KeyEvent)` /
  `Paste(String)`); `run_inner` replays each through the mirror and writes its
  bytes **except a submitting Enter**, which is withheld so the line stays live
  at the prompt.
- **`disarm()` untouched** (DC-083 password rule, app mode): it still discards
  the line and never submits.
- **Trace**: confidence at Enter, anchor found/not, fallback, recovered length
  (never the text).
- **Verification**: `cargo test` **1400 passed / 0 failed / 3 ignored** (16
  new); `cargo fmt --check` clean; `cargo build --release` clean.
- **Deviations**: requirement 4 (an explicit *unmirrored* journal record) was
  superseded by the orchestrator's design — the ambiguous case now asks, so
  nothing reaches the shell unmirrored and unrouted. Residuals: a shell in vi
  mode is not modelled; a `$ `/`% ` inside the typed text of a wrapped
  continuation row could mis-anchor the prompt-character fallback (the settled
  `ai_prompt` path avoids it, and the ask gate catches an empty result).
- **ADR**: DC-092 (the confidence model; the grid read only at Enter; why the
  splash Enter is withheld).
