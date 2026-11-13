# 041 — "Native" means real: a managed llama.cpp sidecar with curated models

- **Type**: feature (owner, 2026-11-10: "No AI for now is 'no AI', simply Native
  is placeholder … We want the option for basher to run its own instance of
  llama.cpp with a few curated models (specifically gemma e4b and gemma e2b and a
  9b qwen model). We'll download the models directly from huggingface during
  installation.")
- **Origin**: owner; replaces the DC-016-era `LlmMode::Native` placeholder.
- **Status**: DONE (2026-11-13). ADR is **DC-053** — the card's original "DC-038"
  reference was stale (DC-038 is the AI text width). The card's "download a
  prebuilt release archive" plan was replaced by an owner decision to build
  llama.cpp from a pinned source; see DC-053.
- **Confirmed by the owner (2026-11-10)**: the three curated Gemma/Qwen GGUFs
  **do** support tool calling, so no further capability research is needed.

## Owner decisions (2026-11-13)

1. **Context size**: default 8k, editable in the wizard and `:settings`, with the
   RAM requirement shown ("Start default at 8k for all and show in the settings
   the RAM requirement.").
2. **Wizard model list**: Gemma E2B + E4B only; the 9B Qwen is `:settings`-only
   ("Gemma E2B + E4B only").
3. **Pre-selected model**: Gemma 4 E4B ("Gemma 4 E4B (Recommended)").
4. **Binary source**: build llama.cpp from a pinned source ourselves, embed it in
   the Basher binary for development/testing, and bundle it in the DMG/deb/MSI
   for release ("I maintain a pinned source of llama.cpp and compile it myself
   before shipping… embed in the basher binary, but the single binary is just for
   testing purposes. when we actually ship we'll bundle DMG, deb (with
   dependencies) and MSI installation.").
5. **Scope**: Linux x64 first, with a portable recipe for the other platforms
   ("Linux x64 now, portable recipe for the rest").

## Problem

`LlmMode::Native` meant **no AI at all** (`AiAvailability::from_config` mapped it
to `Disabled`), yet the wizard sold it as an embedded local model. Either it
becomes real or it goes.

## Design (DC-053)

**llama.cpp is a third sidecar, and the AI stack does not change.** `llama-server`
speaks the OpenAI API (`/v1/chat/completions`, `/v1/models`) and serves `/health`,
so Basher keeps a single LLM client path (a hard CONVENTIONS rule): at runtime
`llm.mode: native` resolves to `http://127.0.0.1:<port>/v1` with no API key.
Streaming, native tool calling (DC-015), ghost text, describe, and compaction all
work unchanged.

Mirrors the Open Terminal / SearXNG sidecars (DC-014, DC-037): dynamic free port,
state file `~/.config/basher/llama.json`, log `~/.local/state/basher/llama.log`,
install root `~/.local/state/basher/llama/`, reuse-if-healthy-and-same-model,
SIGTERM teardown on Basher exit, pre-warm at launch when the local model is
selected, process-wide lock, and no root anywhere.

### The binary (own build, not a prebuilt release)

- Pinned commit `2a4daf0e08d6a9b6993ee0d4a9a3cfc35a6f405c` (rolling build
  `b12345`), source tarball SHA-256 `1adacb82…`.
- `scripts/build-llama.sh` (Linux/macOS) and `scripts/build-llama.ps1` (Windows)
  build **only** `llama-server`: `LLAMA_BUILD_TOOLS=ON`, server/UI/OpenSSL/OpenMP/
  backend-DL off, `GGML_NATIVE=OFF` with a portable CPU baseline
  (`x86-64-v3` default, `v2`, or `--native` for development), stripped.
- `build.rs` embeds the artifact for development/testing (an empty stub when it
  is absent, so a normal `cargo build` still works). At runtime the binary-source
  seam resolves: `BASHER_LLAMA_SERVER` → a packaged `llama-server` next to the
  executable → Basher's managed install → the embedded bytes. Release packaging
  therefore replaces the embed without touching the sidecar.
- The card's original `.zip`/`llama-<build>-bin-ubuntu-x64` naming was wrong:
  the rolling releases ship `.tar.gz`, and the GitHub "latest" tag (`v0.9.0`) has
  no binaries at all.

### Curated models (downloaded from Hugging Face during setup)

| Model | Config id | Repo | File | Exact size | RAM ≈ at 8k |
|---|---|---|---|---|---|
| Gemma 4 E2B (QAT) | `gemma-4-e2b` | `unsloth/gemma-4-E2B-it-qat-GGUF` | `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` | 2,620,370,976 B (2.6 GB) | ~4.3 GB |
| Gemma 4 E4B (QAT) | `gemma-4-e4b` | `unsloth/gemma-4-E4B-it-qat-GGUF` | `gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf` | 4,215,695,776 B (4.2 GB) | ~6.4 GB |
| Qwen 3.5 9B (fable) | `qwen3.5-9b-fable` | `DavidAU/Qwen3.5-9B-The-Defiant-Fable-Uncensored-Heretic-NEO-IMATRIX-MAX-MTP-GGUF` | `Qwen3.5-9B-The-Defiant-Fable-Uncnr-Heretic-NEO-MAX-IQ4_NL.gguf` | 6,618,098,976 B (6.6 GB) | ~9.7 GB |

Download URL form: `https://huggingface.co/<repo>/resolve/main/<file>` (reqwest +
rustls, stream to disk with progress, resume with `Range`). The pinned
`Content-Length` is verified after every download; a partial `.part` file never
counts as installed.

### Server flags

```
llama-server --model <gguf> --host 127.0.0.1 --port <free> \
             --ctx-size <8k default, editable> --jinja --no-webui
```

`--jinja` enables the model's own chat template (required for tool calls).
Health is `GET /health` (503 while weights load, `ok` when ready).

## Requirements — outcome

1. ✅ The wizard's LLM screen offers three honest choices (endpoint, local model,
   no AI), and `:settings` cycles the same three.
2. ✅ The local list shows size, RAM estimate, and tool-calling support.
3. ✅ Downloads are visible, cancellable, and resumable; partial never installed.
4. ✅ The server starts with Basher and stops on exit; `:settings` and the Review
   screen show which local model is set.
5. ✅ A start failure names the log and points at retry / another model /
   `:settings`.
6. ✅ `llm.mode: native` is a real, documented mode; `no AI` is `disabled`.

## Delivered

- `src/sidecar/llamacpp.rs`: curated table, URL/size helpers, resumable download,
  binary resolution/extraction, `ensure_running(_with_progress)`, `terminate`,
  `should_reuse`, state file, `/health` loop, 13 unit tests.
- `src/config`: `llm.local_model: Option<String>` + `effective_context_size()`
  (Native defaults to 8192).
- `src/ai/session.rs`: `AiAvailability` treats Native as enabled.
- `src/app.rs`: startup pre-warm + saved-port adoption, runtime endpoint/model
  injection in the turn, `llm_target()` for ghost/describe/compaction, teardown in
  `cleanup()`.
- `src/wizard/llm.rs` + `src/wizard/mod.rs` + `src/wizard/review.rs`: three-way
  mode row, local list with facts, background download with progress/cancel, 8k
  default, and review/summary lines.
- `src/settings/mod.rs`: mode cycle, local-model row (all three, with RAM/tools
  hint), Native save/load wiring, DC-050 parity coverage.
- `build.rs`, `scripts/build-llama.sh`, `scripts/build-llama.ps1`,
  `scripts/smoke_llama_real.py`.
- DC-053, README config docs, CHANGELOG `[Unreleased]`.

## Definition of done

- [x] Code implemented and run end-to-end: the Linux x64 artifact served
  `/health` and returned a real `get_weather` tool call for the curated Gemma 4
  E2B (`scripts/smoke_llama_real.py` → `SMOKE OK`), and the ignored Rust test
  `sidecar::llamacpp::tests::real_end_to_end_with_a_curated_model` started the
  managed server through the module, completed a chat request, and tore it down.
- [x] All affected tests pass; clippy + fmt clean (1166 passed)
- [x] ADR **DC-053** written
- [x] CHANGELOG `[Unreleased]` entry
- [x] Card moved to `tasks/done/`

## References

- DC-014 (sidecar pattern), DC-015 (native tool-calling loop — the reason
  tool-capable models are required), DC-037 (SearXNG sidecar, same shape),
  DC-053 (this decision), card 037 (wizard shell), `src/ai/session.rs`
  (`AiAvailability`).
