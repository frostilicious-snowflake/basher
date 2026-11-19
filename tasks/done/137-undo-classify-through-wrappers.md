# 137 — The undo classifier sees through wrappers too

- **Type**: bugfix (the restore class of a journal op)
- **Phase**: Phase 4 — the journal / `:undo` surface (DC-024, DC-065, DC-103).
- **Severity**: S2 — wrong behaviour: a wrapped *delete* is listed as a *modify*,
  so restoring over a file that changed since the delete can silently overwrite it
  instead of being reported as a delete conflict.
- **Origin**: residual from card 077 / **DC-103** (2026-11-19) — the 077 report:
  *"`restore::classify` still reads the literal first word, so a wrapped `sudo rm`
  is classed `Modify`, not `Delete` … I did not touch `classify` to respect the
  'no unrelated code' scope."*

## Description

Card 077 taught the snapshot classifier (`src/journal/parse.rs`) to see through
wrappers — `sudo rm f`, `env FOO=1 rm f`, `sh -c 'rm f'` — so those ops are now
journalled **and** snapshotted, hence listed by `:undo`. But the *restore class*
is computed by a separate, older classifier that never got the memo
(`src/journal/restore.rs:171`):

```rust
pub fn classify(line: &str) -> OpClass {
    let Some(first) = line.split_whitespace().next() else { return OpClass::Modify };
    let name = Path::new(first).file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "rm" | "shred") { OpClass::Delete } else { OpClass::Modify }
}
```

It reads the literal first word, so every wrapped delete lands in `Modify`. The
difference is not cosmetic: a `Delete` op reports a **conflict** when the target
exists with different content and previews as a file list; a `Modify` op treats
the snapshot as a before/after pair and can overwrite the current file. Card 077
made these ops *visible* to `:undo` while leaving their restore *behaviour* wrong
for the destructive case — so this closes the loop.

Acceptance criteria:

1. `classify` unwraps the same wrappers 077 unwraps: `sudo rm f`,
   `sudo -u alice shred f`, `env FOO=1 rm f`, `nohup rm f`, `timeout 5 rm f`,
   `sh -c 'rm f'`, `bash -c "rm f"`, `eval 'rm f'`, `xargs rm`, `doas rm f`,
   `docker exec ctr rm f`, `flatpak run app rm f` all classify as `Delete`.
2. A compound line is `Delete` when **any** of its statements deletes
   (`rm a; touch b` → `Delete`; `cp a b` → `Modify`), matching 077's
   union-the-statements model. Document the choice.
3. One source of truth: the wrapper table built in 077 lives in `parse.rs`; the
   class check must reuse it, not duplicate a second list. Expose a small `pub`
   helper (e.g. `parse::is_delete(line) -> bool`, or a
   `parse::classify_command(line)`) and have `restore::classify` call it.
4. No regression: existing `classify` / `build_ops` tests pass unchanged;
   `shred`, plain `rm`, and non-deletes keep their class.
5. Pure and offline, like the rest of `plan` (no spawn, no fs read);
   depth-bounded recursion.

## Architecture

- `src/journal/restore.rs` — `classify` (171); callers are `build_ops` (121,
  which sets `Op.class`), and the module's tests.
- `src/journal/parse.rs` — the 077 `WRAPPERS` table (`Wrapper` /
  `WrapperPayload`) and `analyze_depth` / `plan_depth`; expose the reusable seam
  here so the wrapper list stays in one place (DC-103).
- DC-103 (the wrapper policy + the residual this closes), DC-065 (statement
  splitting), DC-024 (the journal and its snapshot heuristic).
- `src/agent/mod.rs` `is_destructive` / `is_read_only_command` — the third,
  *wider* classifier; out of scope here, but if the trio drifts again it is worth
  a shared seam.

## Requirements

1. Reuse `parse.rs`'s wrapper table — no second wrapper list.
2. Any-statement-deletes ⇒ `Delete`; document the rule.
3. No `unwrap`/`expect` in production paths; no OS dependency (this is pure).
4. A line that cannot be parsed keeps today's `Modify` (the safe default).
5. Unit tests in the 077 style for each wrapper family, plus negatives.

## Implementation plan

1. Add `pub fn is_delete(line: &str) -> bool` (or similar) to `parse.rs`,
   reusing `WRAPPERS` and the statement walk.
2. Rewrite `restore::classify` to call it; keep the `rm`/`shred` fast path if it
   still reads cleanly.
3. Tests: the wrapper matrix (positive + negative), a compound line, and the
   unparsable default.
4. Docs: close the residual in DC-103 (or a short new DC); CHANGELOG `### Fixed`.

## Open questions

- None blocking. The any-statement rule (criterion 2) is the only judgement call;
  this card recommends it and records the choice in the DC.

## Definition of done

- [x] Code written and run; all tests pass; `cargo fmt --check` clean
- [x] Single wrapper table (no duplication)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Version bumped (bugfix → `z`)
- [x] ADR updated (DC-103 residual closed, or a short DC)
- [x] Card moved to `tasks/done/`

## References

- Card 077 / DC-103 (the residual), `tasks/done/077-track-through-wrappers.md`.
- `src/journal/restore.rs` (`classify` 171, `build_ops` 121),
  `src/journal/parse.rs` (`WRAPPERS`).
- `src/agent/mod.rs` (`is_destructive` / `is_read_only_command`).
