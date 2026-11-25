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

### BR-029 — On a zsh prompt, a command typed after a `Tab` (or a recalled line) is not read back, so the assistant gets it

- **Captured**: 2026-11-25 · the owner, relaying a session from another user
  (`sweclockers`, macOS, zsh) — no access to that machine
- **Severity**: S2 — an ordinary command is handed to the assistant (or stopped
  with a question) where the shell should have run it
- **Component**: `src/app/recovery.rs` (the grid-line read) + the prompt anchor;
  the gate wording is `src/app.rs`'s `quote_choice`
- **What happens**: two symptoms in one session, both after a key the line
  mirror cannot model (`Tab` completion, then `Enter`):
  1. "Tab to complete commands doesn't always work."
  2. "Some commands — obvious commands — aren't understood as commands. Lots of
     misunderstandings." Typed lines seen: `rm AGE` and `cat ~/.zshrc`; both
     started an assistant turn (`Tänker…` → a tool call), and the user stopped
     two turns with `stoppad`.
  The reporting user's prompt is zsh with `vcs_info`, `%3~` and a `❯`:
  `✔ ~/Documents/basher (main) ❯ ` — it carries **none** of the `$ % > #`
  prompt markers the fallback anchor looks for.
- **What should happen**: a `Tab`-completed command runs in the shell on Enter;
  the assistant never receives a line the user typed as a command.
- **Reproduce**: `not known yet` (no access to the machine). The suspected path
  is: `Tab` (completion) → the mirror is `Stale` → `Enter` → the grid read
  ([`recover_line_from_grid`]) anchors on the prompt → the fallback marker
  (`src/app/recovery.rs::prompt_prefix_len`) matches nothing for a `❯` prompt,
  and the settled prompt is captured **only in AI mode** (`Ctrl+Space`, off by
  default) → no anchor → the `Unsure` gate
  ("the line could not be read back … send it to the assistant, or run it in
  the shell?") → the user answers `y`.
- **Status**: `needs info` — the one question: **does the session show that
  `y = assistant · ⏎/n = shell` question line** (in the transcript or as the
  strip prompt) when this happens? If yes the anchor is the fault and card 129
  is the fix; if the line goes to the assistant with **no** question, the fault
  is the router's command set instead (see BR-030 and cards 095/113).

### BR-030 — A ready ghost suggestion accepts `Tab`, so the shell's completion never runs

- **Captured**: 2026-11-25 · found while triaging BR-029 (code, not the reporter)
- **Severity**: S2 — a keystroke the docs call the shell's own is swallowed
- **Component**: `src/app/input.rs::ghost_key_action` (the `Tab | Right` arm) +
  its caller `src/app.rs` (the key chain, before `watcher.observe` and the PTY)
- **What happens**: with `ui.ghost` on (the default) a **ready** suggestion is
  accepted by `Tab` as well as `→`, and the accepted bytes are written to the
  shell — the user's `Tab` never reaches the shell, so the completion the user
  asked for does not happen (a suggestion that is not theirs is inserted
  instead). It is conditional on the ghost being ready, which is exactly "the
  first token is not a known command and the line is 4+ chars" — so it bites
  the same lines BR-029's symptom 2 is about. `GhostKeyAction::Accept` is
  documented in the same file as the `Tab`/`→` acceptance, but
  `ghost_key_action`'s own doc comment (and `src/app/input.rs` on `ui.ghost`
  off) says "Tab stays the shell's completion".
- **What should happen**: `Tab` is the shell's completion; the ghost is accepted
  with `→` (and `Esc` dismisses it). One product decision: drop `Tab` from the
  accept set, or suppress the ghost on a line whose first token is path-shaped
  (`./x`, `~/x`, `/x`) or a shell built-in.
- **Reproduce**: `ui.ghost` on (default), type a 4+ character line whose first
  token is not on `PATH` (e.g. `./scr`), wait for the dim suggestion, press
  `Tab`: the suggestion's bytes land instead of the completion.
- **Status**: `captured`

[`recover_line_from_grid`]: src/app/recovery.rs

