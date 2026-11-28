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

- [ ] Code written and run (smoke verified; a fixture test for the seam)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected (portable seams; no `unwrap`)
- [ ] New options reachable from `:settings` if any are added (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (feature → `y`)
- [ ] ADR for the preflight policy
- [ ] Task card moved to `tasks/done/`

## References

- `BR-012` (the report), DC-025 (portability), DC-034 (single artifact),
  DC-050 (parity), DC-062/DC-063 (the runtime and the memory policy), card 073.
- `src/sidecar/llamacpp.rs` (`download_file` 748, `download_model` 730,
  `CuratedModel` 82-134), `src/sidecar/release.rs` (`install` 189),
  `src/wizard/llm.rs` (160, 178).
