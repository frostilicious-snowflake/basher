# 136 — Check free disk before a model download, and memory before the local LLM starts

- **Type**: feature (a preflight gate for the local runtime)
- **Phase**: Phase 4 — the native runtime / sidecar surface (card 073 / DC-062).
- **Severity**: S3 — a rough edge: a multi-gigabyte download can fill the disk,
  and the local model can be started with too little RAM/VRAM; both fail late and
  confusingly instead of warning up front.
- **Origin**: `BR-012` (2026-11-18, owner request) — "before downloading an LLM
  model there is no check that there is ample free disk space, and before
  spinning up `llama.cpp` + the local model there is no check that there is
  enough RAM/VRAM … warn or refuse when it is not there."

## Description

Reasoned from the code (no reproduction steps in the report — "not known yet"):

- **No free-disk check before a download.** `download_file`
  (src/sidecar/llamacpp.rs:748) creates the parent directory
  (`fs::create_dir_all(parent)`, 770) and starts the transfer; its only preflight
  is "the final file already has the expected byte count" (756). Nothing compares
  the model/runtime size against the filesystem's free space. Entry points:
  the wizard's `LlamaDownload::start` → `download_model`
  (src/wizard/llm.rs:178, 160), the settings model picker, and the runtime
  archive install (src/sidecar/release.rs:189).
- **No memory check before the server starts.** `LlamaSidecar::ensure_running_inner`
  (src/sidecar/llamacpp.rs:518) spawns the server
  (`Command::new(&binary)…spawn()`, 586-608) after only picking a free port and
  computing `server_args` — no comparison against the machine's available RAM or
  VRAM. The model *choice* (`policy::choose`, src/sidecar/policy.rs:54) is a
  **VRAM fit** check against *detected total* GPU memory (a `Choice::fits`
  flag and a note, never a refusal — DC-063: "a small GPU is a note, not a
  refusal"); the **CPU build** (`vram_bytes: None`) has no memory gate at all.
- `src/hud/ram.rs` measures only Basher's **own** RSS (`current_rss_kb` 41,
  `tree_rss_kb` 187/223/325), not the machine's free memory — there is no
  "available RAM" helper to reuse. `gpu.rs` reports detected VRAM (`vram_bytes`,
  182) but not *free* VRAM.

Acceptance criteria:

1. Before a model/runtime download, the app checks free disk space for the
   artifact (plus a margin) and **refuses** when it is short, naming the size
   needed, the space available, and **how much must be freed** (owner decision,
   2026-11-19).
2. Before starting `llama.cpp` + the local model, the app checks available
   RAM (CPU build) or **detected total VRAM** (GPU build — owner decision: total
   is the usable signal; free VRAM is unreliable) against the model's requirement
   and **refuses**, again naming the numbers.
3. The check is a preflight — it never replaces the existing failure paths, and a
   machine whose platform cannot answer "how much is free" degrades to today's
   behaviour (no false refusal), the same rule as `shell_owns_foreground`
   (src/terminal/pty.rs:508).
4. The behaviour is reachable from `:settings` (configuration parity, DC-050) if
   a threshold/policy becomes configurable.

## Architecture

- `src/sidecar/llamacpp.rs` — `download_file` (748) / `download_from_url` (924)
  and `download_model` (730); `ensure_running_inner` (518) and the spawn
  (586); `CuratedModel` with `download_bytes`, `ram_bytes_8k`, `vram_bytes_128k`
  (82-134) — the requirement figures already modelled.
- `src/sidecar/policy.rs` — `choose` (54), `Choice::fits` (38): the existing
  VRAM-fit *note*; a refusal belongs here or at the start gate, not both.
- `src/sidecar/release.rs` — `install` (189) for the runtime archives.
- `src/sidecar/gpu.rs` — `vram_bytes()` (182) (detected, not free); the GPU probe.
- `src/hud/ram.rs` — the RSS seam (Linux `/proc`, macOS `sysctl`, Windows
  GetProcessMemoryInfo) — the place a machine-level "free RAM" helper would live,
  or a new `src/sidecar` seam.
- DC-025 (portability seams), DC-062 (the pinned llama.cpp build), DC-063 (the
  model/context from detected memory), DC-050 (parity).

## Requirements

1. Free-disk: a portable seam (unix `statvfs`/`fstatvfs` or `fs2`-style; Windows
   `GetDiskFreeSpaceEx`) returning free bytes for the install root; compare
   against `candidate.download_bytes` (model) or the archive size (runtime) plus
   a margin.
2. Free RAM / total VRAM: a portable seam for available memory (Linux
   `/proc/meminfo` `MemAvailable`, macOS `sysctl hw.memsize` minus wired/used or
   `host_statistics64`, Windows `GlobalMemoryStatusEx`). For the GPU build the
   signal is **detected total VRAM** (`gpu::vram_bytes`, today's `policy::choose`
   input) — not free VRAM. Compare against the candidate's `ram_bytes_8k` (CPU)
   / `vram_bytes_128k` (GPU).
3. Policy: **refuse** (owner decision, 2026-11-19) with the exact deficit — no
   confirmation path in v1. Keep DC-063's "a note, not a refusal" for *model
   choice*; the new gate is about *running* (and downloading).
4. All new OS reads live behind the seam (no inline `/proc`, `sysctl`, or
   `Windows API` elsewhere); a host that cannot answer returns "unknown" and does
   not refuse.
5. GPU capability comes from the platform's own tool (`nvidia-smi`, etc.) —
   Basher does **not** bundle vendor tools. When the tool is missing or cannot
   answer, report the honest "unknown" (naming the missing tool where useful,
   e.g. "nvidia-smi not found") and do **not** refuse (owner decision,
   2026-11-19).

## Implementation plan

1. Add the free-space and available-memory seams (with unit tests against
   fixture strings, the `parse_*` pattern `gpu.rs` already uses).
2. Wire the disk check into `LlamaDownload::start` / `download_model` (before the
   first byte) and the settings picker; surface the numbers in the wizard's
   progress line and a settings status line.
3. Wire the memory check into `ensure_running_inner` before the spawn (and/or at
   the model-selection step that already computes the requirement).
4. Refuse (owner decision, 2026-11-19) with the exact deficit: the disk gate
   says how much to free; the memory gate names the shortfall. If a threshold is
   configurable, add the `:settings` row (DC-050).
5. Tests: a fixture where free < needed refuses/warns; free ≥ needed proceeds;
   the "cannot answer" host does not refuse.

## Resolved (owner, 2026-11-19)

- **Refuse, and name the shortfall.** The disk gate refuses and tells the user
  how much space to free; the memory gate refuses and names the numbers. Not a
  mere warning.
- **Total VRAM is the signal** — detected total, not free VRAM (today's
  `policy::choose` input is enough). Free-RAM only on the CPU build.
- **Do not bundle vendor detection tools.** GPU capability comes from the
  platform's own tool (`nvidia-smi`, etc.); when it is missing, report the honest
  "unknown" (naming the missing tool where useful) and do not refuse.

Still open (implementer decides): margins/headroom and the exact requirement
figures (the `CuratedModel` numbers plus KV cache + graph are the basis).

## Definition of done

- [ ] Code written and run (smoke verified; a fixture test for each seam)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected (portable seams; no `unwrap`)
- [ ] New options reachable from `:settings` if any are added (DC-050)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (feature → `y`)
- [ ] ADR for the preflight policy
- [ ] Task card moved to `tasks/done/`

## References

- `BR-012` (the report), DC-025 (portability), DC-062/DC-063 (the runtime and the
  memory policy), DC-050 (parity), card 073 (the runtime download).
- `src/sidecar/llamacpp.rs` (`download_file` 748, `ensure_running_inner` 518,
  `CuratedModel` 82-134), `src/sidecar/policy.rs` (`choose` 54),
  `src/sidecar/gpu.rs` (`vram_bytes` 182), `src/hud/ram.rs`,
  `src/sidecar/release.rs` (`install` 189), `src/wizard/llm.rs` (160, 178).
