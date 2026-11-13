# 076 — The undo classifier reads statements, and knows the in-place editors

- **Type**: bugfix (the journal's snapshot classifier)
- **Phase**: Phase 4
- **MODEL**: deepseek-cloud (this session)
- **Origin**: owner bug report (2026-11-13) after a real AI turn on `~/.zshrc`:
  "We have an undo function, but in my test run, it didn't trigger" — the AI's
  `undo list` answered "no undoable operations in the journal" although the
  journal held both commands. Verbatim instruction: "Ja, gör det. Men skippa 3.
  Pusha när implemnentaionen är klar" (fix 1 + 2, no extra list surface).

## Description

The journal had both of the AI's edits, each with `tracked: []`:

```
cat >> ~/.zshrc << 'EOF' …(a zsh prompt block: `if [ "$USER" = root ]; then` …)… EOF
sed -i '' 's|%F{blue}%~%f %~%# |%F{blue}%~%f %# |' ~/.zshrc
```

`restore::build_ops` skips records with no tracked files, so the undo list was
empty. Two independent gaps, both in `src/journal/parse.rs`:

1. **Over-broad discard.** The tokenizer read the whole multi-line command as
   one line; the unquoted `;` *inside the heredoc body* tripped the documented
   honesty rule ("pipes, `&&`, `;`, subshells ⇒ the line is untracked"), which
   threw away the obvious `>> ~/.zshrc` as well.
2. **A missing class.** `sed` was not a tracked command class at all, so an
   in-place edit (`sed -i`) that rewrote a file was invisible — even though the
   *approval* classifier already knows `sed -i` is not read-only.

(The AI's own explanation in that turn — "appends are classified as
non-destructive" — was wrong: a bare `printf … >> file` has always been
tracked.)

Acceptance criteria:

1. The owner's two commands become undoable **and** restorable, end to end.
2. A compound line tracks every statement's targets (`rm a; rm b` → both;
   `cat f | grep x > out.txt` → `out.txt`).
3. A heredoc body is never parsed as commands.
4. `sed -i` / `perl -i` / `ex` / `patch` track their file arguments — never the
   program text.
5. No regression in the existing classifier tests, and no new noise: a
   read-only `sed 's/a/b/' f` still tracks nothing.

## Architecture

- `src/journal/parse.rs` — `plan()` cuts the line into statements
  (`split_statements`, quote- and heredoc-aware) and analyzes each (`analyze`),
  unioning the targets; `Flags` carries what the option tokens said; the new
  classes are `sed`/`perl` (only with their in-place flag), `ex` and `patch`;
  `perl_in_place` and `looks_like_a_program` are the two shape helpers.
- `src/journal/mod.rs` — unchanged: `snapshot_tracked` still refuses to claim
  anything for `Plan::untracked`, which now means only "the line cannot be cut
  into statements at all".
- DC-024 (the journal) is refined, not replaced — see DC-065.

## Requirements

1. The classifier stays pure and offline: nothing is executed, no filesystem
   probe inside `plan()`.
2. Over-approximation only: an extra snapshot is acceptable, a missing one is
   not.
3. The existing honesty rules keep their meaning (`> / `>>` targets tracked
   regardless of class; globs and unresolvable variables untrack a *token*, not
   the line; privacy exclusions still store zero bytes).
4. The module header documents what is still not guessed at.

## Implementation plan

1. Split the line into statements (quotes, backslashes, heredoc bodies, the
   separator set) with an explicit "unparsable" outcome.
2. Move the old body into `analyze(tokens, cwd)`: redirect targets + class
   arguments, now with leading-keyword skipping and the in-place classes.
3. Union + dedupe the targets in `plan()`.
4. Unit tests for each new shape; one restore test for the owner's two
   commands; one smoke scenario for the human path.

## Open questions

None left. One scope decision recorded: the owner asked for the in-place
editors and the compound-line reading, and explicitly declined the extra
surface that would list non-undoable commands ("skippa 3").

## Definition of done

- [x] Code written and run (PTY smoke verified: `smoke_undo_drift.py` 19/19)
- [x] All affected tests pass (`cargo test`: 1218 passed / 0 failed / 3 ignored)
- [x] CONVENTIONS.md rules respected (`cargo fmt --check` clean, `cargo check
      --all-targets` warning-free)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-065)
- [x] Task card moved to `tasks/done/`

## Completion notes (2026-11-13)

- Acceptance is proven twice: `restore::tests::a_heredoc_append_and_an_in_place_edit_are_undoable`
  replays the owner's exact two commands through `Journal::process(.., Author::Ai)`,
  asserts **two** undoable ops (newest first, both with a stored blob), restores
  the edit and then the append, checking the file content after each step; and
  `scripts/smoke_undo_drift.py` gained **Scenario D**, which types
  `sed -i '' 's/v1/v2/' f.txt` at the real prompt, opens `:undo`, finds the op
  and restores `v1` (the three pre-existing scenarios A/B/C still pass).
- Five new unit tests: `compound_lines_track_every_statement`,
  `a_heredoc_body_is_data_not_commands`,
  `in_place_editors_track_their_files_not_their_program`,
  `leading_keywords_do_not_hide_the_command`, `broken_lines_are_untracked`. The
  old `pipes_and_subshells_make_the_line_untracked` was rewritten: that contract
  is gone by design.
- Found and fixed on the way: an input redirect's *target* (`patch f < d.diff`)
  was tracked as a file the command writes — the old loop skipped the `<` marker
  but not the token after it.
- Deliberately still not guessed at (documented in the module header): `sudo rm
  f`, `sh -c '…'`, `xargs rm`, `tee`, `dd of=`, and the paths inside a `patch`
  diff — a follow-up worth its own card if the owner wants wrappers handled.

## References

- `DECISIONS.md` DC-065 (this decision), DC-024 (the journal and its snapshot
  heuristic), DC-017 (read-only mode), DC-029 (the drift guard that runs after
  the AI's command).
- `src/journal/parse.rs` (the module header: the honesty rules and the known
  gaps), `src/tools/undo.rs`, `src/journal/restore.rs`.
- `scripts/smoke_undo_drift.py` (A: drift while the list is open; B: edit
  before the observation; C: the clean path; D: this report).
