# 094 — Delete the cached local models from `:settings`

- **Type**: feature
- **Phase**: Phase 2
- **Origin**: owner request — *"We need a way for basher (in settings or by activating the AI) to delete the cached gemma models."* The owner first asked where they live on macOS.

## Description

The managed local-model mode (`llm.mode = native`, DC-053/DC-062) downloads the
curated GGUFs (2.6–6.6 GB) into the state directory's `llama/models/`
(`~/Library/Application Support/basher/llama/models` on macOS,
`~/.local/state/basher/llama/models` on Linux) and keeps the `.part` file of an
interrupted transfer so the download can resume. There is no way to reclaim the
disk from inside Basher — the only options are to find the directory by hand and
`rm`, or leave stale partial downloads behind (as the owner's machine had: 97 MB
+ 37 MB).

Add a **Cached models** row to the settings panel's local-model section that
shows the size on disk and clears the cache.

Acceptance criteria:

- In `llm.mode = native`, the panel shows a "Cached models" row whose value is
  the total cached size (or `none`).
- Enter arms the deletion (nothing is deleted, the row asks for a second
  Enter and names the size); a second Enter deletes every cached file and
  reports the bytes freed; any other key cancels the arm.
- Deleting stops a running managed server (its state file removed) before the
  files go.
- The action is not present in the endpoint or disabled AI modes.
- An empty cache says so instead of arming.

## Architecture

- `src/sidecar/llamacpp.rs`: `LlamaPaths::{models_dir,model_path}`,
  `model_installed`, `download_file` (the `.part` convention), `terminate` /
  `stop_saved`, `display_size`.
- `src/settings/layout.rs`: `RowAction`; `src/settings/mod.rs`:
  `SettingsPanel::model` (the AI section's `LlmMode::Native` arm), `activate`,
  `handle_key`, `footer_hint`, and the `install_fn` test-seam pattern.
- DC-050 (settings parity), DC-053/DC-062 (the managed local model),
  DC-025 (the path seam), DC-029 (the two-press confirmation shape),
  DC-081 (this decision).

## Requirements

1. Pure helpers in `llamacpp`: `cached_model_files`, `cached_model_bytes`,
   `delete_cached_models(&LlamaPaths)`, and `delete_all_cached_models()` (real
   paths + `terminate()` first).
2. A `RowAction::DeleteCachedModels` row in the local-model section, with the
   size as its value and a status line under it.
3. Two-Enter confirmation, disarmed by any other key or row activation.
4. i18n keys in `locales/{en,sv}/settings.ftl` (parity enforced).
5. Unit tests for the helpers and the panel flow; an E2E PTY smoke.

## Implementation plan

1. `cached_model_*` / `delete_*` helpers + tests.
2. `RowAction::DeleteCachedModels` and the panel row (value, hint, status).
3. `confirm_delete_cached_models` + the disarm rules + the `#[cfg(test)]`
   function-pointer seam.
4. Footer legend line and the seven i18n keys in both catalogues.
5. Panel unit test (arm → arrow-cancel → confirm → empty).
6. `scripts/smoke_model_cache_delete.py` (isolated cache, real PTY).
7. Version bump, CHANGELOG, DC-081, README.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass (`cargo test --bins` 1318 passed; `cargo fmt --check` clean)
- [x] CONVENTIONS.md rules respected
- [x] New action reachable from `:settings` (configuration parity, DC-050)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-081)
- [x] Task card moved to `tasks/done/`

## References

- DECISIONS.md DC-081 (the decision), DC-050, DC-053, DC-062, DC-025, DC-029
- `scripts/smoke_model_cache_delete.py` (7/7), `scripts/smoke_settings_parity.py` (15/15)
- README § Building (the local-model path and the row)
