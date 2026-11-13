# 077 — Track through command wrappers, and the remaining write classes

- **Type**: bugfix / enhancement (the journal's snapshot classifier)
- **Phase**: Phase 4
- **MODEL**: deepseek-v4.1-flash (cheap enough for the mechanical parts; the
  policy table in this card is the design work)
- **Origin**: follow-up to card 076 / DC-065. After the statement-splitting fix,
  five gaps remain documented in `src/journal/parse.rs`'s module header, and the
  owner scheduled them: "Ja men varför inte det. Bara skapa kortet.
  Implementera inte än."

## Description

DC-065 taught the classifier to read a compound line as statements and to know
the in-place editors. It still cannot see through the shapes an *agent* reaches
for most often — a command behind a wrapper:

```
sudo rm -rf build        # `sudo` is not a class      → tracked: []
env FOO=1 rm f           # ditto
nohup ./build.sh > out & # `nohup` + `&` (the `&` is handled)
time rm f                # `time` is a keyword (already handled)
sh -c 'rm f'             # the command is inside a quoted string
bash -c "rm $f"
xargs rm                 # the paths come from stdin
tee out.txt              # `tee` writes, but is not a class    → tracked: []
dd if=/dev/zero of=f     # `of=` is a write target, unseen
sed …                    # (done in 076)
patch < d.diff           # the paths are inside the diff
```

Consequence for the user: the op is *journalled* (the line always is) but with
`tracked: []`, so `restore::build_ops` skips it and `:undo` never offers it —
exactly the shape of the 076 report, one wrapper further out. The approval
gate already knows several of these are not read-only (`sudo`, `dd if=`,
`tee x` is not "read-only"), so the two classifiers disagree again.

Acceptance criteria (implemented later, not now):

1. `sudo`, `env`, `nice`, `ionice`, `nohup`, `timeout`, `stdbuf`, `command`,
   `builtin`, `exec` are **transparent**: the classifier recurses into the
   wrapped command (`sudo rm f` → `f`), skipping the wrapper's own options and
   option values (`sudo -u alice rm f` → `f`).
2. `sh -c '…'` / `bash -c "…"` / `eval '…'` are analyzed by **recursively
   planning the string** (which is exactly what the shell will run), and the
   result is unioned like any statement.
3. `tee` and `dd of=` are write classes; `dd if=` stays a read.
4. `xargs` (and anything else whose targets genuinely come from stdin) is
   honestly reported as *uncertain* rather than silently empty — see the open
   question about the surface below.
5. `/dev/null` (and character/block devices generally) are never tracked as
   files: a sink is not something to restore. Today `echo x > /dev/null` puts
   `/dev/null` in the record's `tracked` list with **no blob** (a char device
   is not `is_file()`, so `snapshots::snapshot` returns `None`,
   `snapshots.rs:35–38`), which is enough for `build_ops` to list the op — the
   undo list shows it as "(no snapshot)" noise and restoring it does nothing.
6. No regression: 076's tests all still pass, and the module header's known-gaps
   list shrinks to whatever is deliberately left.

## Architecture

- `src/journal/parse.rs` — the recursion lives in `analyze` (a wrapper command
  re-analyzes `tokens[1..]` as a statement) and in `plan` (a `-c`/`eval` string
  goes back through `split_statements`); both already exist as functions, so
  this is mostly policy + option-value tables.
- The option-value problem is the real work: `sudo`, `env` and `timeout` each
  take a mix of flags, flags-with-values and (for `env`) `VAR=value`
  assignments that are not paths. The 076 `Flags` struct is the place to grow
  `wrapper_values` (skip-next) rather than ad-hoc `matches!` arms.
- Depth limit: the recursion must be bounded (a self-referential string like
  `sh -c "sh -c \"…\""` must terminate). A small depth constant is enough.
- Alternative to consider at implementation time: a `Plan.uncertain: bool`
  distinct from `untracked`, so "some of this line's targets are unknowable"
  can be *recorded* — but see the open question: 076 deliberately dropped the
  extra list surface at the owner's request, so this needs a decision, and it
  may belong in a DC-067 rather than in this card.

## Requirements

1. The classifier stays pure and offline for the transparent/normal cases: no
   process spawn, no filesystem probe in `plan()`. (The optional `patch`
   diff-reader would be the one exception and is explicitly deferred below.)
2. Over-approximation only: an extra snapshot is acceptable, a missing one is
   not. A wrapper must never *reduce* what a plain command would track.
3. `f`-flag detection and the existing honesty rules keep working through the
   wrapper (`sudo rm -f f` is still `-f`).
4. Privacy exclusions apply after unwrapping (`sudo nano ~/.env` must redact
   exactly as before).
5. Every new class gets unit tests in the 076 style, plus one restore test per
   family (an op that is listed *and* restorable), and the `smoke_undo_drift.py`
   scenario pattern for the human path.

## Implementation plan

1. **Transparent wrappers** (`sudo`, `env`, `nice`, `ionice`, `nohup`,
   `timeout`, `stdbuf`, `command`, `builtin`, `exec`): a per-wrapper
   skip-table, then recurse into the remainder. Biggest single win; covers the
   owner's `sudo rm` example.
2. **Quoted strings** (`sh -c`, `bash -c`, `zsh -c`, `eval`, `command -v`?
   no): re-plan the string argument with a depth limit; union the result. Also
   covers `$(…)`-style nesting the statement splitter already cuts.
3. **New write classes**: `tee` (positional args), `dd of=` (parse the flag's
   value; `if=` stays a read).
4. **The sink filter**: `/dev/null` and non-regular files are dropped before
   snapshotting — decide whether the filter lives in `plan` (path-shaped, pure)
   or in `Journal::snapshot_tracked` (it already calls `std::fs::metadata`; a
   device check there is cheaper and keeps `plan` pure).
5. **Uncertainty**: decide the `untracked` vs `uncertain` question (open
   question 1), then make `xargs`-like shapes report honestly.
6. Docs: amend `DC-065` (or add DC-067) with the wrapper policy table, update
   the module header's known-gaps list, CHANGELOG `### Fixed`.

Explicitly deferred (its own card if wanted): reading a `patch` **diff** to find
`+++ b/file` paths, which needs the input file's bytes at plan time and turns the
classifier into a filesystem reader for that one case.

## Open questions

1. **What do we do with a genuinely unknowable line** (`xargs rm`, `rm $(cat
   list)`)? Options: (a) leave it silently empty as today; (b) record
   `uncertain: true` in the record and let `undo list` mention it (this is the
   surface the owner declined in 076 — "skippa 3"); (c) refuse to snapshot
   anything and set `untracked` so the journal says "could not track". Owner
   input needed before implementing step 5.
2. **`sh -c` recursion and `$VARS`:** the string is expanded by the child shell,
   so a variable in it may resolve differently than our process environment
   would. Do we recurse with the same expansion rules (over-approximate) or
   skip variables inside a `-c` string? Recommendation: same rules — the
   alternative drops the common `bash -c "rm $f"` case.
3. **`xargs` with `-I{}`/`-0`** and `find … -delete` are popular enough to
   deserve their own treatment (`find -delete` deletes what it finds — the
   targets are the find expression's results, unknowable without running it).
   Confirm the deferred list.
4. **Where does the wrapper list stop?** `doas`, `runuser`, `su`, `systemd-run`,
   `flatpak run`, `docker exec` share the shape; the transparent set should be
   a data table in the module (easy to extend) rather than one-off arms.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written (amend DC-065, or DC-067 for the wrapper/uncertainty policy)
- [ ] Task card moved to `tasks/done/`

## References

- `DECISIONS.md` DC-065 (statement splitting + in-place editors), DC-024 (the
  journal and its snapshot heuristic, whose honesty rules this extends).
- `tasks/done/076-undo-classifier.md` (the previous pass; its "deliberately
  still not guessed at" list is this card's backlog).
- `src/journal/parse.rs` (module header: honesty rules and known gaps),
  `src/agent/mod.rs` (`is_destructive` / `is_read_only_command` — the other,
  wider classifier that must stay consistent with this one).
- `scripts/smoke_undo_drift.py` (the end-to-end pattern; Scenario D is the
  template for a wrapper scenario).
