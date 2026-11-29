compaction-the-model-returned-an-empty-summary = modellen returnerade en tom sammanfattning
events-ran-command = körde: { $command }
events-reading-path = läser { $path }
events-wrote-path = skrev { $path }
events-listing-path = listar { $path }
events-searching-query = söker efter { $query }
events-searching-the-web-query = söker på webben: { $query }
events-undo-restore-target = ångra återställ { $target }
events-undo-list = ångra lista
events-basher-action = Basher: { $action }
events-remember = kom ihåg: { $arg1 }
events-recall = hämta: { $arg1 }
events-recall-recent-notes = hämta (senaste anteckningar)
events-forget-number = glöm #{ $number }
events-forget-id = glöm #{ $id }
mod-compressing-messages-tokens = (komprimerar: { $arg1 } meddelanden, ~{ $arg2 } tokens)
mod-the-model-returned-an-empty-response-retrying = modellen returnerade ett tomt svar — försöker igen
mod-the-model-returned-an-empty-response = modellen returnerade ett tomt svar
mod-reached-the-round-limit-rounds-stopping = nådde gränsen för antal rundor ({ $arg1 } rundor); avbryter
persistence-failed-to-serialize-the-conversation-err = misslyckades med att serialisera konversationen: { $err }
persistence-ai-conversation = AI-konversation
persistence-failed-to-serialize-the-message-err = misslyckades med att serialisera meddelandet: { $err }
trust-no-prefix-rules = inga prefix-regler
trust-prefix-rule =
    { $arg2 ->
        [s] { $arg1 } prefix-regler: { $arg3 }
        *[other] { $arg1 } prefix-regel: { $arg3 }
    }
trust-auto-on = AUTO på
trust-auto-off = AUTO av
trust-no-explicit-commands = inga explicita kommandon
trust-trust = förtroende — { $arg1 }
app-undo-external-change-detected-r-restore-anyway = :undo — ⚠ extern ändring upptäckt · r återställ ändå · Esc avbryt
app-r-again-to-restore-anyway-esc-cancels = tryck r igen för att återställa ändå · Esc avbryter
app-undo-operation-s-move-enter-preview-r =
    { $arg1 ->
        [1] :undo — { $arg1 } operation · ↑/↓ flytta · Enter förhandsgranska · r återställ · Esc stäng
        *[other] :undo — { $arg1 } operationer · ↑/↓ flytta · Enter förhandsgranska · r återställ · Esc stäng
    }
app-saves = { $arg1 } sparade versioner
app-file =
    { $arg2 ->
        [s] { $arg1 } filer
        *[other] { $arg1 } fil
    }
app-partial = {" "}(partiell)
app-no-snapshot = {" "}— ingen ögonblicksbild
app-history-of-tab-scope-enter-insert-alt = historik ({ $arg1 }) — { $arg2 } av { $arg3 } · Tab omfång · Enter infoga · Alt+Enter kör · Esc stäng
app-no-history-yet = ingen historik än
app-sessions-type-to-filter-move-enter-resume = sessioner ({ $arg1 }) — skriv för att filtrera · ↑/↓ flytta · Enter återuppta · Esc stäng
app-no-matching-sessions = inga matchande sessioner
app-info-scroll-hint = ↑/↓ rulla · Esc stäng
app-turns-turn =
    { $arg1 ->
        [s] { $turns } turer
        *[other] { $turns } tur
    }
app-resumed-session-from-time-messages-messages = ↻ återupptagen session från { $time } ({ $messages } meddelanden)
app-reasoning = Tänker…
app-reasoning-2 = Tänker { $arg1 }
app-too-large-for-the-clipboard-kb-use = för stor för urklippet ({ $arg1 } KB) — använd :export file
app-clipboard-write-failed-err = skrivning till urklipp misslyckades: { $err }
app-error-err = fel: { $err }
app-stopped = stoppad
app-prefix-you-lane = { $prefix }du: { $lane }
app-prefix-queued-line = { $prefix }köad: { $line }
app-queued-queued-enter-runs-the-next-esc = · { $queued } i kö — Enter kör nästa, Esc tar bort { $arg1 }
app-describing = ┆ beskriver…
app-no-screen = ingen skärm
app-screen-screen-lines-lines = skärm: { $screen_lines } rader
app-screen-screen-lines = skärm: { $screen_lines }
app-screen = skärm: { $arg1 }
app-ai-app-mode = AI · app-läge
app-ai-side-panel = AI · sidopanel
app-new = ↓ ny
app-ask-about-what-is-on-screen = Fråga om det som syns på skärmen.
app-esc-returns-to-the-app-wheel-or = Esc återgår till appen · scrollhjul eller pilar för att skrolla
app-shift-wheel-over-an-app-scrolls-too = Shift+scroll över en app scrollar också · { $arg1 } stänger
app-the-agent-thread-died-before-finishing-the = agent-tråden dog innan turen avslutades
app-local-model-not-installed-open-settings-to = lokal modell inte installerad — öppna :settings för att ladda ner { $arg1 }
app-local-model-mode-is-on-but-no = lokalt modelläge är påslaget men ingen modell är vald — öppna :settings
app-the-terminal-is-too-narrow-for-the = terminalen är för smal för sidopanelen (behöver { $PANEL_MIN_TERMINAL_COLS } kolumner)
app-unterminated-quote-line-talk-to-the-assistant = oavslutade citattecken: { $line } — prata med assistenten? [y/N]
app-who-asked-to-quit-basher-quit-y = { $who } bad om att avsluta Basher — avsluta? [y/N]
app-quit-basher-y-n = avsluta Basher? [y/N]
app-a-full-screen-app-took-the-screen = en helskärmsapp tog över skärmen — assistentens svar hamnar i sidopanelen ({ $arg1 })
app-the-assistant = assistenten
app-ai-mode-stays-off-while-a-full = AI-läge förblir avstängt medan en helskärmsapp äger skärmen
app-a-turn-is-running-ctrl-space-toggles = en tur körs — Ctrl+Space växlar AI-läge efteråt
app-nothing-is-selected-drag-over-the-text = inget är markerat — dra över texten med musen
app-copied-chars-chars-1-line = kopierade { $chars } tecken · 1 rad
app-copied-chars-chars-lines-lines = kopierade { $chars } tecken · { $lines } rader
app-ai-is-not-configured = AI är inte konfigurerad
app-ai-mode-on-type-a-message-for = AI-läge på — skriv ett meddelande till assistenten, Ctrl+Space eller Esc för att avsluta
app-a-turn-is-running-esc-stops-it = en tur körs — Esc stoppar den före :reset
app-reset-err = återställning: { $err }
app-reset-interrupted-the-foreground-job-and-reset = återställning: avbröt förgrundsjobbet och återställde terminalen ({ $arg1 })
app-ai-is-not-configured-2 = AI är inte konfigurerad
app-the-terminal-is-too-narrow-for-the-2 = terminalen är för smal för sidopanelen (behöver { $PANEL_MIN_TERMINAL_COLS } kolumner)
app-answer-the-approval-first-y-n-d = svara på godkännandet först (y/N/d/a)
app-a-turn-is-already-running-wait-for = en tur körs redan — vänta tills den är klar
app-nothing-can-take-a-paste-right-now = inget kan ta emot en inklistring just nu — ingen prompt har fokus
app-unknown-built-in-command-name-press-f1 = okänt inbyggt kommando '{ $name }' — tryck F1 för kommandolistan
app-that-command-belongs-to-the-shell-prompt = det kommandot tillhör shell-prompten — Esc återgår till appen
app-a-turn-is-running-esc-stops-it-2 = en tur körs — Esc stoppar den först, sedan öppnas inställningar
app-settings-saved-the-new-config-is-active = inställningar sparade — den nya konfigurationen är aktiv (ingen omstart behövs)
app-read-only-mode = skrivskydd { $arg1 }
app-quit-cancelled = avslut avbrutet
app-a-turn-is-running-esc-stops-it-3 = en tur körs — Esc stoppar den först, sedan avsluta
app-a-turn-is-running-undo-is-unavailable = en tur körs — :undo är otillgängligt tills den är klar
app-journal-not-initialized-nothing-to-undo = journal: inte initierad — inget att ångra
app-no-undoable-operations-in-the-journal = inga ångringsbara operationer i journalen
app-journal-not-initialized = journal: inte initierad
app-journal-not-initialized-2 = journal: inte initierad
app-journal-not-initialized-no-history = journal: inte initierad — ingen historik
app-a-turn-is-running-resume-is-unavailable = en tur körs — :resume är otillgängligt tills den är klar
app-no-config-directory-no-saved-sessions = ingen konfigurationskatalog — inga sparade sessioner
app-no-saved-sessions-yet = inga sparade sessioner än
app-already-in-this-conversation = redan i denna konversation
app-could-not-restore-the-session-cwd-err = kunde inte återställa sessionens cwd: { $err }
app-resumed-a-saved-conversation-panel-history-reset = återupptog en sparad konversation — panelhistorik återställd
app-unknown-built-in-command-name-press-f1-2 = okänt inbyggt kommando '{ $name }' — tryck F1 för kommandolistan
app-journal-not-initialized-3 = journal: inte initierad
app-memory-removed = minne: tog bort '{ $arg1 }'
app-memory-no-such-entry = minne: ingen sådan post
app-notes-unavailable-no-config-directory = anteckningar: otillgängliga (ingen konfigurationskatalog)
app-notes-removed = anteckningar: tog bort #{ $arg1 } — { $arg2 }
app-notes-no-note-matches-target = anteckningar: ingen anteckning matchar '{ $target }'
app-notes-note-text-save-a-fact-by = anteckningar: :note <text> — spara ett faktum manuellt
app-notes = anteckningar: { $arg1 } #{ $arg2 } — { $arg3 }
app-notes-err = anteckningar: { $err }
app-trust-all-rules-cleared = förtroende: alla regler rensade
app-trust-all-rules-cleared-2 = förtroende: alla regler rensade
app-trust-no-rules = förtroende: inga regler
app-unknown-built-in-command-name-try-settings = okänt inbyggt kommando '{ $name }' — prova :settings, :ro, :skills, :journal, :undo, :explain, :export, :resume, :memory, :notes, :trust, :afk, :new, :compress, :kill, :copy, :reset, :exit
app-kill-the-terminal-service-is-not-running = kill: terminaltjänsten körs inte — inget att avsluta
app-kill-no-commands-nothing-has-been-run = kill: inga kommandon (inget har körts i denna session)
app-kill-no-commands-are-running = kill: inga kommandon körs
app-kill-stopped-stopped-command-s =
    { $stopped ->
        [1] kill: stoppade { $stopped } kommando{ $arg1 }
        *[other] kill: stoppade { $stopped } kommandon{ $arg1 }
    }
app-failed = {" "}— misslyckades: { $arg1 }
app-kill-stopped-id = kill: stoppade { $id }{ $arg1 }
app-cancel-requested-verb-running-count-command-s =
    { $running_count ->
        [1] avbryt: begärt ({ $verb }, { $running_count } kommando körs, { $arg1 } för signal)
        *[other] avbryt: begärt ({ $verb }, { $running_count } kommandon körs, { $arg1 } för signal)
    }
app-cancel-service-unreachable-pids-not-signalled = avbryt: tjänsten är oåtkomlig — { $pids } signalerades inte
app-stopped-cancelling-first-command-the-terminal-service = stoppad: avbryter '{ $first_command }'… (terminaltjänsten är oåtkomlig — { $pids } lämnas till OS)
app-cancel-verb-sent-to-pid-ms-ms = avbryt: { $verb } skickades till { $pid } ({ $ms } ms sedan trycket)
app-cancel-kill-failed-for-pid-err = avbryt: kill misslyckades för { $pid }: { $err }
app-stopped-cancelling-first-command = stoppad: avbryter '{ $first_command }'…
app-stopped-cancelling-first-command-kill-failed = stoppad: avbryter '{ $first_command }'… — kill misslyckades: { $arg1 }
app-turn-end-command-s-still-running-pids =
    { $arg1 ->
        [1] Tur avslutad: { $arg1 } kommando körs fortfarande — { $pids } kvar (DC-015)
        *[other] Tur avslutad: { $arg1 } kommandon körs fortfarande — { $pids } kvar (DC-015)
    }
app-turn-ended-command-s-still-running-pids =
    { $arg1 ->
        [1] Tur avslutad — { $arg1 } kommando körs fortfarande ({ $pids }) — :kill listar dem
        *[other] Tur avslutad — { $arg1 } kommandon körs fortfarande ({ $pids }) — :kill listar dem
    }
app-turn-end-service-unreachable-pids-left-running = Tur avslutad: tjänsten är oåtkomlig — { $pids } kvar
app-turn-ended-pids-left-running-the-terminal = Tur avslutad — { $pids } kvar (terminaltjänsten är oåtkomlig — :kill när den är tillbaka)
app-turn-end-sigterm-sent-to-pid = Tur avslutad: SIGTERM skickades till { $pid }
app-turn-end-kill-failed-for-pid-err = Tur avslutad: avslutning misslyckades för { $pid }: { $err }
app-turn-ended-stopped-stopped-command-s-started =
    { $stopped ->
        [1] Tur avslutad — stoppade { $stopped } kommando startade av den ('{ $first }')
        *[other] Tur avslutad — stoppade { $stopped } kommandon startade av den ('{ $first }')
    }
app-turn-ended-killing-first-failed = Tur avslutad — försökte avsluta '{ $first }'… misslyckades: { $arg1 }
app-stopped-2 = stoppad
app-stopped-3 = stoppad
app-a-turn-is-running-esc-stops-it-4 = en tur körs — Esc stoppar den först, sedan :explain
app-explain-is-unavailable-while-a-full-screen = explain är inte tillgänglig när en helskärmsapp används
app-ai-is-not-configured-3 = AI är inte konfigurerad
app-nothing-to-explain-run-a-command-first = inget att förklara — kör ett kommando först
app-a-full-screen-app-owns-the-screen = en helskärmsapp används — tryck { $arg1 } för att fråga i sidopanelen
app-local-model-mode-is-on-but-no-2 = lokal modell-läge är på men ingen modell är vald (öppna :settings)
app-starting-the-local-model = startar lokal modell…
app-no-home-directory-the-local-model-cannot = ingen hemkatalog: lokal modell kan inte hanteras
app-starting-the-terminal-service = startar terminaltjänsten…
app-starting-web-search = startar webbsökning…
app-the-terminal-service-failed-to-start-err = terminaltjänsten kunde inte startas: { $err }
app-no-home-directory-the-terminal-service-cannot = ingen hemkatalog: terminaltjänsten kan inte hanteras
app-web-search-is-unavailable-err = webbsökning är inte tillgänglig: { $err }
app-no-home-directory-web-search-cannot-be = ingen hemkatalog: webbsökning kan inte hanteras
app-could-not-sync-the-agent-s-working = kunde inte synkronisera agentens arbetskatalog: { $err }
app-compaction-failed-err-the-turn-proceeds-without = komprimering misslyckades: { $err } — turen fortsätter utan den
app-trust-r-is-now-auto-approved-this = förtroende: '{ $r }' är nu automatiskt godkänd (endast denna session)
app-trust-nothing-to-add = förtroende: inget att lägga till
app-trust-nothing-to-add-2 = förtroende: inget att lägga till
app-the-prompt-queue-is-full-queue-max = promptkön är full ({ $QUEUE_MAX }) — vänta på turen, eller Esc rensar den
app-dropped-dropped-queued-prompt-s =
    { $dropped ->
        [1] tog bort { $dropped } köad prompt
        *[other] tog bort { $dropped } köade prompter
    }
app-no-conversation-to-compact-start-an-ai = ingen konversation att komprimera (starta en AI-konversation först)
app-a-turn-is-running-wait-for-it = en tur körs — vänta tills den är klar (eller tryck Esc) före :compact
app-no-conversation-to-compress-start-an-ai = ingen konversation att komprimera (starta en AI-konversation först)
app-compaction-needs-a-context-size-set-one = komprimering kräver en kontextstorlek — ställ in i :settings
app-nothing-to-compact-yet-the-conversation-is = inget att komprimera än (konversationen är för kort)
app-compressing-the-context = komprimerar kontexten…
app-compaction-failed-err = komprimering misslyckades: { $err }
app-ran-n-command-on-its-own-auto = körde { $n } kommando{ $arg1 } på egen hand — AUTO är fortfarande på (`:go off` stoppar det)
app-auto-is-still-on-nothing-ran-on = AUTO är fortfarande på — inget kördes på egen hand denna tur
app-the-assistant-asked-to-quit-confirm-when = assistenten bad om att avsluta — bekräfta när helskärmsappen stängs
app-the-assistant-2 = assistenten
app-the-assistant-asked-to-open-settings-exit = assistenten bad om att öppna inställningar — stäng helskärmsappen först
app-a-turn-is-running-esc-stops-it-5 = en tur körs — Esc stoppar den först, sedan :go
app-ai-is-not-configured-go-needs-it = AI är inte konfigurerad — :go kräver det
app-auto-is-already-on-go-off-turns = AUTO är redan på — `:go off` stänger av det
app-auto-is-already-off = AUTO är redan av
app-auto-off-back-to-commands-ask-again = AUTO av — tillbaka till { $arg1 }: kommandon frågar igen
app-confirm-risky = bekräfta riskabla
app-confirm-all = bekräfta alla
app-auto-not-enabled = AUTO är inte aktiverat
app-ai-is-not-configured-afk-needs-it = AI är inte konfigurerad — :afk kräver det
app-afk-rides-the-running-turn-press-esc = AFK rider på den körande turen — tryck Esc för att stoppa den (vilket avslutar AFK)
app-afk-on-read-only-commands-auto-run = AFK på: kommandon med skrivskydd körs automatiskt, skrivning kräver y — Esc eller :afk avslutar
app-afk-off = AFK av
app-ai-is-not-configured-new-needs-it = AI är inte konfigurerad — :new kräver det
app-a-turn-is-running-press-esc-to = en tur körs — tryck Esc för att stoppa den, sedan :new
app-no-conversation-to-clear-the-next-turn = ingen konversation att rensa — nästa tur startar på nytt
app-new-conversation-started-the-old-one-is = ny konversation startad — den gamla sparas (prova :resume)
app-no-session-to-export-start-an-ai = ingen session att exportera (starta en AI-konversation först)
app-exported-line-s-to-the-clipboard =
    { $arg1 ->
        [1] exporterade { $arg1 } rad till urklipp
        *[other] exporterade { $arg1 } rader till urklipp
    }
app-export-failed-no-home-directory = export misslyckades: ingen hemkatalog
app-exported-to = exporterades till { $arg1 }
app-export-failed-err = export misslyckades: { $err }
app-answer-the-approval-first-y-n-d-2 = svara på godkännandet först (y/N/d/a)
app-the-turn-moved-to-the-side-panel = turen flyttades till sidopanelen — { $arg1 } hämtar tillbaka den
app-remembered = · sparat i minnet
app-stale = ⚠ inaktuell?
app-compact = komprimera ▸ { $arg1 }
app-shell-exited = skalet har avslutats
app-shutting-down-services = stänger av tjänsterna…
mod-ui-splash-expected-true-or-false-got = ui.splash: förväntade sig true eller false, fick \`{ $other }\`
mod-malformed-config-file-err = felaktig konfigurationsfil { $arg1 }: { $err }
mod-no-config-directory-available = ingen konfigurationskatalog tillgänglig
mod-failed-to-serialize-config-err = misslyckades med att serialisera konfigurationen: { $err }
export-declined = nekades
export-read-only = skrivskydd
export-stopped = stoppades
export-approved = godkänt
export-redacted = {" "}(maskerat)
export-redacted-2 = {" "}- (maskerat)
export-before-the-conversation = ## Före samtalet
export-after-the-conversation = ## Efter samtalet
mod-this-directory = denna katalog
mod-this-session = denna session
strip-new-line =
    { $arg2 ->
        [s] ↓ { $arg1 } nya rader
        *[other] ↓ { $arg1 } ny rad
    }
strip-ai-on = ai:PÅ
strip-ai-off = ai:AV
strip-waiting-for-your-command = väntar på ditt kommando
strip-working = arbetar
strip-steps-steps = {" "}· { $steps } steg
strip-queued = {" "}· { $arg1 } i kö
strip-assistant-spinner-verb-step-part-queue-part = assistent: { $spinner }{ $verb }…{ $step_part }{ $queue_part } · Esc stoppar
strip-queued-2 = { $arg1 } i kö
strip-tok = { $arg1 } token
memory-memory-empty-accept-a-ghost-suggestion-and = minne: tomt — acceptera ett förslag med spöktext så kommer det att kommas ihåg här
memory-header = minne ({ $n })
memory-stale = ⚠ inaktuell?
memory-memory = minne: { $arg1 } — { $arg2 }
memory-more = {" "}· … +{ $arg1 } fler
memory-memory-rm-n-ai-facts-notes = {" "}(:memory rm <n> · AI-fakta: :notes)
mod-journal-disabled = journal: inaktiverad
mod-journal-entries-journal-snapshots = journal: { $arg1 } poster · journal { $arg2 } · ögonblicksbilder { $arg3 }
mod-over-budget-referenced-by-recent-history = {" "}({ $arg1 } över budget — refereras till av senaste historiken)
mod-retention-d = {" "}· lagring { $arg1 } d / { $arg2 }
mod-ran-under-auto-go = {" "}· { $arg1 } kördes under AUTO (go)
restore-redacted-content-was-never-stored = { $arg1 } — maskerat (innehåll lagrades aldrig)
restore-no-snapshot-was-absent-at-command-time = { $arg1 } — ingen ögonblicksbild (saknades vid kommandotillfället)
restore-partial-snapshot-only-the-first-bytes-were = partiell ögonblicksbild — endast de första byten lagrades
restore-redacted-content-was-never-stored-not-restorable = maskerat — innehåll lagrades aldrig, kan inte återställas
restore-no-snapshot-was-absent-at-command-time-2 = ingen ögonblicksbild (saknades vid kommandotillfället)
restore-snapshot-missing-from-disk-err = ögonblicksbild saknas på disken: { $err }
restore-content-too-large-for-a-preview = innehållet är för stort för en förhandsvisning
restore-no-change-since-the-snapshot = (ingen ändring sedan ögonblicksbilden)
restore-more-changed-lines-not-shown-changed-total = … (fler ändrade rader visas ej, { $changed } totalt)
restore-partial-snapshot-only-the-first-bytes-were-2 = partiell ögonblicksbild — endast de första byten lagrades
restore-file-is-currently-missing = (filen saknas för närvarande)
restore-only-the-first-bytes-are-shown = (endast de första { $arg1 } byten visas)
restore-changed-outside-basher = ändrad utanför Basher: { $arg1 }
restore-deleted-outside-basher = raderad utanför Basher: { $arg1 }
restore-edited-outside-basher-since-time-restoring-discards = ⚠ ändrad utanför Basher sedan { $time } — återställning tar bort dessa ändringar
restore-path-changed-outside-basher = {" "}{ $path } — ändrad utanför Basher
restore-path-deleted-outside-basher = {" "}{ $path } — raderad utanför Basher
restore-restored = återställde { $arg1 }
restore-unchanged = oförändrad { $arg1 }
restore-no-snapshot-for = ingen ögonblicksbild för { $arg1 }
restore-redacted-not-restorable = maskerad (kan ej återställas) { $arg1 }
restore-conflict-file-re-created-since-left-alone = konflikt (filen har skapats på nytt, lämnas orörd) { $arg1 }
restore-partial-snapshot-prefix-only = partiell ögonblicksbild (endast prefix)
restore-nothing-to-restore = inget att återställa
restore-snapshot-missing-err = ögonblicksbild saknas: { $err }
restore-write-failed-err = skrivning misslyckades: { $err }
restore-write-failed-err-2 = skrivning misslyckades: { $err }
restore-undo = ångra: { $arg1 }
restore-restore-applied-but-the-undo-was-not = återställning utförd, men ångra-steget journalfördes inte: { $err }
mod-the-model-stream-contained-data-line-s =
    { $arg1 ->
        [1] modellströmmen innehöll { $arg1 } datarad men ingen kunde analyseras
        *[other] modellströmmen innehöll { $arg1 } datarader men ingen kunde analyseras
    }
mod-the-model-stream-ended-mid-response-err = modellströmmen avslutades mitt i svaret: { $err }
mod-connected-noun-latency-ms-ms = ansluten · { $arg1 } { $noun } · { $latency_ms }ms
mod-message-wanted-is-not-in-the-model = { $message } · '{ $wanted }' finns inte i modellistan
mod-the-endpoint-did-not-return-a-chat = endpointen returnerade inget innehåll för chat-completion
mod-could-not-reach-the-endpoint-timed-out = kunde inte nå slutpunkten (tidsgränsen nåddes)
mod-could-not-reach-the-endpoint = kunde inte nå endpointen
mod-reachable-status = nåbar · HTTP { $status }
mod-request-failed-err = begäran misslyckades: { $err }
mod-endpoint-returned-status-hint = endpointen returnerade { $status }{ $hint }
mod-the-endpoint-did-not-return-a-model = endpointen returnerade ingen modellista
notes-notes-cannot-read-err-the-note-store = anteckningar: kan inte läsa { $arg1 }: { $err } (anteckningslagringen är tom från början)
notes-notes-skipped-unreadable-record-skipped-in =
    { $arg1 ->
        [s] anteckningar: { $skipped } oläsbara poster hoppades över i { $arg2 }
        *[other] anteckningar: { $skipped } oläsbar post hoppades över i { $arg2 }
    }
notes-the-notes-store-is-unavailable-no-config = anteckningslagringen är otillgänglig (ingen konfigurationskatalog kunde hittas på den här datorn)
notes-the-note-text-is-empty = anteckningstexten är tom
notes-the-note-vanished-while-updating-it = anteckningen försvann under uppdatering
notes-cannot-write-err = kan inte skriva { $arg1 }: { $err }
notes-notes = anteckningar: { $arg1 } — { $arg2 }
notes-more = {" "}· … +{ $arg1 } till
notes-hits-hit =
    { $arg1 ->
        [s] { $hits } träffar
        *[other] { $hits } träff
    }
notes-header = anteckningar ({ $n })
notes-listing-hint = ta bort en med :notes rm <id>
client-the-open-terminal-sidecar = Open Terminal sidecar
client-the-open-terminal-sidecar-2 = Open Terminal sidecar
client-open-terminal-returned-status = Open Terminal returnerade { $status }: { $arg1 }
client-open-terminal-returned-invalid-json-err = Open Terminal returnerade ogiltig JSON: { $err }
client-could-not-reach-what-timed-out = kunde inte nå { $what } (tidsgränsen nåddes)
client-could-not-reach-what-is-the-sidecar = kunde inte nå { $what } (körs sidecar-processen?)
client-request-to-what-failed-err = begäran till { $what } misslyckades: { $err }
gpu-name-no-usable-gpu-backend-using-the = { $name } — ingen användbar GPU-backend, använder CPU-versionen
gpu-no-gpu-found-using-the-cpu-build = ingen GPU hittades — använder CPU-versionen
llamacpp-could-not-delete-err = kunde inte radera { $arg1 }: { $err }
llamacpp-no-home-directory-the-model-cache-cannot = ingen hemkatalog: modellcachen kan inte hanteras
llamacpp-reusing-the-local-model-on-port = återanvänder den lokala modellen på port { $arg1 }
llamacpp-starting-the-local-model = startar den lokala modellen…
llamacpp-failed-to-start-see-err = start av { $arg1 } misslyckades (se { $arg2 }): { $err }
llamacpp-the-local-model-exited-during-startup-see = den lokala modellen avslutades under uppstart (se { $arg1 })
llamacpp-the-local-model-did-not-become-healthy = den lokala modellen blev inte redo inom { $arg1 }s (se { $arg2 })
llamacpp-the-device-fitted-the-context-to-effective = enheten anpassade kontexten till { $effective } tokens
llamacpp-local-model-ready-on-port-port = lokal modell redo på port { $port }
llamacpp-label-is-already-installed = { $label } är redan installerad
llamacpp-label-is-ready = { $label } är redo
llamacpp-could-not-create-the-download-client-err = kunde inte skapa nedladdningsklienten: { $err }
llamacpp-could-not-reach-url-err = kunde inte nå { $url }: { $err }
llamacpp-the-server-rejected-the-resume-range-for = servern avvisade återupptagningsintervallet för { $label }; radera { $arg1 } och försök igen
llamacpp-the-download-of-label-failed-with-http = nedladdningen av { $label } misslyckades med HTTP { $status } ({ $url })
llamacpp-downloading-label = laddar ner { $label }…
llamacpp-downloading-label-2 = laddar ner { $label }…
llamacpp-label-downloaded-received-bytes-expected-bytes-the = { $label } laddade ner { $received } bytes, förväntade { $bytes }; den partiella filen togs bort
llamacpp-label-is-ready-2 = { $label } är redo
llamacpp-failed-to-serialize-llama-state-err = misslyckades med att serialisera llama-tillståndet: { $err }
mod-running-on-port = ✓ körs på port { $arg1 }
mod-installing-uv = installerar uv…
mod-starting-open-terminal-first-run-downloads-it = startar Open Terminal (första körningen laddar ner den)…
mod-failed-to-spawn-open-terminal-via-uvx = misslyckades med att starta Open Terminal via uvx: { $err }
mod-open-terminal-exited-during-startup-see = Open Terminal avslutades under uppstart (se { $arg1 })
mod-running-on-port-port = ✓ körs på port { $port }
mod-it-took-longer-than-s-and-was = det tog längre tid än { $arg1 } s och avslutades
mod-no-system-entropy-source-err = ingen systementropikälla: { $err }
mod-failed-to-send-sigterm-to-pid-pid = misslyckades med att skicka SIGTERM till pid { $pid }: { $err }
mod-could-not-open-pid-pid-to-terminate = kunde inte öppna pid { $pid } för att avsluta den (åtkomst nekad)
mod-could-not-terminate-pid-pid-access-denied = kunde inte avsluta pid { $pid } (åtkomst nekad)
mod-failed-to-send-sigterm-to-the-process = misslyckades med att skicka SIGTERM till processgruppen { $pid }: { $err }
disk-not-enough-space-for-label-needed-free-deficit = inte tillräckligt med diskutrymme för { $label }: { $needed } behövs, { $free } ledigt — frigör minst { $deficit } och försök igen
policy-no-model-is-available-to-run-locally = ingen modell finns tillgänglig att köra lokalt
policy-gb-of-gpu-memory-fits-at-128k = { $arg1 } GB GPU-minne — { $arg2 } får plats vid 128k
policy-no-gpu-the-cpu-build-runs = ingen GPU — CPU-versionen kör { $arg1 }
release-the-llama-cpp-build = det { $arg1 } llama.cpp-bygget ({ $arg2 })
release-the-label-is-already-installed = { $label } är redan installerat
release-downloading-label = laddar ner { $label }…
release-cancelled-label = avbruten: { $label }
release-unpacking-label = packar upp { $label }…
release-label-did-not-contain-a-usable = { $label } innehöll inget användbart { $arg1 }
release-could-not-move-the-unpacked-runtime-into = kunde inte flytta den uppackade runtime-miljön till { $arg1 }: { $err }
release-label-is-installed = { $label } är installerat
release-could-not-open-the-downloaded-archive-err = kunde inte öppna det nedladdade arkivet { $arg1 }: { $err }
release-the-downloaded-archive-is-invalid-err = det nedladdade arkivet är ogiltigt: { $err }
release-the-downloaded-archive-is-invalid-err-2 = det nedladdade arkivet är ogiltigt: { $err }
release-the-archive-has-an-unreadable-path-err = arkivet har en oläslig sökväg: { $err }
release-the-archive-contains-an-unsafe-path-refusing = arkivet innehåller en osäker sökväg ({ $arg1 }); vägrar packa upp det
release-could-not-unpack-the-archive-into-err = kunde inte packa upp arkivet i { $arg1 }: { $err }
release-could-not-open-the-downloaded-archive-err-2 = kunde inte öppna det nedladdade arkivet { $arg1 }: { $err }
release-the-downloaded-archive-is-invalid-err-3 = det nedladdade arkivet är ogiltigt: { $err }
release-the-downloaded-archive-is-invalid-err-4 = det nedladdade arkivet är ogiltigt: { $err }
release-the-archive-has-an-unreadable-path-err-2 = arkivet har en oläslig sökväg: { $err }
release-the-archive-contains-an-unsafe-path-refusing-2 = arkivet innehåller en osäker sökväg ({ $arg1 }); vägrar packa upp det
release-could-not-read-err = kunde inte läsa { $arg1 }: { $err }
searxng-could-not-open-the-downloaded-archive-err = kunde inte öppna det nedladdade arkivet { $arg1 }: { $err }
searxng-could-not-create-err = kunde inte skapa { $arg1 }: { $err }
searxng-the-downloaded-archive-is-invalid-err = det nedladdade arkivet är ogiltigt: { $err }
searxng-the-downloaded-archive-is-invalid-err-2 = det nedladdade arkivet är ogiltigt: { $err }
searxng-could-not-unpack-the-archive-into-err = kunde inte packa upp arkivet i { $arg1 }: { $err }
searxng-the-downloaded-archive-did-not-contain-the = det nedladdade arkivet innehöll inte det fastlåsta källträdet (förväntat { $arg1 })
searxng-could-not-move-the-source-tree-into = kunde inte flytta källträdet till { $arg1 }: { $err }
searxng-could-not-write-err = kunde inte skriva { $arg1 }: { $err }
searxng-could-not-write-err-2 = kunde inte skriva { $arg1 }: { $err }
searxng-could-not-write-err-3 = kunde inte skriva { $arg1 }: { $err }
searxng-could-not-run-err = kunde inte köra `{ $arg1 }`: { $err }
searxng-exited-with = { $arg1 } `{ $arg2 }` avslutades med { $arg3 }{ $arg4 }
searxng-failed-to-serialize-the-searxng-state-err = misslyckades med att serialisera SearXNG-tillståndet: { $err }
uv-the-uv-installer-install-ps1-run-with = uv-installatören (install.ps1, kör med PowerShell)
uv-the-uv-install-script-install-sh = uv-installationsskriptet (install.sh)
uv-uv-install-finished-but-is-missing = uv-installationen avslutades men { $arg1 } saknas
uv-failed-to-run-curl-to-download-the = misslyckades med att köra curl för att ladda ner uv-installatören (är curl installerat?): { $err }
uv-failed-to-download-the-uv-installer-from = misslyckades med att ladda ner uv-installatören från { $INSTALLER_URL } (curl avslutades med { $arg1 }){ $arg2 }
uv-failed-to-run-err = misslyckades med att köra { $arg1 }: { $err }
uv-failed-exited-with = { $arg1 } misslyckades (avslutades med { $arg2 }){ $arg3 }
skills-invalid-toml-err = ogiltig TOML: { $err }
skills-missing-required-field-name = saknar obligatoriskt fält 'name'
skills-missing-required-field-description = saknar obligatoriskt fält 'description'
skills-missing-required-field-prompt = saknar obligatoriskt fält 'prompt'
skills-unreadable-err = oläslig: { $err }
skills-header = skills ({ $n })
skills-skill-file-file-name-err = skill-fil { $file_name }: { $err }
tools-starting = startar…
compaction-context-compacted-tokens = ┆ kontext komprimerad { $arg1 }→{ $arg2 } tokens — "{ $arg3 }"
app-auto-the-assistant-runs-its-commands-with = AUTO: assistenten kör sina kommandon utan prompt tills denna session avslutas \n     (skrivskydd och listan över hårda nekanden blockerar fortfarande) — y, eller :go again, för att bekräfta [y/N]
app-the-local-model-failed-to-start-err = lokal modell kunde inte startas: { $err } — försök igen, välj en annan modell, \n                                 eller byt till en endpoint i :settings
app-explicit-trust-text-is-allowed-for-this = explicit förtroende: '{ $text }' är tillåten endast för denna session \n                                 (ersätter fara-regeln)
app-dangerous-commands-can-t-be-trusted-with = farliga kommandon kan inte ges förtroende med `a` — tryck `A` för att tillåta just detta kommando, eller `:go` för att låta sessionen köra på egen hand
app-auto-on-the-assistant-runs-its-commands = AUTO på: assistenten kör sina kommandon utan att fråga — `:go off` stoppar det, \n             Esc stoppar fortfarande en turn
intent-that-reads-like-a-sentence-run-in = det låter som en mening: kör \`{ $arg1 }\` i shell, eller skicka det till assistenten? \n [y = assistent · ⏎/n = shell]
intent-that-could-be-a-sentence-for-the = det skulle kunna vara en mening till assistenten snarare än ett \`{ $arg1 }\` kommando: skicka det till assistenten, eller kör det i shell? [y = assistent · ⏎/n = shell]
intent-the-line-could-not-be-read-back = raden kunde inte läsas tillbaka från terminalen — den kan vara ofullständig: { $line } — skicka den till assistenten, eller kör den i shell? [y = assistent · ⏎/n = shell]
notes-notes-empty-the-ai-saves-durable-facts = anteckningar: tomma — AI:n sparar bestående fakta med sitt verktyg för att minnas; lägg till en med :note <text>
llamacpp-the-local-model-is-not-installed-expected = den lokala modellen "{ $arg1 }" är inte installerad (förväntade { $arg2 } på { $arg3 })
llamacpp-label-has-an-unexpected-size-expected-expected = { $label } har en oväntad storlek (förväntade { $expected } bytes, servern skickade { $remaining }); radera { $arg1 } och försök igen
llamacpp-the-llama-cpp-runtime-is-not-installed = { $arg1 } llama.cpp-runtime är inte installerad ({ $arg2 } MB, llm.cpp { $arg3 }) — öppna :settings (eller kör guiden) för att ladda ner den
mod-open-terminal-did-not-become-healthy-within = Open Terminal blev inte redo inom { $arg1 }s (första starten kan ladda ner paketet; se { $arg2 })
policy-gb-of-gpu-memory-is-below-what = { $arg1 } GB GPU-minne är mindre än vad { $arg2 } kräver (~{ $arg3 } GB); llama.cpp kommer att \n anpassa kontexten till din enhet
release-label-did-not-match-its-pinned-sha256 = { $label } matchade inte dess fastlåsta sha256 (förväntat { $arg1 }, fick { $digest }); nedladdningen togs bort
skills-no-skills-installed-skill-recipes-live-in = inga skills installerade — skill-recept finns i basher skills/ \n konfigurationsmappen som .toml-filer; lägg till en med en textredigerare eller be \n assistenten att skriva den
app-truncated = … (avkortad)
app-auto-approved = {" "}⚙ auto-godkänd
app-auto = {" "}⚙ auto:
app-allow-y-n-d-a = tillåt? [y/N/d/a]{" "}
app-approval-waits-for-the-program-to-exit = ⏸ godkännande väntar på att programmet avslutas ·{" "}
app-ai-active = (AI aktiv){" "}
strip-afk-read-only-auto-run-writes-need = ⚠ AFK: automatisk körning i skrivskydd, skrivningar kräver y
strip-auto-runs-without-asking-go-off = ⚠ AUTO: körs utan att fråga — :go off
strip-app-owns-the-screen-no-scrollback = appen äger skärmen · ingen scrollback
strip-shift-wheel-to-scroll = Shift+hjul för att scrolla
strip-approval-waits-for-the-program-to-exit = godkännande väntar på att programmet avslutas
strip-approval-waiting-y-n = väntar på godkännande — y/n
export-more-more-lines = … { $more } fler rader
export-model = - **Modell**: `{ $arg1 }`
export-started = - **Startad**: { $arg1 }
export-mode-read-only = - **Läge**: skrivskydd
export-time-ask = ## { $time } fråga: "{ $arg1 }"
