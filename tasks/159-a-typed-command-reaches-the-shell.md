# 159 — A typed command reaches the shell: the prompt anchor must work on any prompt, and `Tab` must stay the shell's

- **Type**: bugfix (routing/trust)
- **Phase**: Phase 3 — routing/trust (the same class as cards 107 / 128 / 129 / 155; `DC-092`)
- **Severity**: `S2` — a command the user typed is *offered to the assistant* (or
  gated) instead of reaching the shell, and a keystroke the documentation calls
  the shell's completion is swallowed
- **Origin**: `BR-029` (2026-11-25, the owner relaying a session from another
  user — macOS, zsh) and `BR-030` (found while triaging it). Both rows are
  deleted from `BUG_REPORTS.md` in this commit.

## Description

Two defects, one promise: **a line the user typed as a command must reach the
shell, and a key the user pressed for the shell must reach the shell.**

### 1. The stale-line read cannot anchor a zsh prompt

`Tab` (and `↑`/`↓`, a yank, `Ctrl+R`) is a key the line mirror cannot model, so
the mirror degrades to `Stale`. On the next `Enter` the line is read back off the
grid (`recover_line_from_grid`, `src/app/recovery.rs`), and that read needs a
**prompt anchor**. There are two, and on the reporting user's machine neither
can work:

| Anchor | How it works | Why it fails there |
|---|---|---|
| the **settled prompt** — `App::ai_prompt`, the primary | the cursor row's text, observed with `PromptCapture` (`observe` / `settling` / `pause`) and promoted only on two identical draws with the cursor at the row's end | it is captured **only in AI mode**: `compose_ai_row_view` (`src/app/draw.rs`) returns early (`prompt_capture.pause()`) unless `self.ai_mode`, and `ai_mode` is **off by default** (`Ctrl+Space` toggles it) — so in the default mode `App::ai_prompt` is `""` |
| the **marker fallback** — `prompt_prefix_len` | the nearest row at or above the cursor carrying `$`, `%`, `>` or `#` | the prompt is `✔ ~/Documents/basher (main) ❯ ` (zsh: `vcs_info`, `%3~`, `❯`) — it carries **none** of them, so the fallback matches *never*, not wrongly |

The read therefore fails *always*, and the `Unsure` gate fires:

> the line could not be read back from the terminal — it may be incomplete: send
> it to the assistant, or run it in the shell? `[y = assistant · ⏎/n = shell]`
> (`locales/*/app.ftl`, `intent-the-line-could-not-be-read-back`)

`y` hands an ordinary command to the assistant. **That one gate is the whole of
`BR-029`**: "Tab to complete commands doesn't always work" (the `Tab` is what
made the line stale, and the gate is what the user sees next) and "obvious
commands aren't understood as commands" (a command they meant for the shell is
offered to the model). `cat` and `rm` are on `PATH`, so the *exact* mirror would
have sent them to the shell; the stale path is the only way they reach the
model.

Why no test caught it: every E2E shell uses a marker prompt —
`PS1='PROMPT> '` (`scripts/smoke_ai_output.py::make_clean_shell`) and
`PROMPT='PROMPT> '` (`scripts/smoke_zsh.py::make_zsh_rc`) — so the whole suite
exercises the one branch that works. A `❯`/`➜`/`λ` prompt is untested.

### 2. A ready ghost suggestion accepts `Tab`

`ghost_key_action` (`src/app/input.rs`) accepts a **ready** suggestion on `Tab`
as well as `→`, and the key chain in `src/app.rs` calls it **before** the key can
reach the shell (search `app.ghost_key_action(&key)`; the arm above
`app.watcher.observe(&key)`). `ui.ghost` is on by default
(`src/config/mod.rs::ghost_default`), so while a suggestion is ready the user's
`Tab` never completes — the *suggestion's* bytes are inserted instead (its
`take_accept` line, written to the PTY). The ghost is ready exactly when the
first token is not a known command and the line is `GHOST_MIN_LEN` (4)
characters or more — the same class of line as (1), which is why the two defects
present together.

The file contradicts itself: `ghost_key_action`'s own doc comment and the
`ui.ghost`-off path both promise "`Tab` stays the shell's completion", and so do
`README.md` (§ the ghost-text bullet and the key table) and `src/config/mod.rs`.

### Not in scope

- **The router's command set** — `std::env::var("PATH")`
  (`src/app.rs`, `ghost::path_executable_names`) plus the rc-file aliases
  (`src/input/shell_defs.rs`), and therefore the *exact*-mirror decision for a
  command the process `PATH` does not have: **cards 095 / 113**. Do not grow the
  lists here.
- **The marker fallback's own truncation bug** (a `$`/`%` sequence *inside* a
  wrapped typed line mis-anchoring the read): **card 129**. This card makes the
  fallback the *rare* path; it does not replace 129, whose hardening still
  applies.

## Acceptance criteria

1. On a shell whose prompt carries **no** `$`, `%`, `>` or `#` (zsh's `❯`, a
   `➜`, a `λ`, a plain `name ` prompt), a line completed with `Tab` still runs in
   the shell on `Enter`: the `Unsure` gate does not fire and the line is not
   offered to the assistant.
2. With the ghost on and a suggestion ready, `Tab` is forwarded to the shell (the
   completion runs), and `→` accepts the suggestion.
3. Nothing regresses: the `Exact` fast path is untouched; a marker prompt
   (`$ `) still recovers the line; the `Unsure` gate still withholds a line that
   cannot be read (**never** forwards blind); the `:`-builtin intercept and the
   ↑/↓ recall are unaffected.

## Architecture

- `src/app/draw.rs` — `compose_ai_row_view` (the capture: the early return, then
  `grid_cursor_row` → `strip_ansi_text` → `prompt_capture.observe` →
  `self.ai_prompt = self.prompt_capture.settled.clone()`). This is the code to
  **split**: the capture moves out; the row keeps only the AI rendering.
- `src/app.rs` — `App::ai_prompt` / `prompt_capture` / `ai_prompt_frozen_until`
  fields; `App::grid_cursor_row` (the cursor row's text, left to right,
  wide-spacer cells skipped); `App::recover_prompt_line` →
  `recover_line_from_grid(&mut self.state, &self.ai_prompt)`; the `Stale` `Enter`
  branch (the `Confidence::Exact` fast path, the recovery, the empty-recovery
  `None` arm that raises `Unsure`); `app.dirty = app.prompt_capture.settling()`;
  the tty-ownership block (`shell_foreground`, `watcher.rearm_at_prompt()`,
  `watcher.disarm()`); the key chain with the `ghost_key_action` arm; the
  `PromptCapture` tests and the anchor tests.
- `src/app/recovery.rs` — `PromptCapture` (`observe` / `settling` / `pause`),
  `prompt_capture_plausible` (`column >= width` — the guard that keeps a stale
  cell *beyond* the cursor out), `recover_line_from_grid` (the settled anchor
  loop, then the fallback loop), `prompt_prefix_len`.
- `src/app/input.rs` — `ghost_key_action` and `GhostKeyAction`.
- `src/input/ghost.rs` — `should_request` (the trigger), `SHELL_BUILTINS`,
  `allowed`, `take_accept`.
- Sibling cards: **107 / DC-092** (the confidence model and the grid read),
  **128** (the gate must show the line it will send), **129** (the fallback
  anchor), **138** (a `:`-line survives a stale mirror), **155** (the
  empty-read burst race — that card may add a bounded *retry* on this same path;
  land them without fighting over the same arm), **157** (the `ui.ghost` switch).

## Requirements

1. **Capture the prompt in every mode.** Extract the `compose_ai_row_view`
   capture into a method on `App` (e.g. `capture_prompt_row`) and call it **once
   per draw**, before the AI row is composed.
   - The capture is *due* exactly when the shell is at its prompt with nothing
     typed: `self.watcher.armed() && self.watcher.line().is_empty()` — the app
     already tracks tty ownership (`shell_foreground` is `shell_owns`, with
     `rearm_at_prompt` / `disarm` on the two edges), and `watcher.line()` *is*
     the typed text. Everywhere else, `pause()` (which keeps the last settled
     prompt and drops an unconfirmed candidate).
   - Keep the existing guards unchanged: the two-identical-draws rule, the
     `prompt_capture_plausible` (`column >= width`) rule, and the post-commit
     freeze (`ai_prompt_frozen_until` / `PROMPT_FREEZE`). They are what make the
     capture safe when the shell's own erase left old cells on the row.
   - Do **not** try to trim the captured row down to a marker: if the shell
     printed its prompt mid-row (a command whose output did not end in a newline)
     the settled text is longer than the prompt, the `starts_with` anchor simply
     never matches, and the fallback decides. A *miss* is the designed outcome;
     a *guess* is the bug.
   - `ai_prompt` is no longer AI-only: rename it (e.g. `settled_prompt`) or say
     so in its doc comment. `grid_cursor_row`'s doc comment ("used to capture the
     shell's prompt while AI mode is on") must stop saying that.
2. **`Tab` belongs to the shell.** In `ghost_key_action`, drop `KeyCode::Tab`
   from the accept arm (keep `KeyCode::Right`, keep `Esc`'s dismiss, keep the
   `cursor_at_end` + `armed` guards). Then update every promise of the old
   behaviour: the `ghost_key_action` doc comment, `src/config/mod.rs`'s
   `ui.ghost` doc, `README.md` (the ghost bullet and the key table),
   `locales/{en,sv}/settings.ftl` if the Ghost row's hint names `Tab`, and the
   unit tests that assert the accept keys.
3. **Small, same-decision addition — the ghost must not fire on a path-shaped
   line.** `should_request` (`src/input/ghost.rs`) already refuses a first token
   that is a known command or a shell builtin, but `./deploy.sh`, `~/bin/x` and
   `/usr/local/bin/x` are *not* in that set, so the ghost suggests a translation
   for a line the router already routes to the shell
   (`intent::looks_like_a_path`). Add that check (a one-line predicate + a test);
   it is the same decision as (2) — do not let the "is this a command?" answer
   disagree between the router, the ghost and the anchor. *Say so in the session
   summary if you disagree and drop it.*
4. **Record the decision.** A new `DC-112` (DECISIONS.md is append-only): *the
   prompt anchor is the **captured** prompt row, in every mode; the marker list
   is a fallback and never the primary, and it must never truncate* — and, in the
   same entry or a second one, *`Tab` is the shell's completion; a ghost
   suggestion is accepted with `→` and dismissed with `Esc`.* If the capture's
   contract change is folded into `DC-092` instead, it must be a new DC that
   supersedes the "AI-mode capture" wording, not a silent edit.
5. **One bump, `z`** (`0.27.0` → `0.27.1`, a bugfix), plus the `CHANGELOG.md`
   `[Unreleased]` bullet naming `BR-029`/`BR-030`.

## Tests (required)

- **Unit — the anchor.** A test that feeds a zsh row
  (`✔ ~/Documents/basher (main) ❯ ls -la`) and recovers `ls -la` through the
  **settled** prompt, and a companion asserting that with an empty settled prompt
  and no marker the read reports `anchor_found == false` (the gate, never a
  guess). Keep the existing `$`/`PROMPT>` tests green — they are the marker
  path.
- **Unit — the capture predicate.** The due-ness rule should be a pure function
  (e.g. `fn prompt_capture_due(armed: bool, line_is_empty: bool) -> bool`) so it
  is testable without a terminal, alongside the existing `PromptCapture` tests.
- **Unit — the ghost.** `Tab` produces no `GhostKeyAction`; `→` (with
  `cursor_at_end` and an armed mirror) still accepts; `should_request("./scr")`
  is `false` while `should_request("what is the thing")` stays `true`.
- **E2E — the regression that was missing.** `scripts/smoke_zsh.py` is the right
  home: its `make_zsh_rc` should use a prompt with **no** marker (`❯ ` is both
  more zsh-like and the point), with `prompt_ready()` and the `PROMPT> pwd`
  assertion updated to match; then a case that types a line with a `Tab` inside
  it (`ech<Tab>o HELLO`), presses `Enter`, and asserts that the shell ran it
  (`HELLO` on the screen) and that the `could not be read back` line never
  appeared. Without this case the suite stays blind, which is exactly how
  `BR-029` shipped.
- **E2E — the ghost's `Tab`.** The stub-LLM harness
  (`scripts/smoke_ai_output.py`'s `Session`, as `smoke_intent_routing.py` uses
  it) has a model to give a suggestion: type a prose line, wait for the ready
  ghost, press `Tab`, `Enter`, and assert that the *suggestion* never reached the
  shell. Seed the stub's queue so its ghost call and its turn call are both
  answered (the queue feeds both — check `StubServer`'s order rather than
  assuming).

## Implementation plan

1. **Reproduce first.** With a `❯` prompt, confirm the gate in the running app
   (`BASHER_TRACE=1` shows `mirror: Enter at Stale confidence (N mirrored
   chars)` then `mirror: grid anchor …, recovered 0 chars`). Write the observed
   trace into this card before changing any code.
2. `src/app/recovery.rs`: add the pure due-ness predicate (if the capture lives
   in the app) and the zsh-prompt recovery tests; run `cargo test` — they must
   fail exactly as described (the recovery test with the settled prompt should
   pass already; the *capture* is the missing half).
3. `src/app/draw.rs` + `src/app.rs`: extract `capture_prompt_row`, call it once
   per draw under the new predicate in **every** mode, and keep the AI row
   reading the settled text. Verify the AI mode is unchanged (its own tests) and
   that the default mode now settles a prompt (a trace line, or a test).
4. `src/app/input.rs`: drop `Tab` from the accept arm; update its doc comment
   and every other promise of the old behaviour (requirement 2); update the unit
   tests.
5. `src/input/ghost.rs`: the `looks_like_a_path` predicate in `should_request`
   (+ tests).
6. `scripts/smoke_zsh.py` (the marker-free prompt + the `Tab` case) and the
   ghost `Tab` case in the stub harness. Run the touched harnesses plus
   `smoke_intent_routing.py`, `smoke_human_lane.py`, `smoke_mobile_ux.py`,
   `smoke_go_mode.py`, `smoke_persistent_conv.py`, `smoke_quit.py` (they use the
   ghost).
7. `DECISIONS.md` (`DC-112`), `CHANGELOG.md` (`[Unreleased]`, first bullet,
   naming `BR-029`/`BR-030`), `Cargo.toml` + `Cargo.lock` (`0.27.1`), the card
   to `tasks/done/`, a clean tree.

## Open questions

- After the capture is not AI-only, should the AI row keep its own *separate*
  capture (the shell receives no input there, so the row is clean by
  construction) or read the one capture? Default: one capture, one owner — the
  AI row is a *reader* of `settled_prompt`. A second capture would be a second
  place for the two to disagree.
- Is one observation window enough in the default mode? The default mode redraws
  on shell output and on `settling()`, so the two-draw rule should settle on the
  next frame; if the first draw lands mid-redraw the candidate resets and the
  next frame promotes it. Card **155** owns any *deadline* work on this path —
  do not add a timer here.
- Does `→` alone feel discoverable? If not, a *separate* decision can add a
  chord (DC-078's `Chord` policy) — but not `Tab`: a completion the user asked
  for must never be replaced by a suggestion they did not.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`
- [ ] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `BR-029`, `BR-030` (deleted from `BUG_REPORTS.md` when this card was written)
- Cards 107, 128, 129, 138, 155, 157; `DECISIONS.md` DC-078, DC-080, DC-092
- `src/app/recovery.rs`, `src/app/draw.rs`, `src/app/input.rs`,
  `src/input/ghost.rs`, `src/input/builtins.rs`, `scripts/smoke_zsh.py`,
  `scripts/smoke_ai_output.py`
