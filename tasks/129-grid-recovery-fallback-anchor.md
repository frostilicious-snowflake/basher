# 129 — The grid-recovery fallback anchor must not trust a `$ ` inside typed text

- **Type**: bugfix (routing/trust)
- **Phase**: Phase 3 — routing/trust (card 107 / DC-092's documented residual).
- **Severity**: S2 — wrong behaviour: a line can be recovered truncated and then
  routed (or sent to the assistant) as if it were whole.
- **Origin**: `BR-004` (2026-11-17, card 107, "DC-092 names it as a residual") —
  "the fallback looks for `$ % > #` at the end of a row or before a space. A
  wrapped continuation row that contains one (e.g. `echo \"$ x\"`) can make the
  recovery drop the beginning of the line."

## Description

`recover_line_from_grid` (src/app.rs:8899) anchors on the settled `ai_prompt`
first. When that is unavailable it falls back to `prompt_prefix_len`
(src/app.rs:8989), which returns the index just past the **first** `$`, `%`, `>`
or `#` in a row that either ends the trimmed row or is followed by a space. The
fallback loop scans rows from the cursor upward and takes the nearest match
(8949–8958). A wrapped continuation row that happens to contain such a sequence
— the report's `echo "$ x"` — matches, so the anchor lands mid-text and the
join (`joined.into_iter().skip(prefix_chars)`, 8977) drops everything before it.
DC-092 records this exactly: "a `$ `/`% ` sequence inside the typed text of a
wrapped continuation row could mis-anchor the prompt-character fallback".

Acceptance criteria:

1. The fallback anchor is accepted only when it is plausibly the **prompt row**,
   not a continuation row: e.g. the marker must be the first non-space run of a
   row whose preceding row is not a continuation of the same logical line, or the
   anchor row must be at/below the row the last known prompt occupied.
2. When the anchor is ambiguous, the line is treated as unrecoverable and the
   `Unsure` gate (card 128) is taken — never a truncated recovery.
3. The settled-`ai_prompt` path (the common case) is unchanged, and a genuine
   prompt-character prompt still recovers (the existing tests at 15947–16022
   stay green).

## Evidence — a zsh prompt carries no marker at all (BR-029, 2026-11-25)

A second failure of the same anchor, reported from a real zsh session: the
prompt is `✔ ~/Documents/basher (main) ❯ ` (`vcs_info` + `%3~` + `❯`), which
contains **no** `$`, `%`, `>` or `#`. So `prompt_prefix_len` matches nothing —
not "wrongly", but *never* — and the primary anchor is no help either, because
the settled prompt is captured only in **AI mode**: `compose_ai_row_view`
(`src/app/draw.rs`) returns early (`prompt_capture.pause()`) unless
`self.ai_mode`, and `ai_mode` is off by default (`Ctrl+Space` toggles it).
In the default mode `App::ai_prompt` is therefore `""`, and
`recover_line_from_grid(&mut state, "")` has nothing but the marker fallback.

Consequence: on any `Stale` Enter — `Tab` completion above all, then `↑`/`↓`,
a yank, `Ctrl+R` — the read fails and the `Unsure` gate fires
("the line could not be read back … send it to the assistant, or run it in the
shell?"). The reporter's two symptoms ("`Tab` doesn't always work" and "obvious
commands aren't understood as commands") are that one gate: a command they
typed is *offered to the assistant*.

Why no harness caught it: the E2E shell is `PS1='PROMPT> '`
(`scripts/smoke_ai_output.py::make_clean_shell`), whose `>` **is** a fallback
marker, so every harness exercises the branch that works. A `❯`/`➜`/`λ` prompt
is untested.

This does not change the card's intent, it sharpens it: the anchor must not be
a `$%>#`-shaped guess. The cleanest way out is the card's own recommendation
("prefer the settled anchor") taken one step further — capture the prompt row
whenever the shell is at its prompt, not only in AI mode (the invariant is
`watcher.armed() && watcher.line().is_empty()`, which is exactly "the cursor row
is the prompt"). The marker fallback then becomes the rare path, and card 129's
requirement 1–2 harden what is left of it.

## Architecture

- `src/app.rs` — `recover_line_from_grid` (8899): the primary anchor loop
  (8938–8948) and the fallback loop (8951–8958); `prompt_prefix_len` (8989);
  `RecoveredLine` and the callers (`App::recover_prompt_line` 8677, the
  stale-Enter resolve ~4324–4361). Unit tests: 15947, 15959, 15970, 15981,
  15992, 16022.
- DC-092 (the confidence model; the residual is recorded in DECISIONS.md:836),
  card 128 (the `Unsure` gate this falls back to).

## Requirements

1. Distinguish a prompt row from a continuation row. Options (pick and justify):
   - a) require the marker row to be the *first* row of the logical line — i.e.
     the row above it does not end at the terminal width (a wrap);
   - b) require the marker to be at the row's start after trimming (no leading
     text before the marker);
   - c) cross-check the candidate anchor against the mirror's first word.
   The report's own suggestion is (a)/(b): "prefer the settled anchor; when the
   anchor is ambiguous, treat the line as unrecoverable and take the `Unsure`
   gate."
2. Over-approximate toward `Unsure`, never toward a truncated recovery.
3. No new config.

## Implementation plan

1. Add a `prompt_prefix_len` variant (or a wrapper) that also decides whether the
   row is a prompt row using the row above (`rows[r-1]`) and the terminal width.
2. Feed the decision into the fallback loop so a continuation match is skipped;
   keep scanning upward for a real prompt row.
3. When no prompt row is found, return `anchor_found: false` (the `Unsure` gate
   fires).
4. Unit tests: the report's `echo "$ x"` wrapped case (the recovery must not drop
   the head; it either recovers in full or reports no anchor); a genuine `$ `
   prompt still recovers; a multi-row wrap whose continuation contains `>`.
5. If cheap, a PTY case in the smoke suite that types a wrapping line with `$ `
   mid-sentence, sends `Tab` then `Enter`, and asserts the recovered line equals
   what was typed (or the gate appears).

## Open questions

- Is the grid-read fallback still worth keeping once (a) is added? A prompt row
  is very likely the settled `ai_prompt`; if the fallback only ever fires for an
  exotic prompt, the cheapest correct answer may be to drop it in favour of the
  `Unsure` gate. Recommendation: implement (a) conservatively first and measure.

## Definition of done

- [ ] Code written and run (smoke verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected (no `unwrap`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (bugfix)
- [ ] ADR only if the anchor rule changes the DC-092 contract
- [ ] Task card moved to `tasks/done/`

## References

- `BR-004` (the report), DC-092 (the confidence model; the residual is in its
  Consequences, DECISIONS.md:836), card 107 (the grid read), card 128 (the gate).
- `src/app.rs` (`recover_line_from_grid` 8899, `prompt_prefix_len` 8989,
  `App::recover_prompt_line` 8677; tests 15947–16022).
