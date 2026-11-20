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

### BR-020 — A command sent as one burst right after unmodelled input is withheld by the stale-Enter gate

- **Captured**: 2026-11-20 · while fixing card 132 (`scripts/smoke_split_panel.py`)
- **Severity**: unknown
- **Component**: the grid line recovery (`src/app/recovery.rs`) with the `Enter`
  handling in `src/app/input.rs`
- **What happens**: when the line mirror is `Stale` (task 107 — anything
  unmodelled on the wire, e.g. `F12` or `Ctrl+Shift+B`) and a whole command plus
  its `Enter` arrive in one burst, the mirror reads the grid back before the shell
  has echoed the text and recovers `0`–`1` characters, so the line is not
  forwarded — Basher asks instead.
- **What should happen**: unclear. The gate's "ask, never forward blind" policy is
  intentional; the question is whether a bursted line should recover better (wait
  for the echo) or whether only a human-typed line matters.
- **Reproduce**: `BASHER_TRACE=1`, send `printf 'x\n'` + `\r` as one write after
  any unmodelled sequence; the trace shows `Enter at Stale … recovered 0 chars`.
  Not obviously reachable by a human — a human types the keys before `Enter` —
  which is why it is captured rather than carded.
- **Status**: `captured`

