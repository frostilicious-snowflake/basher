# Shared setup copy: the web-search and page-fetch flows, and the sidecar
# install progress they report. Used by BOTH the wizard and the settings panel
# (that is the point of src/setup — DC-050). Keys are hyphen-namespaced.

# ── Web search (SearXNG) ────────────────────────────────────────────────────
setup-searxng-json-blocked = SearXNG nekade JSON API:et (403). Lösning: { $fix }
setup-searxng-timeout = kunde inte nå SearXNG på { $base } (timeout)
setup-searxng-nothing-listening = inget lyssnar på { $base }
setup-searxng-request-failed = förfrågan till { $base } misslyckades: { $err }
setup-searxng-http-status = SearXNG på { $base } svarade med HTTP { $status }
setup-searxng-read-failed = kunde inte läsa svaret från SearXNG på { $base }: { $err }
setup-searxng-not-json = SearXNG på { $base } returnerade inte JSON
setup-searxng-no-results = (inga resultat för 'test')
setup-searxng-no-title = (ingen titel)
setup-searxng-mode-found = Använd den körande instansen på { $url }
setup-searxng-mode-found-note = den svarade på en testsökning
setup-searxng-mode-connect = Anslut till en instans…
setup-searxng-mode-connect-note = skriv in en adress, testa den sedan
setup-searxng-mode-install = Låt Basher installera och köra en egen SearXNG
setup-searxng-mode-install-note = ≈450 MB på disk · körs som din användare · startar och stoppar med Basher
setup-searxng-mode-off = Stäng av webbsökning
setup-searxng-mode-off-note = AI:n svarar endast utifrån sin egen kunskap
setup-searxng-blocks-json = { $url } svarade men blockerar JSON API:et — { $fix }
setup-searxng-install-no-result = installationen avslutades utan att rapportera ett resultat — kontrollera SearXNG-loggen bredvid installationskatalogen
setup-searxng-first-search-slow = den första sökningen var långsam (en motor hängde sig) — instansen är uppe och kommer att värmas upp
setup-searxng-private-blocks-json = den privata instansen startade men blockerar JSON API:et — { $fix }
setup-searxng-private-no-answer = den privata instansen svarade inte på { $base }

# ── Page fetching (crawl4ai / trafilatura) ──────────────────────────────────
setup-fetch-no-home = ingen hemkatalog: fetchern kan inte installeras
setup-fetch-fetched = hämtade example.com
setup-fetch-not-crawl4ai = { $base } svarade, men inte som crawl4ai (förväntade mig ett markdown-svar)
setup-fetch-not-crawl4ai-404 = { $base } är inte en crawl4ai-server: dess markdown-endpoint saknas (sidhämtning kräver crawl4ai där, eller en brygga framför den)
setup-fetch-token-rejected = { $base } nekade token ({ $status }) — kontrollera API-nyckeln
setup-fetch-answered = { $base } svarade { $status }: { $head }
setup-fetch-error = { $base }: { $err }
setup-fetch-mode-own = Låt Basher installera en egen fetcher
setup-fetch-mode-own-note = trafilatura i en privat miljö · ≈20 MB · läser artiklar och dokumentation
setup-fetch-mode-connect = Anslut till en crawl4ai-server…
setup-fetch-mode-connect-note = skriv in en adress, testa den sedan · renderar JavaScript
setup-fetch-mode-off = Hämta inte sidor
setup-fetch-mode-off-note = AI:n arbetar utifrån sökresultat och sin egen kunskap
setup-fetch-ready = Bashers egen fetcher är redo ({ $dir })
setup-fetch-connected = ansluten till { $url } — { $message }

# ── Shared across both flows ────────────────────────────────────────────────
setup-preparing = förbereder
setup-type-address-first = skriv in en adress först
setup-searxng-saved-untested = sparad — inte kontrollerad än
setup-fetch-saved-untested = sparad — inte kontrollerad än
setup-progress-starting = startar…
setup-progress-done = klar
setup-progress-retrying = försöker igen…

# ── SearXNG sidecar: install progress ───────────────────────────────────────
sidecar-searxng-stage-uv = förbereder uv
sidecar-searxng-stage-download = laddar ner källkoden
sidecar-searxng-stage-extract = packar upp källkoden
sidecar-searxng-stage-environment = skapar Python-miljön
sidecar-searxng-stage-dependencies = installerar beroenden
sidecar-searxng-stage-starting = startar servern
sidecar-searxng-stage-ready = redo
sidecar-searxng-stage-failed = misslyckades
sidecar-searxng-step-download = laddar ner SearXNG-källkoden…
sidecar-searxng-step-venv = skapar Python-miljön…
sidecar-searxng-step-deps = installerar beroenden…
sidecar-searxng-step-extract = packar upp SearXNG-källkoden…
sidecar-searxng-running = ✓ körs på port { $port }
sidecar-searxng-starting = startar webbsökning…
sidecar-searxng-installing-uv = installerar uv…
sidecar-searxng-tool-missing = `{ $tool }` hittades inte — installera det och försök igen
sidecar-searxng-start-failed = misslyckades med att starta SearXNG-servern ({ $program }): { $err }
sidecar-searxng-exited = SearXNG-servern avslutades under uppstarten (se { $log })
sidecar-searxng-unhealthy = SearXNG blev inte hälsosam inom { $secs }s (se { $log })

# ── Page-fetch sidecar: install progress ────────────────────────────────────
sidecar-fetch-stage-uv = förbereder uv…
sidecar-fetch-stage-venv = skapar en privat Python-miljö…
sidecar-fetch-stage-deps = installerar sidläsaren (trafilatura)…
sidecar-fetch-stage-ready = redo
sidecar-fetch-missing-command = miljön installerades men trafilatura-kommandot saknas
