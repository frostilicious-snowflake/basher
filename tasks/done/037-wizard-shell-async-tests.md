# 037 — Wizard shell: clear navigation, step indicator, async connection tests

- **Type**: bugfix + UX (owner-reported 2026-11-10: "After setting up the openAI
  endpoint, there's no visual indication that testing is happening and it's
  extremely unclear how to move on to the next windows")
- **Origin**: owner's first launch on a new machine.

## Root causes (verified)

1. **The connection test blocks the UI thread.** `LlmScreen::run_test`
   (`src/wizard/llm.rs:287`) calls `LlmClient::test` synchronously: the screen
   freezes for seconds with no feedback at all.
2. **`Enter` is overloaded.** `on_enter` (`llm.rs:224`) advances on most rows but
   *runs a test* on the Test row and *opens a dropdown* on the Model row. The
   Model fetch on focus (`list_models`) is blocking too (up to 5 s).
3. **No progress context**: no step indicator, no idea how many screens remain.
4. **The footer is one dim line of seven keys** at the very bottom, with no rule
   separating it from the content, and the primary action is not distinguished.
5. **`LlmMode::Native` is offered as a peer mode but means "no AI"**
   (`src/ai/session.rs:22-33`: `Native` ⇒ `AiAvailability::Disabled`) — the screen
   advertises an embedded llama.cpp that does not exist.

## Design (DC-036)

1. **One shell for every wizard screen**: row 0 header (`Basher setup` left,
   `step N of 5` right), a rule under it and above the footer, content rows, then
   one footer line built from a shared helper (primary action first, bright).
2. **`Enter` always means "continue"** on every screen and row — never a side
   effect. `t` runs the connection test, `d` opens the model picker.
3. **Async tests and fetches**: the test/fetch runs on a background thread with a
   generation counter and a result channel drained in `tick()` (the ghost/describe
   pattern already used in the app). A spinner + elapsed seconds render while it
   runs; `animating()` (generalizing `install_in_flight()`) makes the loop repaint
   at ~10 Hz, so the spinner turns with zero idle CPU.
4. **Enter never continues past an unverified instance** (see card 039): on the LLM
   screen a failed/absent endpoint is allowed through with an explicit warn-once
   step, because a valid-but-offline config is legitimate; on the SearXNG connect
   screen Enter instead *disables* web search (owner decision 2026-11-10).
5. **Honest modes**: the LLM screen offers "An OpenAI-compatible endpoint" and
   "No AI"; the dead `Native` placeholder is replaced by card 041 (a real managed
   llama.cpp sidecar). The config value `native` stays valid, but the wizard no
   longer writes it.

## Requirements

1. Every screen renders the header/rule/footer chrome; the footer's primary key is
   consistent and highlighted.
2. `Enter` continues everywhere; `t` tests; keys are documented on every screen.
3. A running test shows a spinner, the target URL, and elapsed time; the result
   renders as a single line (✓ detail / ✗ reason + what to try).
4. The model list fetch is async; failures degrade to the free-text field.
5. No blocking network call may run on the UI thread anywhere in the wizard.
6. `Review` shows the live state of both services and the last test result.

## Implementation plan

1. `src/wizard/mod.rs`: `draw_rule`, `draw_header(f, title, step, of)`,
   `draw_footer(f, &[(key, label)], primary)`; `Wizard::animating()`; the step
   count is a `Screen::step()` method.
2. `src/wizard/llm.rs`: split `on_enter` (advance only) from `on_key` extras (`t`,
   `d`); move `run_test`/`list_models` onto threads behind a small
   `TestState { Idle, Running{started, generation}, Done(TestLine) }` in
   `WizardShared`; render the spinner + result row.
3. Adopt the chrome in `welcome.rs`, `tools.rs`, `prefs.rs`, `review.rs`, `done.rs`.
4. Tests: Enter never has a side effect; `t` starts exactly one test; stale results
   are dropped by generation; the footer text per screen; `Review` states.

## Definition of done

- [x] Code implemented and run end-to-end (974 unit tests; `scripts/smoke_wizard_searxng.py` 13/13)
- [x] All affected tests pass; clippy + fmt clean
- [x] ADR DC-036 written
- [x] CHANGELOG `[Unreleased]` entry
- [x] Card moved to `tasks/done/`

## References

- DC-018 (wizard modal integration), DC-011 (builtin interception), card 039
  (SearXNG connect semantics), card 041 (`native`).
