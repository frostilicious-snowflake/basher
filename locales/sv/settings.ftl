# The settings panel's own copy (task 078).

# ── Appearance: the Language row (task 078, DC-066) ──
settings-language = Språk
settings-language-auto = Auto (system)
settings-language-english = Engelska
settings-language-swedish = Svenska
settings-language-hint = språket för Bashers egna texter

# ── Section headings and their one-word state ──
settings-section-ai = AI
settings-section-tools = Verktyg
settings-section-appearance = Utseende
settings-section-general = Allmänt
settings-state-endpoint = endpoint
settings-state-local = lokal
settings-state-off = av
settings-state-tools-on = { $count } på
settings-state-read-only = skrivskydd
settings-state-read-write = läs/skriv

# ── Row labels ──
settings-ai-mode = AI-läge
settings-local-model = Lokal modell
settings-cached-models = Cachade modeller
settings-context-window = Kontextfönster
settings-endpoint-url = Endpoint-URL
settings-api-key = API-nyckel
settings-model = Modell
settings-ghost = Spöktext
settings-web-search = Websökning
settings-page-fetching = Sidhämtning
settings-journal = Journal
settings-notes = Anteckningar
settings-memory-cwd = Minnesomfång för cwd
settings-theme = Tema
settings-splash = Splash-intro
settings-startup-banner = Startup-banner
settings-text-width = Textbredd
settings-read-only = Skrivskydd
settings-approval-policy = Godkännandepolicy
settings-approval-policy-confirm-risky = Bekräfta riskfyllda
settings-approval-policy-confirm-all = Bekräfta alla
settings-approval-policy-auto = Auto (AUTO)

# ── Row hints ──
settings-endpoint-hint = serverns /v1-adress
settings-open-terminal = Öppna Terminal är alltid tillgängligt för AI (dess shell-verktyg behöver det)
settings-open-terminal-port = Öppna Terminal är alltid tillgängligt för AI (dess shell-verktyg behöver det) · körs på port { $port }
settings-search-hint-on = Enter ändrar det
settings-search-hint-off = AI svarar från sin egen kunskap
settings-fetch-hint-off = läser sidorna som en sökning hittar
settings-fetch-managed-hint = trafilatura · Enter ändrar det
settings-journal-hint = revisionslogg + fil-ögonblicksbilder
settings-notes-hint = en anteckningsbok som AI behåller mellan sessioner
settings-memory-hint = kom ihåg minne endast i nuvarande katalog
settings-splash-hint = logotypen vid startup
settings-banner-hint = logotypen ovanför första prompten
settings-text-width-hint = 0 = full bredd
settings-ghost-hint = föreslå ett kommando medan du skriver naturligt språk
settings-read-only-hint = AI svarar, men kör aldrig ett kommando
settings-approval-policy-hint = fråga före destruktiva kommandon
settings-approval-policy-auto-hint = ⚠ AUTO: kör kommandon utan prompt — hårdspärrlistan och skrivskyddat läge nekar fortfarande

# ── Animeringar (task 097, DC-084): huvudväxeln och en rad per effekt ──
settings-animations = Animeringar
settings-animations-hint = en växel för alla effekter — av betyder direkt
settings-animation-panel = Panel
settings-animation-panel-hint = sidopanelen glider in och ut
settings-animation-transcript = Konversation
settings-animation-transcript-hint = konversationen flödar mellan rutnätet och panelen
settings-animation-clear = Rensa
settings-animation-clear-hint = clear suger in tecknen mot mitten
settings-animation-output = Utdata
settings-animation-output-hint = ny utdata faller in rad för rad
settings-animation-modal = Fönster
settings-animation-modal-hint = Bashers skärmar tonar in istället för att poppa
settings-animation-prompt = Prompt
settings-animation-prompt-hint = en stöt på prompten när en rad skickas

# ── Row values ──
settings-search-managed = Bashers egen instans
settings-fetch-managed = Bashers egen hämtare
settings-fetch-connected = ansluten
settings-context-unset = ej inställd
settings-text-width-full = 0 (full bredd)
settings-env-key = (env: BASHER_LLM_API_KEY)
settings-model-pick = välj en modell
settings-model-listing = listar modeller…
settings-model-error = ⚠ { $error } · Enter skriver en
settings-model-found = { $count } hittade · skriv för att filtrera
settings-model-filter = skriv för att filtrera · Enter skriver en
settings-mode-openai = OpenAI-kompatibel
settings-mode-local = Lokal (hanterad)
settings-mode-off = Av
settings-mode-openai-hint = vilken OpenAI-kompatibel server som helst
settings-mode-local-hint = Basher kör den åt dig · { $device }
settings-mode-off-hint = av — ←/→ startar assistenten
settings-local-model-value = { $label } ({ $size })
settings-local-model-hint = { $runtime } · ~{ $size } RAM · { $tools }
settings-cached-models-none = inga
settings-cached-models-hint = Enter två gånger rensar de nedladdade modellfilerna
settings-cached-models-confirm = tryck Enter igen för att radera { $size } cachade modeller
settings-cached-models-deleted = ✓ frigjorde { $size } cachade modeller
settings-cached-models-empty = inga cachade modeller att radera
settings-cached-models-error = ✗ kunde inte radera cachen: { $error }
settings-runtime-ready = runtime redo
settings-runtime-missing = runtime saknas
settings-tools-yes = verktyg
settings-tools-no = inga verktyg
settings-usage = { $ring }▏ { $pct }% använt
settings-banner-always = alltid
settings-banner-first-launch = första start
settings-banner-never = aldrig

# ── Theme descriptions (the Appearance row's hint) ──
settings-theme-desc-tokyo-night = sval blågrå mörk
settings-theme-desc-gruvbox-dark = varm bärnstensmörk
settings-theme-desc-nord = sval desaturerad mörk
settings-theme-desc-solarized-light = ljus bakgrund

# ── Status lines (the inline [Test] reports) ──
settings-status-probing = ↳ ⟳ undersöker…
settings-search-up = ↳ ✓ { $sample }
settings-search-blocked = ↳ ⚠ JSON API blockerad (403) — { $fix }
settings-search-down = ↳ ✗ { $reason }
settings-fetch-testing = ↳ ⟳ testar { $target } …
settings-fetch-ok = ↳ ✓ { $message }
settings-fetch-err = ↳ ✗ { $message }
settings-llm-testing = ↳ ⟳ testar { $target } … { $secs }s
settings-llm-ok = ↳ ✓ { $message }
settings-llm-err = ↳ ✗ { $message }

# ── Footer legend (the keys that apply to the focused row) ──
settings-footer-model = skriv för att filtrera · d väljer · Enter skriver · Ctrl+T test · ↑/↓ flytta · Esc avbryt
settings-footer-endpoint = Enter redigerar · Ctrl+T testar den · ↑/↓ flytta · Tab nästa · Esc avbryt
settings-footer-tool = ←/→ på/av · Enter konfigurerar · Ctrl+T test · ↑/↓ flytta · Esc avbryt
settings-footer-ai = ←/→ på/av · Enter ändrar typ · ↑/↓ flytta · Tab nästa · Esc avbryt
settings-footer-local-model = ←/→ eller Enter väljer en annan modell · ↑/↓ flytta · Esc avbryt
settings-footer-delete-models = Enter två gånger raderar de cachade modellerna · ↑/↓ flytta · Esc avbryt
settings-footer-cycle = ←/→ eller Enter ändrar den · ↑/↓ flytta · Tab nästa · Esc avbryt
settings-footer-flip = ←/→ eller Enter vänder den · ↑/↓ flytta · Tab nästa · Esc avbryt
settings-footer-edit = Enter redigerar · ↑/↓ flytta · Tab nästa · Esc avbryt
settings-footer-save = Enter sparar · Esc avbryt
settings-footer-cancel = Enter avbryt (inget sparas)
settings-footer-default = ↑/↓ flytta · ←/→ ändra · Enter öppnar · Tab nästa · / sök · ? tangenter · Esc avbryt

# ── Chrome: title, buttons, filter, toggles ──
settings-title = basher — inställningar
settings-unsaved = ● osparat
settings-heading = { $title } — { $state }
settings-save = Spara
settings-cancel = Avbryt
settings-save-button = [ Save ]
settings-cancel-button = [ Cancel ]
settings-toggle-on = [ ON ]
settings-toggle-off = [ OFF ]
settings-test-button = [Test]
settings-filter-open = filter: { $text }▌   (Enter behåll · Esc rensa)
settings-filter-closed = filter: { $text }   (/ redigera · Esc rensa)

# ── The `?` help overlay ──
settings-help-title = basher — inställningar · tangenter
settings-help-any-key = vilken tangent som helst stänger
settings-help-move = ↑ / ↓       flytta mellan rader
settings-help-tab = Tab / ⇧Tab  nästa / föregående rad
settings-help-change = ← / →       ändra markerat värde (på/av, nästa tema …)
settings-help-enter = Enter       redigera fält, öppna verktygsinställningar, spara
settings-help-type = type        på Modell-raden: filtrera endpointens modeller
settings-help-d = d           på Modell-raden: öppna modellväljaren
settings-help-search = /           sök i raderna
settings-help-test = Ctrl+T      testa endpointen (eller radens [Test])
settings-help-save = Ctrl+S      spara utkast
settings-help-esc = Esc         avbryt — inget sparas

# ── Messages that end up in a shared setup state machine ──
settings-starting = startar…
settings-no-home = ingen hemkatalog: den privata instansen kan inte installeras
settings-no-ai-to-test = ingen AI är konfigurerad — inget att testa
settings-set-endpoint-first = ställ in endpoint först

# ── The web-search / page-fetching sub-flows (the panel skin) ──
settings-sub-scanning = skannar efter körande instans…
settings-sub-search-title = var ska websökningen komma ifrån?
settings-sub-connect-searxng = anslut till en SearXNG-instans
settings-sub-address = Adress
settings-sub-testing = testar…
settings-sub-connected = ✓ ansluten — den svarade på en testsökning
settings-sub-test-search = testsökning: { $sample }
settings-sub-blocked = ⚠ nåbar, men sökning är blockerad (403)
settings-sub-fix = åtgärd: { $fix }
settings-sub-down = ✗ { $reason }
settings-sub-untested = — ej testad än (Ctrl+T)
settings-sub-install-searxng = installera Bashers privata SearXNG
settings-sub-searxng-deps = uv + en privat Python-miljö, körs via granian
settings-sub-install-dir = installationsmapp: { $dir }
settings-sub-searxng-size = ≈450 MB på disk · startar och stoppar med Basher
settings-sub-installing-searxng = installerar SearXNG — { $label }
settings-sub-searxng-running = ✓ Bashers privata SearXNG körs
settings-sub-search-connected = ✓ websökning är ansluten
settings-sub-enabled = aktiverad — sparad med denna panel
settings-sub-searxng-failed = ✗ SearXNG kunde inte installeras
settings-sub-draft-unchanged = ditt utkast ändrades inte
settings-sub-fetch-title = hur ska Basher hämta sidor?
settings-sub-connect-crawl4ai = anslut till en crawl4ai-server
settings-sub-testing-url = testar { $url } …
settings-sub-ok = ✓ { $message }
settings-sub-err = ✗ { $message }
settings-sub-fetch-enter = Enter använder denna server — endast efter test
settings-sub-install-fetcher = installera Bashers sidhämtare
settings-sub-fetcher-deps = trafilatura i en privat uv-miljö · körs vid behov
settings-sub-fetcher-size = ≈20 MB på disk
settings-sub-installing-fetcher = installerar sidhämtaren
settings-sub-fetch-ready = ✓ sidhämtning är redo
settings-sub-fetch-failed = ✗ sidhämtaren kunde inte installeras
settings-sub-title-search = basher — websökning
settings-sub-title-fetch = basher — sidhämtning
settings-sub-skip-search =   Hoppa över — ingen websökning (s)
settings-sub-skip-fetch =   Hoppa över — ingen sidhämtning (s)
settings-sub-done = [ Done ]
settings-sub-cancel = [ Cancel ]
settings-sub-hint-searxng-detecting = s — hoppa över websökning · Esc — tillbaka
settings-sub-hint-searxng-mode = ↑/↓ — alternativ · Enter — välj · s — hoppa över websökning · Esc — tillbaka
settings-sub-hint-connect = Ctrl+T — testa · Enter — använd (endast efter test) · Esc — tillbaka
settings-sub-hint-consent = Enter — installera nu · s — hoppa över · Esc — tillbaka
settings-sub-hint-installing = s — hoppa över · Esc — tillbaka (installationen fortsätter)
settings-sub-hint-success = Enter — klart · s — hoppa över · Esc — tillbaka
settings-sub-hint-failed = Enter — försök igen · c — anslut istället · s — hoppa över · Esc — tillbaka
settings-sub-hint-fetch-mode = ↑/↓ — alternativ · Enter — välj · s — hoppa över sidhämtning · Esc — tillbaka
settings-sub-hint-fetch-connect = ↑/↓ — fält · Ctrl+T — testa · Enter — använd (endast efter test) · Esc — tillbaka
