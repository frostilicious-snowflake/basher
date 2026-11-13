# 074 — The model and the context size come from the detected memory

- **Type**: feature (policy half of the runtime work)
- **Phase**: Phase 4
- **MODEL**: deepseek-cloud (planner session)
- **Origin**: owner decision (2026-11-13): "preselect model AND context size
  from detected VRAM; q8_0 KV cache; up to 128k ctx when VRAM allows; Använd
  rimliga defaults nu men snåla inte!" plus item 5 of the same list:
  "`:settings` must show what is actually running".

## Description

The runtime (card 073) knows which backend to run; this card decides *what* to
run on it: which curated model and how much context, from the memory the
detection reported — preselected, never asked.

Acceptance criteria:

- One pure policy, used by the wizard and `:settings` alike (DC-050), that maps
  detected memory → model + requested context.
- The requested context is the model's maximum capped at 128k; the *effective*
  size is read back from the server's `/props` and used for the session's
  accounting, ring and compaction.
- The 8-bit KV cache (`-ctk q8_0 -ctv q8_0`) and a `--fit-ctx 8192` floor make
  the request safe when the device cannot hold it.
- The UI names the detection, the model and the context.
- A machine with no GPU gets the CPU build, the smallest model, and a 32k
  ceiling; a machine below every budget still gets a working setup, with a
  note.

## Architecture

- `src/sidecar/policy.rs` — `choose(vram_bytes, models) -> Choice {
  model_id, ctx, fits, note }`; the largest model in the caller's list whose
  `vram_bytes_128k` budget fits, the context at `min(ctx_max, CONTEXT_CAP)`.
- `CuratedModel` gains `ctx_max` and `vram_bytes_128k` (weights + 128k KV +
  working room, measured bottom-up in `plans/073-native-runtime.md`).
- `src/wizard/llm.rs` (`cycle_mode`, the RAM line, the status line),
  `src/settings/mod.rs` (the mode switch and the prefill, the local-model row's
  hint) consume it.

## Requirements

1. The policy never names a model its caller does not offer.
2. A stored user choice still wins: the policy only fills what is unset.
3. The context field and the model are both filled on entering `native`.
4. No new question anywhere: the owner's "no opt-in" applies to the model as
   much as to the backend.

## Implementation plan

1. `policy.rs` + the two new `CuratedModel` fields.
2. Wire the wizard (`cycle_mode`, the RAM/status lines) and `:settings` (the
   mode switch, the prefill, the hint).
3. Tests for the matrix, the tight case, no GPU, a short list, and the cap.

## Open questions

- The 9B's real 128k KV cost is estimated (~10.5 GB total) rather than derived
  from its `config.json` (its Hugging Face repo ships a GGUF only). The policy
  treats it as an estimate and `--fit` is the backstop.

## Definition of done

- [x] Code written and run
- [x] All affected tests pass (`cargo fmt --check` clean)
- [x] CONVENTIONS.md rules respected (configuration parity: both surfaces use
      the same policy)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-063)
- [x] Task card moved to `tasks/done/`

## Verification

- `cargo test`: 1222 passed, 0 failed (policy units: more memory buys a bigger
  model, the request follows the model's maximum and the 128k cap, a tight GPU
  still gets the small model with `fits = false`, no GPU means the CPU build
  and 32k, a short list degrades to the largest it offers, an empty list does
  not panic, a model with a small maximum is never overshot).
- On this machine (Apple M2, 16 GB) detection reports `Apple M2 (Metal)` and a
  12.9 GB working set (three quarters of `hw.memsize`, the figure Metal's own
  device list corroborates: `MTL0: Apple M2 (12124 MiB)`), so `:settings`' list
  preselects the 9B and the wizard's two-model list preselects E4B — both at
  128k — and the installed runtime's `--list-devices` confirms `MTL0` is the
  device that actually serves it.
- The runtime's own answer is what the app uses: `/props` parsing is
  unit-tested (`default_generation_settings.n_ctx`), and the turn's config takes
  that value (`src/app.rs`).

**Completed 2026-11-13.**
