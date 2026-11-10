# 038 — SearXNG becomes a managed sidecar (uv + granian, no docker)

- **Type**: feature + bugfix (owner: "The wizard fails installing searxng. Why?
  It should just be EXACTLY as simple and robust as when we install [Open
  Terminal]. Both services should start on app start and die when basher exits.
  Also make sure that the wizard doesn't fail if the port is already taken.")
- **Origin**: owner's first launch on a bare machine.

## Root causes (verified)

1. **The server was started from the wrong directory.** `nohup env
   SEARXNG_SETTINGS_PATH=… venv/bin/python -m searx.webapp` with no `cwd=<src>`
   and no `PYTHONPATH` ⇒ `No module named searx`, instant exit.
2. **The crash was invisible**: `nohup … &` returns success to `sh`, so the only
   symptom was the generic "did not come up within 300 s" timeout.
3. **Hidden `git` dependency**: the clone step *and* `searx/version.py`, which runs
   `git` at import and raises `FileNotFoundError` (not caught) when git is absent.
4. **Hard-coded port 8888** (settings + compose mapping) ⇒ "port already allocated"
   or a bind failure, again surfacing as a timeout.
5. **No lifecycle**: `nohup … &` had no pid, no state file, no reuse, no teardown;
   docker used `restart: unless-stopped`, so the instance outlived Basher.

## Design (DC-037)

Mirror the Open Terminal sidecar (`src/sidecar/mod.rs`, DC-014) exactly.

- **Install path (one, no docker/pip choice)**, validated against SearXNG's own
  `container/Dockerfile`: `uv venv` → `uv pip install --requirements
  requirements.txt --requirements requirements-server.txt` → run from the pinned
  **source tree** with `PYTHONPATH=<src>` and `searx/version_frozen.py` written by
  us (no git, no build backend, no `pip install .`, no npm, no `make data.all` —
  the data JSONs are committed).
- **Server**: `granian --interface wsgi --host 127.0.0.1 --port <free>
  searx.webapp:application` (the official server; clean SIGTERM), env
  `SEARXNG_SETTINGS_PATH`, `SEARXNG_DISABLE_ETC_SETTINGS=1`, `GRANIAN_PROCESS_NAME=searxng`.
- **Pin**: a specific upstream commit SHA (`SEARXNG_PIN`) + the tarball sha256,
  bumped deliberately; PyPI is unusable (the `searxng` name is squatted by an
  unrelated MCP wrapper).
- **Dynamic port**: `free_port()` reuse ⇒ "port already taken" becomes impossible.
- **Health**: `GET /healthz` for liveness, the JSON search probe for "usable".
- **Lifecycle**: state file `~/.config/basher/searxng.json`, log
  `~/.local/state/basher/searxng.log`, install root `~/.local/state/basher/searxng/`
  (src, venv, settings.yml), process-wide lock, pre-warm at app launch when
  `tools.searxng.managed && enabled`, SIGTERM in `cleanup()`.
- **Never kill what we did not start**: only a state-file-backed instance is
  terminated; an externally-run instance (e.g. the owner's docker container) is
  only ever probed.
- **Runtime wiring**: `tools.searxng.managed: bool` (serde default `false`); with
  `managed` the web_search tool targets the live sidecar port instead of the
  configured `base_url`.

## Requirements

1. `SearxngSidecar::ensure_running_with_progress` reports stages (uv, download,
   extract, venv, deps, starting, ready, failed) and never blocks the UI thread.
2. Reuse a healthy instance of the pinned version; otherwise start fresh.
3. `terminate()` on app exit; teardown is best-effort and never fatal.
4. No system dependency beyond `curl` (one time, for uv) — Python comes from uv
   itself (`uv python install`), nothing needs root.
5. Unit tests use explicit paths + a stub HTTP server (never the real home dir).

## Implementation plan

1. `src/sidecar/searxng.rs`: paths, `SEARXNG_PIN`, tarball URL, pure
   `install_commands`/`start_env` builders, `write_version_frozen`,
   `write_settings_yaml`, `ensure_running_with_progress`, `terminate`,
   `should_reuse`, `healthy_instance`, stage enum + progress.
2. `src/config`: `tools.searxng.managed` + docs.
3. `src/app.rs`: pre-warm thread at launch; `terminate()` in `cleanup()`; pass the
   live base URL into `build_default_registry`.
4. `src/tools/`: web_search uses the resolved runtime URL.
5. Tests: command construction, env construction, reuse/terminate with a stub,
   `version_frozen` content, no fixed port anywhere.

## Verification

- `cargo test --bin basher searxng_real -- --ignored --nocapture`: the real
  install (uv → source tarball → unpack → venv → upstream requirement files →
  granian) came up healthy in seconds, `/healthz` answered `OK`, the JSON search
  API returned a `results` array, a second `ensure_running` reused the same port
  without installing, and `terminate()` stopped the listener.
- `python3 scripts/smoke_searxng_real.py` drives the same chain through the
  wizard and asserts teardown on Ctrl+Q.
- 975 unit tests pass; `cargo clippy --all-targets` and `cargo fmt --check` are
  clean.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All affected tests pass; clippy + fmt clean
- [x] ADR DC-037 (supersedes the docker path from DC-035)
- [x] CHANGELOG `[Unreleased]` entry
- [x] Card moved to `tasks/done/`

## References

- DC-014 (sidecar), DC-035 (setup flow, docker path removed), DC-025 (portability),
  card 039 (setup flow), `scripts/smoke_searxng_real.py` (opt-in real install).
