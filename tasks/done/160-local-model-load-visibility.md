# 160 — Local-model load badge, the RAM badge's real cost, and the shutdown animation

- **Type**: feature (with a bugfix core)
- **Phase**: Phase 1
- **Origin**: the owner. The RAM badge half is **BR-032** ("Dessutom syns inte minnet som llama.cpp + modell tar i top row där bashers minnesanvändning syns"). The other halves are direct requests: load the local model at startup with a visual indication while Basher is already usable, and an animated shutdown screen ("något visuellt (en animation) där det står något i stil med att services are being shut down").

## Description

1. **Load at startup** — when a local model is configured, llama.cpp already starts loading in the background at startup (`src/app.rs` pre-warm). But the load is invisible: no progress is surfaced, and a failure is silent. This card makes the load visible.
2. **A loading badge in the top row** — while the model loads, the top row shows an animated `⠋ loading model…` badge; when it is ready it flashes `model ready`; on failure it flashes `model failed`. The user is never blocked: Basher is usable the whole time. Localized **English and Swedish**.
3. **The RAM badge shows everything Basher is responsible for** — the badge walks Basher's process tree. Two gaps: (a) an **adopted** service (llama.cpp/SearXNG started by a previous Basher that died, reparented to launchd, reused via the state file) is not a child and is invisible; (b) on macOS the metric (`pti_resident_size`) **misses Metal/IOKit allocations** — empirically, a 2.6 GB MTLBuffer reads as 1369 MB RSS but 2526 MB phys_footprint, and clean file-backed pages (mmap'd GGUF weights) are the reverse. The badge must count both.
4. **Shutdown animation** — the yellow screen on `exit` currently waits for a keypress and then tears down silently. Replace it: the screen appears immediately with an animated "shutting down services…" while the teardown runs behind it, then Basher exits. Also on the `:exit` path (which is silent today). Localized **English and Swedish**.
5. **VRAM badge** — deferred with rationale (see Open questions).

## Architecture

- `src/hud/ram.rs` — the badge. macOS: `proc_pidinfo(PROC_PIDTASKINFO)` → `pti_resident_size` only. Fix: `proc_pid_rusage(RUSAGE_INFO_V0)` gives `ri_resident_size` **and** `ri_phys_footprint` in one call; sum both (the union covers Metal allocations and mmap'd weights; each alone misses one). Managed-pid registry: services adopted across restarts (llama.cpp, SearXNG, the fetch sidecar) are not children; their pids are registered (`register_managed`) at adoption and counted in the walk (`sum_roots`), deduped against the child tree.
- `src/hud/mod.rs` — `TopbarState` gains the load badge (`ModelLoadPhase`/`ModelLoadBadge`); the spinner frames move here (`SPINNER_FRAMES`) so the badge and the turn spinner share one set.
- `src/app.rs` — the pre-warm threads report into a shared mailbox (`LlamaLoadMailbox`) via `ensure_running_with_progress`; the main loop drains it and animates the badge at the spinner cadence; `show_shutdown` replaces `show_shell_exited`; `cleanup()` splits into `stop_turn` / `stop_services` / `stop_pty` with the turn's outcome bookkeeping shared through `absorb_turn_outcome`, so the shutdown screen and the silent teardown cannot drift.
- `src/sidecar/llamacpp.rs`, `src/sidecar/searxng.rs`, `src/sidecar/mod.rs` — register the adopted pid in the reuse paths, unregister on stop.
- `locales/en/{app,hud}.ftl`, `locales/sv/{app,hud}.ftl` — new strings, both languages.

## Implementation notes (as built)

- The shutdown screen runs the whole teardown on the main thread, not on a worker thread: the turn's agent thread is asked to stop, its `is_finished` flag is polled at the spinner cadence while the screen animates, and only then is it joined (instant) and its outcome absorbed. The services terminate behind the screen, the PTY dies last.
- The screen's context line (`app-shell-exited`) shows only when the shell itself exited — the `:exit` path sees just "shutting down services…".
- Also fixed en route: the old screen's message key (`app-shell-exited-press-any-key-to-quit`) was never defined in any catalogue — `t()` rendered the raw key. The screen now uses `app-shell-exited` (already defined) and `app-shutting-down-services`.


## Requirements

1. The startup load is non-blocking and its progress is visible in the top row until it resolves (ready/failed), then the badge clears.
2. The badge counts Basher's tree **plus** every managed service, adopted or fresh.
3. On macOS the badge never hides the model: RSS + phys_footprint.
4. `exit` shows the animated shutdown screen; no keypress; the teardown completes before exit.
5. Every new user-facing string exists in `en` and `sv`.

## Implementation plan

1. `ram.rs`: the macOS dual metric, the managed-pid registry, the walk with extra roots, tests.
2. Sidecar modules: register/unregister at adoption/termination.
3. `hud/mod.rs`: the load badge + shared frames.
4. `app.rs`: the progress mailbox, the loop polling, `show_shutdown`, the caller wiring.
5. i18n strings (en + sv).
6. Tests, `cargo fmt`, smoke harnesses that touch the quit path, version bump to **0.28.0**.

## Open questions

- VRAM badge on discrete-GPU platforms (Linux/Windows): per-process VRAM needs vendor plumbing (nvidia-smi for CUDA, nothing portable for Vulkan). On Apple Silicon (unified memory) VRAM *is* RAM — the fixed badge already shows it. Deferred with a DECISIONS entry.
- The minimum shutdown display duration (a sub-100 ms teardown flash is confusing) — ~1 s.

## Definition of done

- [x] All four asks implemented
- [x] Both languages for every new string
- [x] Tests pass; `cargo fmt --check` clean
- [x] Smoke harnesses that touch the paths run green
- [x] Version bumped; CHANGELOG updated
- [x] Card moved to `tasks/done/`

## References

- `tasks/done/045-hud-memory-badge-whole-stack.md` (the tree walk), `tasks/done/041-native-llama-cpp.md` (DC-053), DC-062 (local model), DC-110 (sidecar guard — residual: llama.cpp/SearXNG have no parent-death guard, hence adopted instances), DC-084 (animation framework), DC-037 (managed services).
