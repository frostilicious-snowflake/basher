# 047 — `BASHER_TRACE`, and the startup-path lag fixes

- **Type**: feature (diagnostics) + bugfix (owner: "We solved a delay problem
  that slugged the interface, but it's back now, at least on my other linux
  machine. Find the root cause." / "BASHER_TRACE=1 is not bad. Make sure the
  trace is saved some place reasonable (not in /tmp).")
- **Origin**: an interface that lags on one machine but not another cannot be
  diagnosed by reading the code; the audit (recon) showed the two historical
  latency fixes (key→echo, per-frame transcript re-parse) are still intact, so
  the cause is environmental.

## Design (DC-041)

1. **`BASHER_TRACE=1`** writes a timing log to
   `~/.local/state/basher/trace-<unix>.log` (the state dir, never `/tmp`):
   the startup phases (config, splash, wizard, journal, hand-off to the app),
   every frame over 25 ms, every loop pass over 50 ms, each turn's end (size,
   steps, reason), and the whole process tree's RSS every 5 s. Off unless the
   variable is set; every entry point is a cheap no-op otherwise.
2. **The startup path stops doing O(history) work**: `journal::init` (retention
   rewriting the whole journal + walking the snapshot tree) now runs on a
   background thread. It is best-effort by design; until it lands the app has
   no journal.
3. **The UI thread stops making a network call**: `setup::searxng::candidates`
   used to health-probe a recorded private instance (up to `REUSE_PROBE_TIMEOUT`
   = 1 s) on the UI thread when the setup screen opened — a full second of
   freeze wherever that port is filtered. It now reads the state file only
   (`SearxngSidecar::recorded_instance`); the background detection probes the
   URL properly a moment later.

## Verification

- Unit tests: the tracing no-op path, and the existing sidecar/setup tests
  still pass (`cargo test`: 994).
- Live: a traced run shows `start → config loaded → splash skipped → journal
  init (background) → rss … → turn end: 12 answer chars` — and the RSS line
  proves the whole-tree figure (≈119 MB with the sidecars vs Basher's ~7 MB).
- The five smoke suites stay green.
