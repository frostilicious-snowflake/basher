# 042 — SearXNG: tune the managed instance's settings for the agent

- **Type**: chore (owner question 2026-11-10: "Have you made sure that
  basher's native installation of searxng runs with optimal settings for the
  task (json of course, but everything else as well?)")
- **Origin**: audit request after tasks 038/039 shipped the managed instance.

## Findings (audited against upstream's own settings at the pinned commit)

The shipped `settings.yml` was JSON-correct but inherited several upstream
defaults that are wrong for a private, agent-only instance, and it was only
written on first install (a stale file survived for the life of the install):

1. `general.enable_metrics` defaults to **true** upstream → a `/metrics`
   endpoint and stats recording for a single-user, loopback-only instance.
2. `outgoing.request_timeout` 3.0 s (and no `max_request_timeout`) → a search
   returns when every engine has answered **or timed out**, so a hanging
   engine (upstream `duckduckgo` hangs on some networks — measured here) sets
   the agent's worst case. Nothing bounded it.
3. The engine list was upstream's full default set (353 engines, ~35 active),
   including Tor engines, regional engines and dozens of category engines
   that a category-less search never queries — unauditable and unfocused.
4. `plugins:` is **replaced, not merged**, by SearXNG's loader
   (`settings_loader.update_settings`) → any partial plugin block would
   silently unload every plugin it does not list. Worth pinning as a
   documented non-change.
5. The file was written only when missing, so a fixed engine set/timeout
   would never reach an existing install.
6. SearXNG hard-codes its sqlite caches to `tempfile.gettempdir()` (i.e.
   `TMPDIR` or `/tmp`) — so every managed instance littered the system temp
   dir with `sxng_cache_*.db` files that outlived it (and were found there
   during cleanup).

## Change (DC-037 amended)

- `settings_yaml` is now a tuned template: a `keep_only` engine allow-list
  (general: brave, duckduckgo, wikipedia, wikidata, startpage; developer:
  github, stackoverflow, askubuntu, superuser, mdn, mankier, pypi; research:
  arxiv; news: brave.news, duckduckgo news), `enable_metrics: false`,
  `autocomplete: ""`, `favicon_resolver: ""`, `safe_search: 0`,
  `request_timeout: 2.5` / `max_request_timeout: 5.0`, `ban_time_on_fail: 3`
  / `max_ban_time_on_fail: 60`, and no `plugins:` block (with the reason
  written into the file).
- The file is refreshed on **every** start with the `secret_key` carried over
  (`existing_secret`), so the running instance always matches this build.
- `server_env` sets the instance's own `TMPDIR` (`<install_root>/tmp`, created
  on start), so its caches stay inside Basher's directory and die with it.

## Verification

- `cargo test --release`: 981 pass (4 new unit tests: the engine allow-list,
  the latency/metrics knobs, no `plugins:` key, and the secret round trip).
- The candidate settings were resolved through **SearXNG's own loader**
  (`update_settings` copied verbatim from the pinned commit) to confirm the
  merge result: 15 engines kept, 11 upstream plugins preserved, the knobs as
  intended.
- `scripts/smoke_searxng_real.py` gained a live audit and passes **17/17**:
  the written `settings.yml` is the current template, `plugins:` is absent,
  `/config` reports only curated general engines, and a real search
  (`rust ownership model`) answered in **3.0 s** — `brave` answered,
  `duckduckgo` was unresponsive (the known hang), bounded by the new timeout.
- The cache relocation is verified on a real instance: with the fix, a full
  install → health → search → teardown run leaves **no** `/tmp/sxng_cache_*.db`
  behind (before it, every run did).
- Measured footprint (fresh root, after a full import): install root
  **151 MB apparent / 164 MB on disk** (venv 123/133, src 22/25, tarball 6),
  uv 37 MB, uv's managed CPython 108 MB, uv wheel cache ≈130 MB for a fresh
  machine → the README's "≈450 MB on disk" holds.

## Definition of done

- [x] Settings implemented and verified on a real instance
- [x] All tests pass; fmt clean; clippy shows only pre-existing warnings
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-037 amended (settings policy for the managed instance)
- [x] Task card moved to `tasks/done/`

## References

- DC-037 (the managed instance), task 038/039, `src/sidecar/searxng.rs`
  (`settings_yaml`, `existing_secret`), `scripts/smoke_searxng_real.py`.
