# Plan: 073 — the native llama.cpp runtime is an official per-backend download

- **Cards**: `073` (runtime: detection, download, unpack, start, teardown) and
  `074` (policy: VRAM → model + context, KV read-back). DC-062 supersedes
  DC-053. Both cards can land together; 074 may follow.
- **Owner's decisions**: detect at runtime, show what was found, let the user
  approve, download the right official binary from llama.cpp. NVIDIA, AMD,
  Intel, Metal; no GPU → CPU. **No opt-in, no backend picker** ("vi bestämmer
  något och kör på det"). Fast and smooth on GPU, bug-free above all, even when
  the download is bigger. Model + context preselected from detected VRAM,
  q8_0 KV cache, up to 128k context when the VRAM allows. `:settings` shows
  what is actually running; leaving Native stops the server and frees the VRAM.
  **No fallback, no own build**: no embedded `llama-server`, no
  `scripts/build-llama.sh`.
- **Backend policy (decided, told to the owner)**: **Metal on macOS, Vulkan on
  Linux and Windows**, CPU when no GPU. One code path, all three GPU vendors,
  one small archive each (17–38 MB). CUDA/ROCm/SYCL are deliberately not used
  (driver-version matrices, 640–800 MB of archives, a subset of AMD cards) —
  the catalog is data-driven, so a CUDA row is one table entry later.

## Pinned upstream facts (verified 2026-11-13 against the GitHub API)

Release tag **b12345** (= commit `2a4daf0e08d6a9b6993ee0d4a9a3cfc35a6f405c`)
has 38 assets, each with a sha256 `digest` from the API. The archive is a
directory of shared libraries (`@rpath` on macOS, `$ORIGIN` on Linux), so the
install unit is a folder and the server runs in place. The macOS arm64 asset
was verified on this machine: `llama-server --version` → `build 12345,
commit 2a4daf0e0`, `--list-devices` → `MTL0: Apple M2` + `BLAS: Accelerate`.

Pinned catalog (name → sha256, sizes from the API):

| flavor | asset | MB | sha256 |
|---|---|---|---|
| metal-arm64 | `llama-b12345-bin-macos-arm64.tar.gz` | 16.9 | `2f12877f…bed3e` |
| metal-x64 | `llama-b12345-bin-macos-x64.tar.gz` | 12.7 | `6439961e…b7b91` |
| vulkan-x64 | `llama-b12345-bin-ubuntu-vulkan-x64.tar.gz` | 36.2 | `d2e3b22a…bf8cc` |
| vulkan-arm64 | `llama-b12345-bin-ubuntu-vulkan-arm64.tar.gz` | 29.5 | `b79ab97e…b48a7` |
| vulkan-win-x64 | `llama-b12345-bin-win-vulkan-x64.zip` | 38.1 | `f9bb0fc7…997e` |
| vulkan-win-arm64 | `llama-b12345-bin-win-vulkan-arm64.zip` | 26.0 | `06f32ab7…4fe2` |
| cpu-x64 | `llama-b12345-bin-ubuntu-x64.tar.gz` | 23.3 | `a52339d1…c308` |
| cpu-arm64 | `llama-b12345-bin-ubuntu-arm64.tar.gz` | 19.0 | `128e31e1…935b` |
| cpu-win-x64 | `llama-b12345-bin-win-cpu-x64.zip` | 25.1 | `e941d57b…c1d9` |
| cpu-win-arm64 | `llama-b12345-bin-win-cpu-arm64.zip` | 13.5 | `4ad048af…d45e` |

The full digests live in the code table (`src/sidecar/release.rs`), and
`scripts/pin-llama.sh <tag>` refreshes the table from the same API.

## Module layout

```
src/sidecar/gpu.rs      detection seam (pure parsing + a cfg-gated probe)
src/sidecar/release.rs  pinned catalog, resumable+verified download, safe unpack
src/sidecar/llamacpp.rs lifecycle (kept), now fed by the resolved runtime
```

- **`gpu.rs`** — `Detected { vendor: Vendor, name: String, vram_bytes: Option<u64> }`
  and `Flavor { Metal, Vulkan, Cpu }`. The pure half parses probe output
  (unit-tested with fixture strings); the real probe is `cfg`-gated, the same
  pattern as `hud/ram.rs` and `pty::cwd_of`:
  - macOS: Metal whenever the arch matches an asset (always on Apple Silicon;
    x64 assets exist for Intel Macs). Name/VRAM from `system_profiler`-style
    data is *not* required — `--list-devices` after install is the truth we
    show; detection only needs the arch.
  - Linux: `nvidia-smi --query-gpu=name,memory.total --format=csv,noheader`,
    `rocm-smi`/`/sys/class/drm/card*/device/vendor` (0x10de, 0x1002, 0x8086)
    for the device line, and `libvulkan.so.1` presence (via `ldconfig -p` or the
    loader path) to decide Vulkan vs CPU.
  - Windows: `powershell -NoProfile -Command "Get-CimInstance Win32_VideoController | ..."`
    (tier 3, card 062 — the code path exists, the probe is untested here).
- **`release.rs`** — `Release { tag, flavor, asset, sha256, bytes }` and
  `runtime_dir()` = `state_dir()/llama/runtime/<flavor>-<tag>/`. Download to
  `<asset>.part` with a Range resume (the GGUF downloader's pattern), verify
  the sha256 **before** extracting, unpack into a staging dir, check every
  entry stays inside it (`enclosed_name`/`unpack_in`), then rename into place.
  `.tar.gz` through the existing `flate2`+`tar`; `.zip` through a new
  `zip` dependency (`default-features = false, features =
  ["deflate-flate2"]`, which reuses flate2's Rust backend and keeps libz out of
  the static musl build).
- **`llamacpp.rs`** — remove `EMBEDDED_SERVER`, `include_bytes!`,
  `extract_embedded`, `embedded_binary`; delete `build.rs` and its
  `BASHER_LLAMA_*` env contract. `resolve_binary` becomes: `BASHER_LLAMA_SERVER`
  (dev/tests) → the installed runtime for the decided flavor → a clear error
  that says to install it (no fallback). `LlamaState`/`binary_id` gain the
  flavor + tag, so a flavor change restarts the server.

## Startup contract

`server_args` gains `-ctk q8_0 -ctv q8_0` and `--fit-ctx 8192`, and keeps a
*requested* `-c` (the model's max, capped at 128k). **llama.cpp's `--fit` is on
by default**, so we never compute the VRAM for the context ourselves: we request
generously, let the server cap it, then read the truth from the server's
`/props` (`default_generation_settings.n_ctx`) and use that as the effective
context for the client's accounting, ring, and compaction. `-ngl` stays at its
auto default.

## Policy (074)

Usable VRAM → model + requested context, on top of the pinned weights and the
q8_0 KV math (~0.5 GB per 128k for E2B, ~1 GB for E4B):

| usable VRAM | model | requested ctx |
|---|---|---|
| ≥ 9.5 GB | Qwen 3.5 9B | 128k |
| ≥ 5.5 GB | Gemma 4 E4B | 128k |
| ≥ 3.8 GB | Gemma 4 E2B | 128k |
| < 3.8 GB | E2B | lower, `--fit` decides; warn and offer an endpoint |

The consent copy names the detection, the chosen flavor and its size, the
model, and the context ("your GPU has N GB → Vulkan build (36 MB) → E4B at
128k").

## Teardown

Leaving Native (external endpoint, AI off, or quitting) calls
`LlamaSidecar::terminate()`: SIGTERM to the process group, wait `SHUTDOWN_GRACE`,
SIGKILL if needed, remove the state file — so the VRAM is actually freed.
`:settings` shows the live truth (flavor, device, port, model, effective ctx,
KV type, runtime path + size) and a "stop the local model" action.

## Verification (no multi-gigabyte download on this machine)

- Unit tests: catalog completeness/uniqueness/sha256 shape, flavor choice per
  arch, probe-output parsing fixtures, `/props` parsing, path-traversal
  rejection, resume, checksum mismatch, flavor-change restart, the new
  `server_args` contract.
- A **real 17 MB download** of the macOS metal runtime against the pinned
  digest: verify → unpack → `--list-devices` prints `MTL0` → `--version` prints
  build 12345. No GGUF (the owner's network is slow; the model test runs on
  another machine).
- `cargo test`, `cargo fmt --check`, `cargo build --release`; the existing
  `smoke_llama_real.py` gains a `--server` path for a downloaded runtime and
  stays skipped without one.