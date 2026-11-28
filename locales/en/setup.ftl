# Shared setup copy: the web-search and page-fetch flows, and the sidecar
# install progress they report. Used by BOTH the wizard and the settings panel
# (that is the point of src/setup — DC-050). Keys are hyphen-namespaced.

# ── Web search (SearXNG) ────────────────────────────────────────────────────
setup-searxng-json-blocked = SearXNG refused the JSON API (403). Fix: { $fix }
setup-searxng-timeout = could not reach SearXNG at { $base } (timed out)
setup-searxng-nothing-listening = nothing is listening at { $base }
setup-searxng-request-failed = request to { $base } failed: { $err }
setup-searxng-http-status = SearXNG at { $base } answered with HTTP { $status }
setup-searxng-read-failed = could not read the SearXNG response at { $base }: { $err }
setup-searxng-not-json = SearXNG at { $base } did not return JSON
setup-searxng-no-results = (no results for 'test')
setup-searxng-no-title = (no title)
setup-searxng-mode-found = Use the running instance at { $url }
setup-searxng-mode-found-note = it answered a test search
setup-searxng-mode-connect = Connect to an instance…
setup-searxng-mode-connect-note = type an address, then test it
setup-searxng-mode-install = Let Basher install and run its own SearXNG
setup-searxng-mode-install-note = ≈450 MB on disk · runs as your user · starts and stops with Basher
setup-searxng-mode-off = Turn web search off
setup-searxng-mode-off-note = the AI answers from its own knowledge only
setup-searxng-blocks-json = { $url } answered but blocks the JSON API — { $fix }
setup-searxng-install-no-result = the install ended without reporting a result — check the SearXNG log next to the install directory
setup-searxng-first-search-slow = the first search was slow (an engine hung) — the instance is up and will warm up
setup-searxng-private-blocks-json = the private instance started but blocks the JSON API — { $fix }
setup-searxng-private-no-answer = the private instance did not answer at { $base }

# ── Page fetching (crawl4ai / trafilatura) ──────────────────────────────────
setup-fetch-no-home = no home directory: the fetcher cannot be installed
setup-fetch-fetched = fetched example.com
setup-fetch-not-crawl4ai = { $base } answered, but not like crawl4ai (expected a markdown answer)
setup-fetch-not-crawl4ai-404 = { $base } is not a crawl4ai server: its markdown endpoint is missing (page fetching needs crawl4ai there, or a bridge in front of it)
setup-fetch-token-rejected = { $base } rejected the token ({ $status }) — check the API key
setup-fetch-answered = { $base } answered { $status }: { $head }
setup-fetch-error = { $base }: { $err }
setup-fetch-mode-own = Let Basher install its own fetcher
setup-fetch-mode-own-note = trafilatura in a private environment · ≈20 MB · reads articles and docs
setup-fetch-mode-connect = Connect to a crawl4ai server…
setup-fetch-mode-connect-note = type an address, then test it · renders JavaScript
setup-fetch-mode-off = Don't fetch pages
setup-fetch-mode-off-note = the AI works from search snippets and its own knowledge
setup-fetch-ready = Basher's own fetcher is ready ({ $dir })
setup-fetch-connected = connected to { $url } — { $message }

# ── Shared across both flows ────────────────────────────────────────────────
setup-preparing = preparing
setup-type-address-first = type an address first
setup-searxng-saved-untested = saved — not checked yet
setup-fetch-saved-untested = saved — not checked yet
setup-progress-starting = starting…
setup-progress-done = done
setup-progress-retrying = retrying…

# ── SearXNG sidecar: install progress ───────────────────────────────────────
sidecar-searxng-stage-uv = preparing uv
sidecar-searxng-stage-download = downloading the source
sidecar-searxng-stage-extract = unpacking the source
sidecar-searxng-stage-environment = creating the Python environment
sidecar-searxng-stage-dependencies = installing dependencies
sidecar-searxng-stage-starting = starting the server
sidecar-searxng-stage-ready = ready
sidecar-searxng-stage-failed = failed
sidecar-searxng-step-download = downloading the SearXNG source…
sidecar-searxng-step-venv = creating the Python environment…
sidecar-searxng-step-deps = installing dependencies…
sidecar-searxng-step-extract = unpacking the SearXNG source…
sidecar-searxng-running = ✓ running on port { $port }
sidecar-searxng-starting = starting web search…
sidecar-searxng-installing-uv = installing uv…
sidecar-searxng-tool-missing = `{ $tool }` was not found — install it and retry
sidecar-searxng-start-failed = failed to start the SearXNG server ({ $program }): { $err }
sidecar-searxng-exited = the SearXNG server exited during startup (see { $log })
sidecar-searxng-unhealthy = SearXNG did not become healthy within { $secs }s (see { $log })

# ── Page-fetch sidecar: install progress ────────────────────────────────────
sidecar-fetch-stage-uv = preparing uv…
sidecar-fetch-stage-venv = creating a private Python environment…
sidecar-fetch-stage-deps = installing the page reader (trafilatura)…
sidecar-fetch-stage-ready = ready
sidecar-fetch-missing-command = the environment installed but the trafilatura command is missing
