# Bug Reports — the optional inbox

This file is an **optional holding pen** for a bug between "someone noticed
something" and "a task card exists". A bug the **owner** reports does **not**
need a row here — reproduce it and card it (or fix it) directly — so this file
is used only when triage has to wait. It is an **inbox, not a ledger**: a row
is deleted the moment it is triaged, and the card — or the fix, or the
rejection — is the record that survives. `git log -- BUG_REPORTS.md` is the
history.

## How to use it

**Capturing (optional).** A bug the owner reports goes straight to a card (or a
one-line fix) — no row here. Use this file only when triage has to wait:

> Owner: "the panel eats my last line" → carded now; a row only if triage must
> wait.

An agent that hears "X doesn't work", "this looks wrong", "that used to be
faster" and cannot triage it yet appends a row with the next free `BR-NNN`
(numbers are never reused) at the end of **Open reports**. Capture is cheap;
losing the observation is not.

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


