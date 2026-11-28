# 136 — Check free disk before a model download (and a runtime install)

- **Type**: feature (a preflight gate for the local runtime)
- **Phase**: Phase 4 — the native runtime / sidecar surface (card 073 / DC-062).
- **Severity**: S3 — a rough edge: a multi-gigabyte download can fill the disk
  and fail late, after the transfer, instead of warning up front.
- **Origin**: `BR-012` (2026-11-18, owner request) — "before downloading an LLM
  model there is no check that there is ample free disk space … warn or refuse
  when it is not there."

## Description

`download_file` (src/sidecar/llamacpp.rs:748) creates the parent directory
(`fs::create_dir_all(parent)`, 770) and starts the transfer; its only preflight
is "the final file already has the expected byte count" (756). Nothing compares
the model/runtime size against the filesystem's free space, so a disk that fills
mid-download produces a late, confusing failure. Entry points: the wizard's
`LlamaDownload::start` → `download_model` (src/wizard/llm.rs:178, 160), the
settings model picker, and the runtime archive install (`src/sidecar/release.rs`
`install`, 189).

Acceptance criteria:

1. Before a model/runtime download, the app checks free disk space for the
   artifact (plus a margin) and **refuses** when it is short, naming the size
   needed, the space available, and **how much must be freed** (owner decision,
   2026-11-19).
2. The check is a preflight — it never replaces the existing failure paths, and a
   machine whose platform cannot answer "how much is free" degrades to today's
   behaviour (no false refusal), the same rule as `shell_owns_foreground`
   (src/terminal/pty.rs:508).
3. It is reachable from `:settings` (configuration parity, DC-050) if a
   threshold/margin becomes configurable; the v1 gate adds none.

## Architecture

- `src/sidecar/llamacpp.rs` — `download_file` (748) / `download_from_url` (924)
  and `download_model` (730); `CuratedModel` with `download_bytes`,
  `ram_bytes_8k`, `vram_bytes_128k` (82-134) — the sizes already modelled.
- `src/sidecar/release.rs` — `install` (189): the pinned runtime archive size is
  `Asset.bytes`.
- `src/wizard/llm.rs` — `LlamaDownload::start` (178) / `download_model` (160).
- DC-025 (portability seams), DC-034 (single artifact), DC-050 (parity), DC-062
  (the pinned llama.cpp build), card 073 (the runtime download).

## Requirements

1. Free-disk: a portable seam (unix `statvfs`/`fstatvfs`; Windows
   `GetDiskFreeSpaceEx`) returning free bytes for the install root; compare
   against `candidate.download_bytes` (model) or `Asset.bytes` (runtime) plus a
   margin.
2. Policy: **refuse** (owner decision, 2026-11-19) with the exact deficit — the
   gate says how much to free. No confirmation path in v1.
3. All new OS reads live behind the seam (no inline syscall/Windows API
   elsewhere); a host that cannot answer returns "unknown" and does **not**
   refuse.
4. Keep `policy::choose`'s existing VRAM-fit **note** (DC-063) untouched — this
   card does not add or change any memory gate (owner decision, 2026-11-28).

## Implementation plan

1. Add the free-space seam with unit tests against fixture strings (the
   `parse_*` pattern `gpu.rs` already uses).
2. Wire the check into `LlamaDownload::start` / `download_model` (before the
   first byte) and the settings picker; surface the numbers in the wizard's
   progress line and a settings status line.
3. Refuse with the exact deficit (how much to free). If a margin is
   configurable, add the `:settings` row (DC-050).
4. Tests: free < needed refuses; free ≥ needed proceeds; the "cannot answer"
   host does not refuse.

## Resolved (owner, 2026-11-28)

- **Disk gate: keep.** Refuse before the first byte, naming the shortfall.
- **Memory gate: dropped.** There is **no** RAM/VRAM preflight before starting
  `llama.cpp` + the local model; if the model cannot be loaded, the runtime's own
  error is enough (owner decision). The earlier requirement to detect RAM/VRAM
  and refuse is removed. DC-063's "a small GPU is a note, not a refusal" in
  `policy::choose` is unchanged.

Still open (implementer decides): the margin/headroom and the exact requirement
figures (the `CuratedModel` numbers plus KV cache + graph are the basis).

## Definition of done

- [x] Code written and run (smoke verified; a fixture test for the seam)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected (portable seams; no `unwrap`)
- [x] New options reachable from `:settings` if any are added (DC-050 — none added)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped (feature → `y`: 0.29.11 → 0.30.0)
- [x] ADR for the preflight policy (DC-115)
- [x] Task card moved to `tasks/done/`

## Implementation notes (as built, 2026-11-28)

- **The seam is `src/sidecar/disk.rs`** (new; declared in `sidecar/mod.rs`, added to
  the DC-025 named-seam list in `DECISIONS.md` §10). `free_bytes(path)` walks up to
  the nearest existing ancestor and returns the bytes available to the caller —
  `statvfs` (`f_bavail × f_frsize`, falling back to `f_bsize`) on unix,
  `GetDiskFreeSpaceExW`'s `lpFreeBytesAvailableToCaller` on Windows — or `None`
  ("the host cannot answer") elsewhere. The rule is the pure `decide(needed, margin,
  free)`; `check(path, needed, label)` formats the refusal. Unit-tested against
  fixture bytes (the `gpu.rs` `parse_*` pattern): the boundary, the exact deficit,
  saturation at `u64::MAX`, unknown-free is never a refusal, and the ancestor walk.
- **The call site is `download_file`** (`src/sidecar/llamacpp.rs`), right after the
  `.part`-promotion early return and before the client is built — the single choke
  point behind both the curated model (`download_from_url`) and the runtime archive
  (`release::install`). `needed` is `bytes.saturating_sub(start)`: a resumed `.part`
  already occupies its bytes, so only the remainder is still needed.
- **Policy (owner, 2026-11-28): refuse, don't warn; no RAM/VRAM gate.** The margin is
  the fixed `DOWNLOAD_MARGIN_BYTES = 512 MiB` (covers the runtime unpack, peak ≈ twice
  the archive, plus slack); no v1 configurable option, so DC-050 is untouched. A host
  that cannot report free space degrades to today's behaviour — never a refusal.
- **Message**: `locales/{en,sv}/app.ftl` key
  `disk-not-enough-space-for-label-needed-free-deficit` names the artifact, the size
  needed, the space free and the exact deficit. The wizard already renders it through
  its download-error line (`LlamaDownload`/`RuntimeDownload` show `err.to_string()`),
  so no wizard change was needed.
- **Cargo**: `windows-sys` gains the `Win32_Storage_FileSystem` feature (target-scoped;
  the unix build neither resolves nor links it).
- **Verified**: `cargo fmt --check` clean; `cargo build`/`--release` warning-free for
  this change (the pre-existing `src/hud/ram.rs:202 sum_tree` warning remains);
  `cargo test --bin basher` → 1602 passed / 1 failed / 4 ignored (the 1 is the known
  environment-only `sidecar::tests::sweep_reaps_an_orphaned_registry_entry`; +6 new
  `sidecar::disk` tests, all green); `scripts/i18n_check.py` OK (2 locales, 932 keys);
  `scripts/smoke_settings_parity.py` 15/15 passed. `scripts/smoke_model_cache_delete.py`
  B1/C1/C2 fail identically on the clean tree (verified via `git stash` + rebuild) —
  pre-existing and unrelated. No PTY smoke exercises the download itself (it needs a
  live HF/runtime server); the seam's fixture tests are the coverage.
- **Residual**: a *cached* runtime archive is unpacked without re-checking free space
  (the archive was verified at download time and the unpack is tens of MB); disk growth
  from another process mid-transfer is not predicted (the transfer's own size
  enforcement still catches a truncated stream). Both are recorded in DC-115.

## References

- `BR-012` (the report), DC-025 (portability), DC-034 (single artifact),
  DC-050 (parity), DC-062/DC-063 (the runtime and the memory policy), card 073.
- `src/sidecar/llamacpp.rs` (`download_file` 748, `download_model` 730,
  `CuratedModel` 82-134), `src/sidecar/release.rs` (`install` 189),
  `src/wizard/llm.rs` (160, 178).
