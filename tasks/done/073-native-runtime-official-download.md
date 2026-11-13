# 073 — The native runtime is the official llama.cpp build for the detected GPU

- **Type**: feature (owner-reported defect: the local model silently ran on the CPU)
- **Phase**: Phase 4
- **MODEL**: deepseek-cloud (Opus-level work done in the PLANNER session; subagent not used)
- **Origin**: owner report (2026-11-13): "Jag körde precis ett test med native
  gemma och det visar sig att vår llama.cpp kör på cpu inference. Det är en bra
  fallback, men vi MÅSTE ju detektera vad som finns. cuda om det finns
  tillgängligt roc om det finns. Intels motsvarighet likaså, metal på os x och i
  sista skället cpu inference. Varför görs inte detta? Och kan vi lösa det?"
  plus the follow-up decisions: no backend picker ("vi ska inte ha någon
  'opt-in'. Vi bestämmer något och kör på det"), GPU speed and correctness over
  download size, and no fallback or own build ("ingen fallback... Behåll ingen
  egen").

## Description

DC-053 built a portable CPU-only `llama-server` and embedded it. On real
hardware that means the local model always ran on the CPU. The runtime is now
the **official per-backend release archive** for whatever the machine has, and
the choice is a consequence of detection, not a question.

Acceptance criteria:

- GPU detection on all three platforms: Metal (macOS), Vulkan (Linux,
  Windows) when a GPU vendor and the Vulkan loader are present, CPU otherwise.
- The official `b12345` archive for the chosen flavor is downloaded
  (resumable, cancellable), **sha256-verified before unpacking**, and unpacked
  safely; a mismatch removes it.
- No embedded server, no `build.rs` embed contract, no
  `scripts/build-llama.sh`/`.ps1`, no packaged-binary fallback: an explicit
  `BASHER_LLAMA_SERVER` (development/tests) or the installed runtime.
- The flavor and the release tag are part of the state, so a flavor change
  restarts the server.
- `-ctk q8_0 -ctv q8_0` and a `--fit-ctx` floor; the *effective* context is
  read back from the server's `/props` and used for accounting.
- The wizard and `:settings` show the detection, the runtime's state, and can
  install it; leaving `native` stops the server and frees the VRAM.

## Architecture

- `src/sidecar/gpu.rs` — the detection seam: pure rules (`flavor_for`,
  parsers) unit-tested against fixtures, `cfg`-gated probes per platform, and
  `detection()` (a `OnceLock`, so the probe runs once per process).
- `src/sidecar/release.rs` — the pinned catalog (10 assets, name + bytes +
  sha256 + packing), the resumable verified download (shared with the GGUF
  downloader), the traversal-safe unpack (tar.gz; zip for Windows), and the
  promote-into-place install.
- `src/sidecar/llamacpp.rs` — the lifecycle, now fed by the resolved runtime;
  `server_args` gains the KV flags and the fit floor; `server_props`/`parse_props`
  read the served context.
- `src/app.rs`, `src/wizard/llm.rs`, `src/settings/mod.rs` — pass the flavor,
  install the runtime, show the state, and free the VRAM on a mode change.

## Requirements

1. `resolve_binary` returns the installed runtime or a clear error (no
   fallback), and the error names the flavor and its size.
2. The digest is verified before any entry is written; an entry path with `..`
   or an absolute path is refused; the promoted directory must contain
   `llama-server`.
3. `LlamaState` carries the flavor; reuse requires model, requested context and
   binary id (tag + flavor + size) to match.
4. The turn's config gets the *effective* context from `/props`, not the
   request.

## Implementation plan

1. `gpu.rs` (detection + rules + parsers) and `release.rs` (catalog +
   download + verify + unpack).
2. Generalise the GGUF downloader into `download_file` and reuse it.
3. Re-point `llamacpp.rs`; delete the embed path, `build.rs` and the build
   scripts; add the `zip` dependency for the Windows archive.
4. Wire the flavor through `app.rs`; add the teardown on a mode change.
5. `scripts/pin-llama.sh` to refresh the catalog from the release API.
6. Verify end to end with the real (small) macOS archive.

## Open questions

- Windows (tier 3, card 062) is wired but untested: the flavor choice, the zip
  unpack and the WMI probe have fixtures and a code path, and the catalog pins
  the assets, but no Windows machine ran it.

## Definition of done

- [x] Code written and run (the real macOS runtime downloaded, verified,
      unpacked and asked for its devices)
- [x] All affected tests pass (`cargo fmt --check` clean)
- [x] CONVENTIONS.md rules respected (no `unwrap`/`expect` in production paths,
      the portability seams hold, English everywhere)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-062; DC-053 marked superseded)
- [x] Task card moved to `tasks/done/`

## Verification

- `cargo test`: 1222 passed, 0 failed, 3 ignored. New units: the catalog
  (completeness, unique keys/styles, digests, zip-vs-targz, the release URL),
  the flavor matrix (mac/Linux/Windows × arm64/x64 × GPU/loader/neither), the
  probe parsers (`nvidia-smi`, DRM vendor ids, WMI, `--list-devices`), unsafe
  archive paths, a real tar.gz unpack + promotion, the `/props` parser, the
  state round trip with the flavor, and the updated `server_args` contract.
- The real end-to-end check (ignored by default, ~35 s):
  `cargo test -- --ignored real_runtime_install` downloaded the pinned
  16.9 MB `llama-b12345-bin-macos-arm64.tar.gz`, verified its digest, unpacked
  it (41 MB on disk) and ran `--version` → `version: 0.9.0-dev (build 12345,
  commit 2a4daf0e0)` and `--list-devices` → `MTL0: Apple M2 (12124 MiB,
  12123 MiB free)`. The verified archive stays cached in
  `…/llama/runtime/.archives/`.
- `./scripts/pin-llama.sh` against the live API reports `0 asset(s) updated`
  (the catalog matches the release metadata exactly).
- The GGUF end-to-end run stays out of scope on this machine (the owner's
  network): `scripts/smoke_llama_real.py` points at a downloaded runtime or
  `BASHER_LLAMA_SERVER`.
- A PTY probe (`probe_native_settings.py`, in the session's temp dir) opens
  `:settings` with `llm.mode: native` and shows the real copy: `AI mode — Local
  (managed) · Apple M2 (Metal)` and `Local model — Gemma 4 E2B (QAT Q4) (2.6 GB)
  · ~4.3 GB RAM · tools · Metal build not installed`. The probe isolates
  `XDG_STATE_HOME`, so it cannot see the runtime installed in the real state
  directory and falls back to the detection summary; in a normal run the mode row
  shows the *server's own* device line instead (the same
  `--list-devices` call the verification above produced, cached per process:
  `MTL0: Apple M2 (12124 MiB, 12123 MiB free)`). Six checks, all passing.
- Smokes re-run after the change: `smoke_settings_parity` 13/13,
  `smoke_app_mode` 15/15, `smoke_ai_output` 5/5, `smoke_wizard_fetch` 11/11,
  `smoke_wizard_searxng` 14/14, `smoke_splash` 9/9, `smoke_chrome` 4/4.

**Completed 2026-11-13.**
