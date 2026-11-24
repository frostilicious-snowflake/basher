# The settings panel's own copy (task 078).

# ── Appearance: the Language row (task 078, DC-066) ──
settings-language = Language
settings-language-auto = Auto (system)
settings-language-english = English
settings-language-swedish = Svenska
settings-language-hint = the language of Basher's own text

# ── Section headings and their one-word state ──
settings-section-ai = AI
settings-section-tools = Tools
settings-section-appearance = Appearance
settings-section-general = General
settings-state-endpoint = endpoint
settings-state-local = local
settings-state-off = off
settings-state-tools-on = { $count } on
settings-state-read-only = read-only
settings-state-read-write = read-write

# ── Row labels ──
settings-ai-mode = AI mode
settings-local-model = Local model
settings-cached-models = Cached models
settings-context-window = Context window
settings-endpoint-url = Endpoint URL
settings-api-key = API key
settings-model = Model
settings-ghost = Ghost text
settings-web-search = Web search
settings-page-fetching = Page fetching
settings-journal = Journal
settings-notes = Notes
settings-memory-cwd = Memory cwd scoping
settings-theme = Theme
settings-splash = Splash intro
settings-startup-banner = Startup banner
settings-text-width = Text width
settings-read-only = Read-only
settings-approval-policy = Approval policy
settings-approval-policy-confirm-risky = Confirm risky
settings-approval-policy-confirm-all = Confirm all
settings-approval-policy-auto = Auto (AUTO)

# ── Row hints ──
settings-endpoint-hint = the server's /v1 address
settings-open-terminal = Open Terminal is always available to the AI (its shell tools need it)
settings-open-terminal-port = Open Terminal is always available to the AI (its shell tools need it) · running on port { $port }
settings-search-hint-on = Enter changes it
settings-search-hint-off = the AI answers from its own knowledge
settings-fetch-hint-off = reads the pages a search finds
settings-fetch-managed-hint = trafilatura · Enter changes it
settings-journal-hint = audit log + file snapshots
settings-notes-hint = a notebook the AI keeps across sessions
settings-memory-hint = recall memory only in the current directory
settings-splash-hint = the wordmark reveal at startup
settings-banner-hint = the wordmark above the first prompt
settings-text-width-hint = 0 = full width
settings-ghost-hint = suggest a command as you type natural language
settings-read-only-hint = the AI answers, but never runs a command
settings-approval-policy-hint = ask before destructive commands
settings-approval-policy-auto-hint = ⚠ AUTO: runs commands with no prompt — the hard-deny list and read-only mode still refuse

# ── Animations (task 097, DC-084): the master switch and one row per effect ──
settings-animations = Animations
settings-animations-hint = one switch for every effect — off means instant
settings-animation-panel = Panel
settings-animation-panel-hint = the side panel wipes in and out
settings-animation-transcript = Transcript
settings-animation-transcript-hint = the conversation flows between the grid and the panel
settings-animation-clear = Clear
settings-animation-clear-hint = clear vacuums the characters to the centre
settings-animation-output = Output
settings-animation-output-hint = new output drops in line by line
settings-animation-modal = Modals
settings-animation-modal-hint = Basher's screens fade in instead of popping
settings-animation-prompt = Prompt
settings-animation-prompt-hint = a beat on the prompt when a line is submitted

# ── Row values ──
settings-search-managed = Basher's own instance
settings-fetch-managed = Basher's own fetcher
settings-fetch-connected = connected
settings-context-unset = unset
settings-text-width-full = 0 (full width)
settings-env-key = (env: BASHER_LLM_API_KEY)
settings-model-pick = pick a model
settings-model-listing = listing models…
settings-model-error = ⚠ { $error } · Enter writes one
settings-model-found = { $count } found · type to filter
settings-model-filter = type to filter · Enter writes one
settings-mode-openai = OpenAI-compatible
settings-mode-local = Local (managed)
settings-mode-off = Off
settings-mode-openai-hint = any OpenAI-compatible server
settings-mode-local-hint = Basher runs it for you · { $device }
settings-mode-off-hint = off — ←/→ turns the assistant on
settings-local-model-value = { $label } ({ $size })
settings-local-model-hint = { $runtime } · ~{ $size } RAM · { $tools }
settings-cached-models-none = none
settings-cached-models-hint = Enter twice clears the downloaded model files
settings-cached-models-confirm = press Enter again to delete { $size } of cached models
settings-cached-models-deleted = ✓ freed { $size } of cached models
settings-cached-models-empty = no cached models to delete
settings-cached-models-error = ✗ could not delete the cache: { $error }
settings-runtime-ready = runtime ready
settings-runtime-missing = runtime missing
settings-tools-yes = tools
settings-tools-no = no tools
settings-usage = { $ring }▏ { $pct }% used
settings-banner-always = always
settings-banner-first-launch = first launch
settings-banner-never = never

# ── Theme descriptions (the Appearance row's hint) ──
settings-theme-desc-tokyo-night = cool blue-grey dark
settings-theme-desc-gruvbox-dark = warm amber dark
settings-theme-desc-nord = cool desaturated dark
settings-theme-desc-solarized-light = light background

# ── Status lines (the inline [Test] reports) ──
settings-status-probing = ↳ ⟳ probing…
settings-search-up = ↳ ✓ { $sample }
settings-search-blocked = ↳ ⚠ JSON API blocked (403) — { $fix }
settings-search-down = ↳ ✗ { $reason }
settings-fetch-testing = ↳ ⟳ testing { $target } …
settings-fetch-ok = ↳ ✓ { $message }
settings-fetch-err = ↳ ✗ { $message }
settings-llm-testing = ↳ ⟳ testing { $target } … { $secs }s
settings-llm-ok = ↳ ✓ { $message }
settings-llm-err = ↳ ✗ { $message }

# ── Footer legend (the keys that apply to the focused row) ──
settings-footer-model = type to filter · d picks · Enter writes · Ctrl+T test · ↑/↓ move · Esc cancel
settings-footer-endpoint = Enter edits · Ctrl+T tests it · ↑/↓ move · Tab next · Esc cancel
settings-footer-tool = ←/→ on/off · Enter sets it up · Ctrl+T test · ↑/↓ move · Esc cancel
settings-footer-ai = ←/→ on/off · Enter changes the kind · ↑/↓ move · Tab next · Esc cancel
settings-footer-local-model = ←/→ or Enter picks another model · ↑/↓ move · Esc cancel
settings-footer-delete-models = Enter twice deletes the cached models · ↑/↓ move · Esc cancel
settings-footer-cycle = ←/→ or Enter changes it · ↑/↓ move · Tab next · Esc cancel
settings-footer-flip = ←/→ or Enter flips it · ↑/↓ move · Tab next · Esc cancel
settings-footer-edit = Enter edits · ↑/↓ move · Tab next · Esc cancel
settings-footer-save = Enter saves · Esc cancels
settings-footer-cancel = Enter cancels (nothing is saved)
settings-footer-default = ↑/↓ move · ←/→ change · Enter opens · Tab next · / search · ? keys · Esc cancel

# ── Chrome: title, buttons, filter, toggles ──
settings-title = basher — settings
settings-unsaved = ● unsaved
settings-heading = { $title } — { $state }
settings-save = Save
settings-cancel = Cancel
settings-save-button = [ Save ]
settings-cancel-button = [ Cancel ]
settings-toggle-on = [ ON ]
settings-toggle-off = [ OFF ]
settings-test-button = [Test]
settings-filter-open = filter: { $text }▌   (Enter keep · Esc clear)
settings-filter-closed = filter: { $text }   (/ edit · Esc clear)

# ── The `?` help overlay ──
settings-help-title = basher — settings · keys
settings-help-any-key = any key closes
settings-help-move = ↑ / ↓       move between rows
settings-help-tab = Tab / ⇧Tab  next / previous row
settings-help-change = ← / →       change the focused value (on/off, next theme …)
settings-help-enter = Enter       edit a field, open a tool's setup, save
settings-help-type = type        on the Model row: filter the endpoint's models
settings-help-d = d           on the Model row: open the model picker
settings-help-search = /           search the rows
settings-help-test = Ctrl+T      test the endpoint (or the row's [Test])
settings-help-save = Ctrl+S      save the draft
settings-help-esc = Esc         cancel — nothing is saved

# ── Messages that end up in a shared setup state machine ──
settings-starting = starting…
settings-no-home = no home directory: the private instance cannot be installed
settings-no-ai-to-test = no AI is configured — nothing to test
settings-set-endpoint-first = set the endpoint first

# ── The web-search / page-fetching sub-flows (the panel skin) ──
settings-sub-scanning = scanning for a running instance…
settings-sub-search-title = where should web search come from?
settings-sub-connect-searxng = connect to a SearXNG instance
settings-sub-address = Address
settings-sub-testing = testing…
settings-sub-connected = ✓ connected — it answered a test search
settings-sub-test-search = test search: { $sample }
settings-sub-blocked = ⚠ reachable, but search is blocked (403)
settings-sub-fix = fix: { $fix }
settings-sub-down = ✗ { $reason }
settings-sub-untested = — not tested yet (Ctrl+T)
settings-sub-install-searxng = install Basher's private SearXNG
settings-sub-searxng-deps = uv + a private Python environment, run by granian
settings-sub-install-dir = install dir: { $dir }
settings-sub-searxng-size = ≈450 MB on disk · starts and stops with Basher
settings-sub-installing-searxng = installing SearXNG — { $label }
settings-sub-searxng-running = ✓ Basher's private SearXNG is running
settings-sub-search-connected = ✓ web search is connected
settings-sub-enabled = enabled — saved with this panel
settings-sub-searxng-failed = ✗ SearXNG could not be installed
settings-sub-draft-unchanged = your draft was not changed
settings-sub-fetch-title = how should Basher fetch pages?
settings-sub-connect-crawl4ai = connect to a crawl4ai server
settings-sub-testing-url = testing { $url } …
settings-sub-ok = ✓ { $message }
settings-sub-err = ✗ { $message }
settings-sub-fetch-enter = Enter uses this server — only once it tested
settings-sub-install-fetcher = install Basher's page fetcher
settings-sub-fetcher-deps = trafilatura in a private uv environment · run on demand
settings-sub-fetcher-size = ≈20 MB on disk
settings-sub-installing-fetcher = installing the page fetcher
settings-sub-fetch-ready = ✓ page fetching is ready
settings-sub-fetch-failed = ✗ the page fetcher could not be installed
settings-sub-title-search = basher — web search
settings-sub-title-fetch = basher — page fetching
settings-sub-skip-search =   Skip — no web search (s)
settings-sub-skip-fetch =   Skip — no page fetching (s)
settings-sub-done = [ Done ]
settings-sub-cancel = [ Cancel ]
settings-sub-hint-searxng-detecting = s — skip web search · Esc — back
settings-sub-hint-searxng-mode = ↑/↓ — option · Enter — choose · s — skip web search · Esc — back
settings-sub-hint-connect = Ctrl+T — test · Enter — use (only once tested) · Esc — back
settings-sub-hint-consent = Enter — install now · s — skip · Esc — back
settings-sub-hint-installing = s — skip · Esc — back (the install keeps running)
settings-sub-hint-success = Enter — done · s — skip · Esc — back
settings-sub-hint-failed = Enter — retry · c — connect instead · s — skip · Esc — back
settings-sub-hint-fetch-mode = ↑/↓ — option · Enter — choose · s — skip page fetching · Esc — back
settings-sub-hint-fetch-connect = ↑/↓ — field · Ctrl+T — test · Enter — use (only once tested) · Esc — back
