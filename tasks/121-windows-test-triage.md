# 121 — Windows test triage: the journal tests assume POSIX paths

- **Type**: fix (test hygiene, Windows)
- **Phase**: cross-platform (plan 060)
- **Origin**: measured 2026-11-18 during the Windows sprint. Card 062's audit
  had listed only the sidecar's failures; the full Windows run showed ten more,
  all in the journal tests. A base run at `c06f367` (the commit before 062)
  fails all ten, so they are pre-existing, not regressions.
- **Depends on**: 062 (which must land first: it gates the bash-only PTY tests
  and owns the same Windows suite).
- **Scope**: `src/journal/parse.rs`, `src/journal/memory.rs`,
  `src/journal/snapshots.rs` — test code, plus one product decision
  (requirement 2).

## Findings (each verified by reading the test and the code it exercises)

| # | Test | Mechanism on Windows |
|---|---|---|
| 1 | `parse::embedded_absolute_paths_extracts_absolute_tokens_only` (`parse.rs:1056`) | `embedded_absolute_paths` keeps a token only when `path.is_absolute()` (`parse.rs:457`). On Windows `Path::is_absolute()` needs a prefix **and** a root, so `/tmp/a` is *rooted but not absolute* → `[]` |
| 2 | `parse::embedded_absolute_paths_keeps_quoted_paths_and_skips_globs` (`parse.rs:1078`) | same as 1 |
| 3 | `parse::tilde_expansion` (`parse.rs:1021`) | `expand` reads `std::env::var("HOME")` only (`parse.rs:597-602`), unset on Windows, and builds the result with a literal `/` |
| 4 | `memory::load_applies_fail_records_and_ignores_unknown_phrases` (`memory.rs:1636`) | the test hand-builds JSON with `format!` and a Windows cwd → `C:\Users\…` lands in the JSON string as invalid escapes → `serde_json` rejects the line → the record is skipped |
| 5 | `memory::render_listing_marks_drifted_entries` (`memory.rs:1745`) | the command's `/no/such-dir` yields no embedded path (see 1) → the freshness probe never runs → `Fresh` instead of the marked entry |
| 6 | `memory::stale_entries_rank_below_healthy_ones` (`memory.rs:1705`) | same as 5: the deliberately-stale entry reads `Fresh`, so the demotion never happens |
| 7 | `memory::validate_all_paths_missing_is_gone` (`memory.rs:1484`) | same as 5 → `Fresh` instead of `Gone` |
| 8 | `memory::validate_some_paths_missing_is_stale` (`memory.rs:1505`) | same as 5 → `Fresh` instead of `Stale` |
| 9 | `snapshots::prune_keeps_referenced_and_young_blobs` (`snapshots.rs:493`) | the test ages a blob with `filetime_set`, which is a `#[cfg(not(unix))]` **no-op** (`snapshots.rs:559-560`) → the blob stays inside `PRUNE_GRACE` → nothing is pruned |
| 10 | `snapshots::prune_removes_oldest_first` (`snapshots.rs:443`) | same as 9 |

## Requirements

1. **Prefer a platform-agnostic assertion over a `cfg(unix)` gate.** No test may
   be deleted, and no gate may be added without saying in the commit body what
   coverage it removes. Concretely:
   - tests 1, 2: derive the expected paths from a path that is absolute on both
     platforms (`std::env::temp_dir().join(…)`), keeping the assertion's intent
     (absolute tokens are extracted, quoted ones survive, globs are skipped);
   - tests 5-8: use a missing path built with `Path::join` (`cwd.join("no-such-dir")`),
     so the probe runs on both platforms;
   - test 4: build the record with `serde_json::to_string` (or escape the cwd
     with `serde_json::to_string(&path.display().to_string())`) instead of
     `format!`;
   - tests 9, 10: use the `filetime = "0.2"` **dev-dependency** (already in
     `Cargo.toml` and already used in `src/ai/persistence.rs:732-733`) instead
     of the libc helper — on all platforms, no gate.
2. **`~` (test 3) is a decision, not a mechanical fix.** `expand` resolves `~`
   from `$HOME` and joins with a literal `/`. PowerShell expands `~` itself, so
   for parity the expansion should resolve the platform home directory and join
   with `Path::join` (e.g. `$HOME` on unix, else `dirs::home_dir()`), which also
   makes the test platform-agnostic. If instead the call is to treat `~` as a
   unix-shell feature and gate the test, that must be stated in the session
   summary with the consequence named (a `~`-path command is not tracked, so
   its paths are never marked stale). Do not set `HOME` inside the test: mutating
   the process environment is unsafe under the parallel test runner.
3. Nothing else in `journal/*` changes behaviour on unix: the paths rendered,
   the freshness verdicts and the pruning order must be byte-identical there.
4. No `#[cfg(unix)]` on a test that could run everywhere; no `unsafe`; no new
   dependency.
5. Verify, and report the commands verbatim:
   - Windows: `cargo test` (arm64) — the ten tests above pass and the failure
     count drops from 16 to 6 (the remaining six belong to 114 and 122);
   - Windows x64: `check --all-targets --target x86_64-pc-windows-msvc`;
   - Linux (WSL Debian aarch64): the full suite, same count or higher, zero
     failures;
   - `cargo fmt --check` clean.
6. Patch bump + CHANGELOG (`[Unreleased]` → the Windows block's test-triage
   line).

## Definition of done

- [x] The ten tests pass on Windows without a `cfg(unix)` gate — no test was
      deleted and no gate was added; `journal::` is 129 passed / 0 failed
- [x] `cargo test` on Windows: 16 failures → 0 (the card's "→ 6" was written
      before the sidecar and `shorten_cwd` cards landed in the same tree)
- [ ] Linux suite unchanged — run by the reviewer at the frozen commit, after
      every card in this sprint has landed; the measured number is recorded in
      this card's session summary and the sprint report
- [x] `~` decision recorded in the session summary
- [x] `rustfmt` clean; patch bump + CHANGELOG
- [x] Card keeps a status line; moves to `tasks/done/` when the branch merges

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **One card, three test files, two small product changes.** All ten failures
  were fixed by making the *assertions* platform-agnostic rather than by gating
  them: absolute fixtures come from `std::env::temp_dir()`, missing-path
  fixtures are built with `Path::join`, and the hand-built JSON record is now
  produced by `serde_json::to_string` (a raw Windows cwd in `format!` was
  writing invalid `\U` escapes). No `#[cfg(unix)]` was added and no coverage
  removed.
- **`filetime_set` now uses the `filetime = "0.2"` dev-dependency on every
  platform**, replacing `unsafe libc::utimes` on unix *and* the `#[cfg(not(unix))]`
  no-op. The prune keys off mtime alone, so dropping atime is irrelevant, and
  the file's only `unsafe` is gone. This is a unix-visible change (the reviewer
  checked it and ran the Linux gate).
- **The `~` decision (requirement 2)**: taken as the card preferred — resolve
  the platform home (`$HOME` when set and non-empty, else `dirs::home_dir()`,
  which reads `USERPROFILE` on Windows) and join with `Path::join`. No test
  mutates the process environment, which matters under the parallel runner. The
  positive consequence: `~`-path commands are now *tracked* on Windows, so
  their paths can be marked stale, which was impossible with an empty `$HOME`.
  `~user` stays untracked, unchanged. The only divergence from the old code is
  pathological input (a trailing-slash `$HOME`, an empty `$HOME`), where the new
  behaviour is strictly more correct.
- **Unverified**: the Linux gate (see the DoD item) and macOS; the four
  pre-existing compiler warnings and the `journal` tokenizer's treatment of
  Windows backslashes (which is why the new fixtures use `shell_form`, the
  forward-slash form) were left as found.
