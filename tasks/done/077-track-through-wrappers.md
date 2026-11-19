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
4. Lines whose targets genuinely cannot be known (`xargs rm`, `rm $(cat
   list)`, `find -delete`) are honestly reported by reusing `Plan.untracked`
   (owner decision, 2026-11-19) — no new surface — and a mixed line still
   snapshots the targets it *can* determine.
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
- Uncertainty (owner decision, 2026-11-19): reuse `Plan.untracked` as the
  single "not fully tracked" flag — no new `uncertain` field or list surface
  (076 dropped that at the owner's request). The *behaviour* to preserve:
  a mixed line (`rm a.txt; xargs rm`) still snapshots `a.txt`, while an
  unterminated-quote line (`rm f; echo 'oops`) still claims nothing, because
  the shell never runs it. Represent the two reasons however is cleanest; the
  new DC records the choice.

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
5. **Uncertainty**: reuse `Plan.untracked` (owner decision, 2026-11-19), then
   make `xargs`-like shapes and `find -delete` report honestly while mixed
   lines keep their known targets.
6. **`patch` diff-reader** (in scope, owner decision 2026-11-19): read the
   diff file named on the line (positional, or `-i`/`--input`), pull the
   `+++ <path>` targets, honour `-pN` stripping and skip `/dev/null`. This is
   the one sanctioned filesystem read (requirement 1's exception); bound it and
   note it prominently.
7. Docs: write a new DC (next free after DC-102 — DC-103) with the wrapper
   policy table, update the module header's known-gaps list, CHANGELOG
   `### Fixed`/`### Added`.

## Resolved (owner, 2026-11-19)

1. **Unknowable lines** — reuse `Plan.untracked`; no new `uncertain` surface.
   A mixed line still snapshots the targets it can determine.
2. **`$VARS` inside `sh -c`/`eval`** — recurse with the same expansion rules
   (over-approximate); keeps `bash -c "rm $f"`.
3. **Deferred list is empty** — `xargs`/`find -delete` are `untracked` honesty
   cases; the `patch` diff-reader is **in scope**.
4. **Wrapper list is exhaustive** — the ten named plus `doas`, `runuser`, `su`,
   `systemd-run`, `docker exec`, `flatpak run`, in one data table that encodes
   flag-with-value skips, "skip N positionals" (timeout's duration, docker's
   container, flatpak's app id) and a `-c`/string holder.

Also decided: the sink filter lives in `Journal::snapshot_tracked` (skip
non-regular char/block devices, unix-gated), keeping `plan()` pure.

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
