# 041 — "Native" means real: a managed llama.cpp sidecar with curated models

- **Type**: feature (owner, 2026-11-10: "No AI for now is 'no AI', simply Native
  is placeholder … We want the option for basher to run its own instance of
  llama.cpp with a few curated models (specifically gemma e4b and gemma e2b and a
  9b qwen model). We'll download the models directly from huggingface during
  installation.")
- **Origin**: owner; replaces the DC-016-era `LlmMode::Native` placeholder.
- **Status**: PLACEHOLDER (owner, 2026-11-10: "let's just keep a placeholder for now"). Card 037 (DC-036) stopped the wizard from offering `native`; this card makes it real.
- **Confirmed by the owner (2026-11-10)**: the three curated Gemma/Qwen GGUFs **do** support tool calling, so no further capability research is needed.

## Problem

`LlmMode::Native` currently means **no AI at all** (`src/ai/session.rs:22-33`
maps it to `AiAvailability::Disabled`), yet the wizard sells it as an embedded
local model (`src/wizard/llm.rs:459-473`: "Basher runs its own embedded llama.cpp
+ model … (placeholder.)"). Either it becomes real or it goes.

## Design (DC-038)

**llama.cpp is a third sidecar, and the AI stack does not change.** `llama-server`
speaks the OpenAI API (`/v1/chat/completions`, `/v1/models`) and serves `/health`,
so Basher keeps a single LLM client path (a hard CONVENTIONS rule): the sidecar is
started, and the config is wired to `llm.mode: openai_compatible` +
`base_url: http://127.0.0.1:<free_port>/v1` at runtime. Streaming, native tool
calling (DC-015), ghost text, describe, and compaction all work unchanged.

Mirrors the Open Terminal / SearXNG sidecars (DC-014, DC-036): dynamic free port,
state file `~/.config/basher/llama.json`, log `~/.local/state/basher/llama.log`,
install root `~/.local/state/basher/llama/`, reuse-if-healthy-and-same-model,
SIGTERM teardown on Basher exit, pre-warm at launch when the local model is
selected, process-wide lock, and no root anywhere.

### Curated models (downloaded from Hugging Face during setup)

| Model | Repo | File | ≈ Size |
|---|---|---|---|
| Gemma 4 E2B (QAT) | `unsloth/gemma-4-E2B-it-qat-GGUF` | `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` | ~1.5 GB |
| Gemma 4 E4B (QAT) | `unsloth/gemma-4-E4B-it-qat-GGUF` | `gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf` | ~2.8 GB |
| Qwen 3.5 9B (fable) | `DavidAU/Qwen3.5-9B-The-Defiant-Fable-Uncensored-Heretic-NEO-IMATRIX-MAX-MTP-GGUF` | `Qwen3.5-9B-The-Defiant-Fable-Uncnr-Heretic-NEO-MAX-IQ4_NL.gguf` | ~5 GB |

Download URL form: `https://huggingface.co/<repo>/resolve/main/<file>` (reqwest +
rustls already in the tree; stream to disk with progress, resume with `Range`).
Sizes are confirmed against `Content-Length` at download time, not hard-coded.

### llama.cpp binaries

Prebuilt release archives from `ggml-org/llama.cpp` (`llama-<build>-bin-ubuntu-x64.zip`),
extracted into the install root; pick the CPU build matching the host
(AVX2 ⇒ the plain x64 archive; nothing else is needed for v1). GPU builds
(CUDA/Vulkan) are a later enhancement — record the detected capability in the
state file so a future version can upgrade.

### Server flags (v1)

```
llama-server --model <gguf> --host 127.0.0.1 --port <free> \
             --ctx-size <from the model card, default 8192> --jinja --no-webui
```

`--jinja` enables the model's own chat template (required for tool calls).
Health is `GET /health` (503 while weights load, `ok` when ready).

## Requirements

1. The wizard's LLM screen offers **three** honest choices: an OpenAI-compatible
   endpoint, a local model (managed), and "No AI".
2. Choosing a local model lists the three options with size, RAM estimate, and
   whether the model supports **tool calling** (the agent requires it — DC-015).
3. Download progress is visible, cancellable, and resumable; a partial download
   never counts as installed.
4. With the local model selected, Basher starts the sidecar at launch and stops it
   on exit; `:resume`/`:settings`/`Review` show which local model is set.
5. If the model cannot be started, the failure names the log and offers: retry,
   pick another model, or fall back to an endpoint / no AI.
6. `llm.mode: native` becomes a real, documented mode (managed llama.cpp), not a
   placeholder; `no AI` is `llm.mode: disabled`.

## Open questions (need owner input before implementing)

1. **Default context size** per model (8k vs 32k) — affects RAM.
2. **Disk/size tolerance**: is ~5 GB for the 9B model acceptable as an option in
   the first-run wizard, or should the wizard only offer the two Gemma models and
   leave the 9B to `:settings`?
3. Which model is **pre-selected** (recommendation: Gemma 4 E4B).

_Tool calling is settled (owner-confirmed); the remaining questions are sizing and defaults._

## Implementation plan

1. `src/sidecar/llamacpp.rs`: `CURATED_MODELS` table, pure download/URL/env
   builders, zip extraction, `ensure_running_with_progress`, `terminate`,
   `should_reuse`, state file, `healthy_instance`.
2. `src/config`: `llm.local_model: Option<String>` (`native` mode) + defaults.
3. `src/app.rs`: pre-warm when `native` is selected; terminate in `cleanup()`;
   resolve `base_url`/`model` at runtime for the agent.
4. `src/wizard/llm.rs`: the three-way choice + the model picker + download
   progress (reuses card 037's async/spinner shell and card 040's wordmark).
5. Tests: URL/env construction, zip extraction (temp dir), reuse/terminate with a
   stub server, model-table integrity (non-empty repos/files), and an opt-in
   `scripts/smoke_llama_real.py` for a real small-model download.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All affected tests pass; clippy + fmt clean
- [ ] ADR DC-038 written
- [ ] CHANGELOG `[Unreleased]` entry
- [ ] Card moved to `tasks/done/`

## References

- DC-014 (sidecar pattern), DC-015 (native tool-calling loop — the reason
  tool-capable models are required), DC-036 (SearXNG sidecar, same shape),
  card 037 (wizard shell), `src/ai/session.rs` (`AiAvailability`).
