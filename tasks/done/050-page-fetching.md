# 050 — Page fetching: trafilatura by default, crawl4ai if you run one

- **Type**: feature (owner: "Figure out what it takes to optionally bundle
  crawl4ai in the same manner that we're bundling searxng. And exposing it to
  the AI agent." / "we need to wire up trafilatura AND additionally give the
  user an option to connect to an already running instance of crawl4ai!" /
  "Trafilatura sounds great. But it can't catch dynamic web sites then?"
  — no: no JavaScript, which is exactly what the crawl4ai option is for.)
- **Origin**: the agent had only `web_search` (snippets) and a curl hint.

## Research (delegated, cited on the card's original plan)

crawl4ai's browser mode needs ~400–600 MB of Chromium **and** ~50 system
libraries installed with root (`playwright install-deps`) — it cannot honour
Basher's "no root, no system packages" promise. Its HTTP-only mode is an HTTP
fetch plus an extractor, i.e. the same job trafilatura does in ~20 MB of pure
Python (top of the content-extraction benchmarks). So: **trafilatura is the
managed default; crawl4ai is supported as a server the user runs**, which also
buys JavaScript rendering for the pages trafilatura cannot read.

## What was built

1. **`src/sidecar/fetch.rs`** — the managed environment, daemon-less by
   design: `uv venv --python 3.12` + `uv pip install "trafilatura>=1.9"` into
   `~/.local/state/basher/fetch`, installed lazily on the first fetch, with
   `is_installed`/`ensure_installed`/`fetch` and a 45 s timeout, a 40 kB cap
   with a truncation note, and a Markdown-flag fallback for older trafilatura
   CLIs. No port, no state file, nothing to orphan.
2. **`src/tools/fetch_url.rs`** — the `fetch_url(url) → Markdown` tool, two
   backends: the managed environment, or a crawl4ai server (`POST /md` with an
   optional bearer token, accepting both `/md` and `/crawl` response shapes).
   Read-only, so no approval gate.
3. **Config** — `tools.fetch { enabled, base_url, api_key, managed }`; the
   registry prefers a configured server over the managed environment (that is
   what "connect instead" means on the failure screen).
4. **Wizard wiring** — a "Page fetching" row on the Tools step and the
   `Set up page fetching…` sub-flow (`src/setup/fetch.rs`): *Let Basher install
   its own fetcher* / *Connect to a crawl4ai server…* (address + port +
   `Ctrl+T` test, never saving an untested address) / *Don't fetch pages*. `s`
   turns it off from every phase, a failure offers retry / connect / skip, and
   the install streams its stages.
5. `src/sidecar/mod.rs` gained `run_with_timeout` (a child process that must
   not hang a tool call).

## Verification

- `cargo test`: 1017 pass — the URL composer (never two ports), the flow's
  phases (consent, install, connect-before-save, stale test results, skip from
  every phase, install reports), the tool's argument and failure paths, the cap.
- `scripts/smoke_fetch_real.py` (9/9, opt-in, **really installs**): the wizard
  walk, the consent screen, the install, `enabled: true, managed: true` in the
  saved config, `venv/bin/trafilatura` on disk, and a real page
  (`https://example.com`) turned into Markdown by the console script.

## Known limits

- JavaScript-only pages return nothing useful through trafilatura; the failure
  message says so and names the crawl4ai option.
- The settings panel does not yet expose page fetching (the wizard does); the
  config file and `:settings`'s hot reload already carry it.
