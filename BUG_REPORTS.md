# Bug Reports — the inbox

This file is where a bug lives between "the owner noticed something" and "a
task card exists". It is an **inbox, not a ledger**: a row is deleted the
moment it is triaged, and the card — or the fix, or the rejection — is the
record that survives. `git log -- BUG_REPORTS.md` is the history.

## How to use it

**Capturing (anyone, any time).** The owner does not have to reproduce,
diagnose or phrase anything; a sentence is enough:

> Owner: "the panel eats my last line" → the agent appends a row below.

An agent that hears "X doesn't work", "this looks wrong", "that used to be
faster" adds a row **immediately, before investigating**. Capture is cheap;
losing the observation is not. Take the next free `BR-NNN` (numbers are never
reused) and append at the end of **Open reports**.

A row needs two things to be useful:

1. **What was seen** — in the owner's words, if possible.
2. **Where or how to see it again** — a command, a key sequence, a screen, or
   `not known yet` if that is the truth.

Diagnosis is welcome but optional. Guessing the root cause in the row is a
trap: the next reader will believe it.

**Triaging (an agent, when asked, or at the start of a session).**

1. Read the open reports top-down. Reproduce the cheap ones first.
2. Decide exactly one outcome:
   - **A card** — write `tasks/NNN-<slug>.md`, cite `BR-NNN` in the card's
     **Origin**, and **delete the row** in the same commit.
   - **A one-line fix** — fix it, note it in `CHANGELOG.md`, **delete the
     row**, and name `BR-NNN` in the commit message.
   - **Not a bug** — delete the row and say why in the commit message, in one
     line (`BR-004 not a bug: the shell echoed the prompt, nothing was lost`).
   - **Needs information** — set `Status: needs info` and write the one
     question that would settle it. Never park a row without a question.
3. Never leave a row that already has a card. A row pointing at
   `tasks/112-…` is a duplicate waiting to drift from the card.
4. Keep this file under about ten rows. More than that means triage is behind,
   not that capture should slow down.

**Severity** is a triage judgement, not a capture one:

- `S1` — data loss, a crash, or a command that runs when it must not.
- `S2` — wrong behaviour: the feature does something other than what it says.
- `S3` — rough edge: it works, but it costs the user time or trust.
- `S4` — nit: a warning, a wording, a dead branch.

## The template

Copy this block, fill it in, and append it under **Open reports**:

```markdown
### BR-NNN — One sentence, the symptom

- **Captured**: YYYY-MM-DD · by whom or in what context
- **Severity**: S1–S4, or `unknown` until triage
- **Component**: file, module or surface (`src/app.rs`, the panel, the strip)
- **What happens**: the observation, as plainly as possible
- **What should happen**: the expectation, if it is clear
- **Reproduce**: the exact steps, or `not known yet`
- **Status**: `captured`, or `needs info` plus the question
```

## Open reports

### BR-002 — Pasting during a turn silently drops the text

- **Captured**: 2026-11-17 · during the card 110 review
- **Severity**: S3
- **Component**: `src/app.rs` — the `Event::Paste` branch
- **What happens**: a bracketed paste (Ctrl+Shift+V) while a turn is running
  does nothing at all, and no notice explains it. The branch only handles
  `turn.is_none()`; the human lane has no paste path.
- **What should happen**: the paste lands in the lane (newlines collapse to
  spaces), or it is refused with a notice. Never silence.
- **Reproduce**: start a turn, copy any text, press Ctrl+Shift+V at the prompt.
- **Status**: `captured`

### BR-003 — An unreadable shell line can be sent to the assistant truncated

- **Captured**: 2026-11-17 · during the card 107 review
- **Severity**: S2
- **Component**: `src/app.rs` — the stale-Enter path, `AskReason::Unsure` gate
- **What happens**: when grid recovery fails, the gate warns that the line
  "may be incomplete" — but accepting it starts a turn with the *mirrored*
  text, which the code already knows is unreliable. The model receives a
  prompt the owner never typed.
- **What should happen**: either refuse, or show the exact text that will be
  sent in the gate and require confirmation of that text.
- **Reproduce**: make the mirror stale (`Tab`) on a line the grid read cannot
  anchor, press `Enter`, then `y`.
- **Status**: `captured`

### BR-004 — Grid recovery can mis-anchor on a `$ ` inside typed text

- **Captured**: 2026-11-17 · card 107 (DC-092 names it as a residual)
- **Severity**: S2
- **Component**: `src/app.rs` — `recover_line_from_grid`, prompt-prefix fallback
- **What happens**: when the settled prompt anchor is unavailable, the
  fallback looks for `$ % > #` at the end of a row or before a space. A
  wrapped continuation row that contains one (e.g. `echo "$ x"`) can make the
  recovery drop the beginning of the line.
- **What should happen**: prefer the settled anchor; when the anchor is
  ambiguous, treat the line as unrecoverable and take the `Unsure` gate.
- **Reproduce**: type a wrapping line containing `$ ` mid-sentence, press
  `Tab` (stale), press `Enter`, and compare the recovered line with what was
  typed.
- **Status**: `captured`

### BR-005 — The panel recomposes its whole body on every frame

- **Captured**: 2026-11-17 · card 106, requirement 12 left unlanded
- **Severity**: S3
- **Component**: `src/app.rs` — `compose_panel_view`, `panel_body_lines`
- **What happens**: there is no compose cache. Every draw re-parses up to six
  history turns (4 000 characters each) plus the live answer — on every
  keystroke, hover and animation tick.
- **What should happen**: cache the composed lines keyed on (turn identity,
  width, theme), invalidated by stream deltas and resize. Measure before
  optimising; the card says so too.
- **Reproduce**: open the panel on a long conversation and hold a key, or
  watch CPU while a turn streams.
- **Status**: `captured`

### BR-006 — `smoke_app_mode.py` fails three checks in the startup explain chain

- **Captured**: 2026-11-17 · while verifying cards 106-111
- **Severity**: S2 (a suite we trust is reporting red)
- **Component**: `scripts/smoke_app_mode.py`, the startup explain chain
- **What happens**: 3 of 20 checks fail today. The same three fail on the
  pre-sprint build (0.14.0), so this predates cards 105-111.
- **What should happen**: triage whether the explain chain lost a row or the
  harness expects older text; then fix whichever is wrong.
- **Reproduce**: `python3 scripts/smoke_app_mode.py`.
- **Status**: `captured`

### BR-007 — `smoke_split_panel.py` fails three checks

- **Captured**: 2026-11-17 · while verifying cards 106-111
- **Severity**: S2 (same reason as BR-006)
- **Component**: `scripts/smoke_split_panel.py`, the panel geometry
- **What happens**: 27 of 30 checks pass; the same three fail on the
  pre-sprint build, so this predates cards 105-111.
- **What should happen**: triage whether the panel layout (DC-048) or the
  harness is stale.
- **Reproduce**: `python3 scripts/smoke_split_panel.py`.
- **Status**: `captured`

### BR-010 — `smoke_settings_parity.py` A3 fails on a broken fixture

- **Captured**: 2026-11-17 · while verifying BR-009 (fails identically on 0.19.0)
- **Severity**: S3 (a suite we trust is reporting red)
- **Component**: `scripts/smoke_settings_parity.py`, `scripts/smoke_ai_output.py` (`Session`)
- **What happens**: the fixture passes a *whole config object* as `Session`'s
  `llm` argument (`{"llm": {"mode": "disabled"}, "tools": …, "ui": …}`), and
  `Session` wraps it again (`{"llm": llm}`), so `llm.mode` is absent and the
  app starts with the default AI on. A3 waits for `AI — off` and fails; A2b
  passes only because it checks for text that is absent either way, and the
  fixture's `tools.fetch`/`ui.splash` settings are never written at all.
- **What should happen**: `Session` takes `llm`, `tools` and `ui` separately (or
  the smoke writes the config itself), so A2b/A3 test the off state they name.
- **Reproduce**: `python3 scripts/smoke_settings_parity.py` (A3 red).
- **Status**: `captured`

### BR-008 — Every build warns about `Vendor::Apple` never being constructed

- **Captured**: 2026-11-17 · noticed in every verification build this sprint
- **Severity**: S4
- **Component**: `src/sidecar/gpu.rs` (`Vendor`)
- **What happens**: `cargo build` prints a dead-code warning for the `Apple`
  variant on Linux; it is only constructed on macOS.
- **What should happen**: gate the variant on the target, or allow the lint
  with the reason.
- **Reproduce**: `cargo build 2>&1 | grep Apple`.
- **Status**: `captured`

### BR-011 — `:compress` always fails with "timed out" on a real conversation

- **Captured**: 2026-11-18 · the owner typed `:compress` in a live session and
  the error flashed past unread
- **Severity**: S2
- **Component**: `src/agent/compaction.rs` — `summarize` → `LlmClient::chat`
  (`src/llm/mod.rs`, `TOTAL_TIMEOUT` = 5 s)
- **What happens**: the summary call uses the non-streaming client whose total
  budget is 5 s — sized for one-shot calls like the ghost text and `/models`.
  A summary is a real generation (up to 1024 tokens) over a multi-thousand-token
  transcript; measured against the owner's endpoint it took **7.6 s**, so the
  request is aborted client-side and the notice reads `compaction failed: llm
  client error: could not reach the endpoint (timed out)` for 1.5 s. The same
  `summarize` is what auto-compaction and Ctrl+K call, so all three compaction
  paths share the defect; `:compress` is just the one a human triggers by hand.
- **What should happen**: the summary call gets a generation-sized budget (the
  streaming client's, or its own), not the one-shot 5 s.
- **Reproduce**: in a session with more than ~1 user message and ~256 replaced
  tokens, against a cloud endpoint, run `:compress`; watch the one-line notice.
  Direct proof: POST the same body (`max_tokens` 1024, `stream: false`) and time
  it — 7.6 s > 5 s.
- **Status**: `captured`

### BR-012 — No resource check before downloading a model or starting the local LLM

- **Captured**: 2026-11-18 · owner request
- **Severity**: `unknown`
- **Component**: LLM model download + local `llama.cpp`/model startup (`src/sidecar/`)
- **What happens**: before downloading an LLM model there is no check that there is
  ample free disk space, and before spinning up `llama.cpp` + the local model there
  is no check that there is enough RAM/VRAM (depending on the setup).
- **What should happen**: check that there is ample disk size before downloading an
  LLM model, and that there is enough RAM/VRAM (depending on setup) before spinning
  up the bundle `llama.cpp` + the local model — warn or refuse when it is not there.
- **Reproduce**: not known yet
- **Status**: `captured`

