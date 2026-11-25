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

### BR-025 — Copying to the clipboard does nothing on macOS

- **Captured**: 2026-11-25 · owner, in passing
- **Severity**: unknown until triage
- **Component**: the copy path (`src/app/input.rs` / `src/app/builtins.rs` /
  `src/export.rs` mention a clipboard)
- **What happens**: on this Mac, selecting/copying text in Basher puts nothing
  on the system clipboard — pasting elsewhere yields the old clipboard.
- **What should happen**: the copied selection lands on the macOS pasteboard.
- **Reproduce**: copy any text in a Basher window, then paste in another app —
  `not known yet` whether it is every copy or one path (mouse selection, the
  copy built-in, the AI reply).
- **Status**: `captured`

### BR-026 — `:compress` shows nothing, and the context meter never moves

- **Captured**: 2026-11-25 · owner, in passing
- **Severity**: unknown until triage
- **Component**: the context ring / HUD strip (`src/hud/ring.rs`,
  `src/hud/strip.rs`) and the `:compress` built-in
- **What happens**: compressing the context gives no visual feedback at all,
  and the token counter at the bottom of the screen stays at whatever it was.
  It may be by design, but the owner cannot see the actual context size or how
  full it is.
- **What should happen**: a compression visibly reports itself, and the meter
  reflects the real context usage before and after.
- **Reproduce**: run `:compress` mid-session and watch the strip — `not known
  yet` whether the meter is stale, wrong, or never fed.
- **Status**: `captured`

### BR-027 — Basher leaves its sidecars running after it is gone

- **Captured**: 2026-11-25 · owner: "basher lämnar ständigt processer efter
  sig även när jag inte har basher öppet någonstans"
- **Severity**: unknown until triage
- **Component**: the open-terminal sidecar's lifecycle (`src/tools/open_terminal.rs`,
  `src/sidecar/uv.rs`)
- **What happens**: 23 `open-terminal` sidecars were alive with no Basher open:
  23 `uv tool uvx open-terminal@0.16.1 run …` wrappers, each with its python
  child, **all reparented to pid 1**, each holding a `127.0.0.1` LISTEN port.
  The oldest had run **1 day 21 h**; 22 of them came from
  `/var/folders/…/T/basher-smoke-*/…` (E2E runs), the oldest from
  `~/Library/Application Support/basher/uv/` (a real session). Nothing ever
  reaped them, so they accumulate across every run and survive the app.
- **What should happen**: a sidecar dies with its Basher (parent-death or a
  shutdown that waits for it), and a stale one is swept on next start.
- **Reproduce**: `pgrep -f 'uv tool uvx open-terminal' | wc -l` after quitting
  Basher — it grows and never shrinks; `ps -Ao pid,ppid,etime,command | grep
  open-terminal` shows `ppid 1` and hours of runtime.
- **Status**: `captured`

