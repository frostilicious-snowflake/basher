# 138 — A built-in survives a stale line mirror

- **Type**: bugfix
- **Phase**: Phase 3
- **Origin**: BR-019 (owner: "`:notes` sometimes says the command does not exist, but `:note hej` works — it is very flaky")

## Description

A typed `:`-command is intercepted only while the line mirror is `Exact`
(`src/input/builtins.rs`). After any key the mirror cannot model — ↑ history
recall, Tab, Ctrl+R, a yank — it degrades to `Stale`. On the next Enter the app
reconciles the line from the grid (task 107) and routes it, but the reconciled
line was **never re-parsed as a built-in**, and `intent::route` sends every
`:`-line to the shell (`src/input/intent.rs`). So `:notes` typed after ↑ became
`bash: :notes: command not found`, while the same command on a fresh prompt
worked — the "flakiness".

**Fix**: in the stale-Enter path (`src/app.rs`), after the line is recovered,
run it through `builtins::parse_line` first, and dispatch it exactly as the
`Exact` path does (erase the line with `Ctrl+U`, re-arm the mirror, run the
built-in, swallow the Enter).

## Requirements

1. A `:`-line recovered from the grid at a stale Enter runs its built-in, like
   an exact one — including the `Unknown` case (the notice, not bash).
2. The swallowed Enter never reaches the shell; the half-typed line is erased.
3. Non-`:` lines are unaffected (they still route through the intent router).
4. The mirror is re-armed at an empty prompt after the dispatch.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## References

- BR-019, DC-011 (built-ins), DC-092 (task 107, stale-line recovery)
