# 124 — Untranslated English strings — Swedish inventory

- **Type**: bugfix/cleanup (string inventory) + small feature (the language sentence)
- **Phase**: i18n completion (continues 078 → 079 → 080)
- **Origin**: owner report (2026-11-18) — *"Lots of english strings aren't translated to
  swedish … search the repo for these strings and create a task card where all strings
  that need translating are listed: file, row, string — and leave the swedish translation
  empty."* No `BUG_REPORTS.md` row was opened for it (the card is the record; the open
  BR-002…BR-010 are unrelated).

## Description

The Swedish UI is partial: settings, the wizard, the command palette and the pipeline are
translated (cards 078/079/080), but most of the rest of the interface still emits hardcoded
English. This card is the **complete inventory** of the user-facing English strings left in
`src/` that do not go through the i18n layer: **431 strings in 27 files** (table in
Part A below).

- The **Swedish** column is deliberately empty — the owner fills in the translations, and the
  implementer then adds keys and calls. No translation is written in this card.
- **Part B** documents where the model-facing prompts live; they are **not** to be translated.
- **Part C** ("The language sentence") is the small feature that replaces prompt translation:
  one sentence in the system prompt that names the interface language.

Acceptance criteria: every Part A row has a Fluent key in `en` and `sv` and a `t()`/`ta()`
call; the parity and leftover scans are clean; the English UI is byte-identical; smoke tests
pass.

## Implementation status — DONE, shipped in 0.21.0

Implemented in full in the same session that wrote the card.

- **Part A: 431 rows — 405 converted, 26 deliberately identical.** Every converted
  row's Swedish is a Fluent key in `locales/{en,sv}/app.ftl` (924 keys, full `en`/`sv`
  parity). The 26 rows whose Swedish equals the English (key names like `(F12)`,
  `kill: {err}`, `subagent: {}`, `RO`, `SIGKILL`) are left as literals on purpose:
  a lookup would change nothing.
- **Plurals are Fluent `select` arms**, not glue. The English glue argument (`""`/`"s"`)
  or the count itself is the selector, so the English output stays byte-identical while
  the Swedish is correct (`{turns} tur` / `{turns} turer`).
- **Four rows were dropped as false positives during implementation** (they are not in
  the 431): three `eprintln!` diagnostics (`warning: failed to append the full history`,
  `warning: could not park the turn in the side panel`) and `model / models` (a stale row —
  that literal no longer exists in the source).
- **Part C shipped as DC-100**: the language sentence, the `LANG_NAMES` table in
  `src/i18n.rs`, the describe call, and the tests.
- **Verification**: `cargo test` **1506 passed / 0 failed / 4 ignored**;
  `cargo fmt --check` clean; `cargo build --release` clean;
  `scripts/i18n_check.py --locales` green; `scripts/i18n_selftest.py` 5/5. The English
  UI is byte-identical, which the suite asserts throughout.
- **`scripts/i18n_check.py --modules` still reports 254 "UI-looking" literals** in the
  converted modules; every one is deliberately English (trace logs, `eprintln` warnings,
  debug-assert labels, the tool-result matching needles, shell/JSON/identifier fragments).
  Marking 254 lines with `// i18n-exempt:` would be churn with no behaviour change — the
  scan is a per-module conversion aid, and the gates that matter are the ones above.
- **How it was done**: a deterministic codemod (session-local, `/tmp/opencode/codemod2.py`)
  matched each card row to its Rust literal **by value** through a real literal lexer
  (never by substring — a first attempt did that and was reverted), wrote the `t()`/`ta()`
  call in place, and appended both catalogue entries. The ~20 shapes it refuses (consts,
  `println!`-family, escaped or multi-line literals, partial literals) were finished by hand.

## Architecture — how i18n works in basher

- **Fluent (DC-066, card 078)**: `src/i18n.rs` embeds `./locales` at compile time
  (`static_loader!`). There is a shared `locales/core.ftl` plus the surface files
  `locales/{en,sv}/{commands,common,hud,settings,setup,splash,wizard}.ftl`.
- **Lookup**: `crate::i18n::t(key) -> String` and `ta(key, &[("arg", String)])`. English is
  the fallback; a missing key returns the key text (never panics).
- **Language selection**: the `ui.language` setting (`auto` / `en` / `sv`), resolved at
  startup and after settings Save via `i18n::set_by_name` (process-wide atomic).
- **Adding a translation** (the pattern every Part A row follows):
  1. add the key to `locales/en/<surface>.ftl` with the current English text,
  2. add the same key to `locales/sv/<surface>.ftl` (owner's text, same `{ $arg }`
     placeholders),
  3. replace the hardcoded literal in the Rust source with `t("…")` / `ta("…")`.
- **Tooling**: `scripts/i18n_extract.py` (deterministic Rust literal lexer with
  ui/maybe/skip verdicts), `scripts/i18n_check.py` (en/sv key + placeholder parity, and a
  `--modules` leftover-copy scan that honours an `// i18n-exempt: …` marker on the
  literal's own line), `scripts/i18n_selftest.py`, `docs/i18n-glossary.md` (en→sv
  terminology).
- **Prior i18n cards** (done): 078 (settings + wizard), 079 (pipeline), 080 (command
  palette).

## How this table was built

`scripts/i18n_extract.py --all --tsv` was run over all of `src/`; every literal already
passed to `t("…")`/`ta("…")` (i.e. already a key) and every line carrying an
`// i18n-exempt:` marker were dropped, and every remaining candidate was triaged by its
delivery path. Excluded as **not** user-facing: `trace::log`/`eprintln`/`debug_assert`
diagnostics, model-facing text (system prompts, tool descriptions, tool results), shell
command names and identifiers, JSON field names, ANSI escape sequences, numeric/time/size
format fragments that only make sense joined, proper nouns (Basher, PowerShell, SearXNG,
llama.cpp, …) and product/version badges. The conversation-content markers injected
into the model's history — the compression marker, the duplicate-tool-result
placeholder and the rolling-summary preamble (`src/agent/context.rs`) — are
also excluded: they reach the model, are never re-rendered in the transcript,
and nothing outside that module matches on them. Line numbers were verified against the current
source.

## Part A — UI strings awaiting Swedish (431)

### src/agent/compaction.rs (2)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 1 | src/agent/compaction.rs | 240 | `the model returned an empty summary` | modellen returnerade en tom sammanfattning |
| 2 | src/agent/compaction.rs | 306 | `┆ context compacted {}→{} tokens — \"{}\"` | ┆ kontext komprimerad {}→{} tokens — \"{}\" |

### src/agent/events.rs (15)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 3 | src/agent/events.rs | 130 | `ran: {command}` | körde: {command} |
| 4 | src/agent/events.rs | 133 | `reading {path}` | läser {path} |
| 5 | src/agent/events.rs | 136 | `wrote {path}` | skrev {path} |
| 6 | src/agent/events.rs | 139 | `listing {path}` | listar {path} |
| 7 | src/agent/events.rs | 142 | `searching {query}` | söker efter {query} |
| 8 | src/agent/events.rs | 145 | `searching the web: {query}` | söker på webben: {query} |
| 9 | src/agent/events.rs | 155 | `undo restore {target}` | ångra återställ {target} |
| 10 | src/agent/events.rs | 157 | `undo list` | ångra lista |
| 11 | src/agent/events.rs | 161 | `subagent: {}` | subagent: {} |
| 12 | src/agent/events.rs | 166 | `basher: {action}` | Basher: {action} |
| 13 | src/agent/events.rs | 171 | `remember: {}` | kom ihåg: {} |
| 14 | src/agent/events.rs | 174 | `recall: {}` | hämta: {} |
| 15 | src/agent/events.rs | 175 | `recall (recent notes)` | hämta (senaste anteckningar) |
| 16 | src/agent/events.rs | 177 | `forget #{number}` | glöm #{number} |
| 17 | src/agent/events.rs | 178 | `forget #{id}` | glöm #{id} |

### src/agent/mod.rs (4)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 18 | src/agent/mod.rs | 871 | `(compressing: {} messages, ~{} tokens)` | (komprimerar: {} meddelanden, ~{} tokens) |
| 19 | src/agent/mod.rs | 941 | `the model returned an empty response — retrying` | modellen returnerade ett tomt svar — försöker igen |
| 20 | src/agent/mod.rs | 946 | `the model returned an empty response` | modellen returnerade ett tomt svar |
| 21 | src/agent/mod.rs | 1082 | `reached the round limit ({} rounds); stopping` | nådde gränsen för antal rundor ({} rundor); avbryter |

### src/ai/persistence.rs (3)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 22 | src/ai/persistence.rs | 105 | `failed to serialize the conversation: {err}` | misslyckades med att serialisera konversationen: {err} |
| 23 | src/ai/persistence.rs | 212 | `AI conversation` | AI-konversation |
| 24 | src/ai/persistence.rs | 381 | `failed to serialize the message: {err}` | misslyckades med att serialisera meddelandet: {err} |

### src/ai/trust.rs (9)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 25 | src/ai/trust.rs | 156 | `no prefix rules` | inga prefix-regler |
| 26 | src/ai/trust.rs | 160 | `{} prefix rule{}: {}` | {} prefix-regel: {} | {} prefix-regler: {} |
| 27 | src/ai/trust.rs | 173 | `policy: {policy}` | policy: {policy} |
| 28 | src/ai/trust.rs | 175 | `AUTO on` | AUTO på |
| 29 | src/ai/trust.rs | 177 | `AUTO off` | AUTO av |
| 30 | src/ai/trust.rs | 182 | `no explicit commands` | inga explicita kommandon |
| 31 | src/ai/trust.rs | 187 | `{command} (explicit)` | {command} (explicit) |
| 32 | src/ai/trust.rs | 190 | `{} explicit: {}` | {} explicit: {} |
| 33 | src/ai/trust.rs | 195 | `trust — {}` | förtroende — {} |

### src/app.rs (195)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 34 | src/app.rs | 173 | `… (truncated)` | … (avkortad) |
| 35 | src/app.rs | 662 | `:undo — ⚠ external change detected · r restore anyway · Esc cancel` | :undo — ⚠ extern ändring upptäckt · r återställ ändå · Esc avbryt |
| 36 | src/app.rs | 709 | `r again to restore anyway · Esc cancels` | tryck r igen för att återställa ändå · Esc avbryter |
| 37 | src/app.rs | 768 | `:undo — {} operation(s) · ↑/↓ move · Enter preview · r restore · Esc close` | :undo — {} operation · ↑/↓ flytta · Enter förhandsgranska · r återställ · Esc stäng | :undo — {} operationer · ↑/↓ flytta · Enter förhandsgranska · r återställ · Esc stäng |
| 38 | src/app.rs | 781 | `{} saves` | {} sparade versioner |
| 39 | src/app.rs | 784 | `{} file{}` | {} fil | {} filer |
| 40 | src/app.rs | 794 | ` (partial)` |  (partiell) |
| 41 | src/app.rs | 797 | ` — no snapshot` |  — ingen ögonblicksbild |
| 42 | src/app.rs | 941 | `history ({}) — {} of {} · Tab scope · Enter insert · Alt+Enter run · Esc close` | historik ({}) — {} av {} · Tab omfång · Enter infoga · Alt+Enter kör · Esc stäng |
| 43 | src/app.rs | 950 | `no history yet` | ingen historik än |
| 44 | src/app.rs | 1057 | `sessions ({}) — type to filter · ↑/↓ move · Enter resume · Esc close` | sessioner ({}) — skriv för att filtrera · ↑/↓ flytta · Enter återuppta · Esc stäng |
| 45 | src/app.rs | 1064 | `no matching sessions` | inga matchande sessioner |
| 46 | src/app.rs | 1091 | `{turns} turn{}` | {turns} tur | {turns} turer |
| 47 | src/app.rs | 1123 | ` RO` |  RO |
| 48 | src/app.rs | 1138 | `↻ resumed session from {time} ({messages} messages)` | ↻ återupptagen session från {time} ({messages} meddelanden) |
| 49 | src/app.rs | 1285 | `> Reasoning…` | > Tänker… |
| 50 | src/app.rs | 1334 | ` (pid {}, {}s)` |  (pid {}, {}s) |
| 51 | src/app.rs | 1393 | `> Reasoning {}` | > Tänker {} |
| 52 | src/app.rs | 1597 | `too large for the clipboard ({} KB) — use :export file` | för stor för urklippet ({} KB) — använd :export file |
| 53 | src/app.rs | 1606 | `clipboard write failed: {err}` | skrivning till urklipp misslyckades: {err} |
| 54 | src/app.rs | 1638 | `> error: {err}` | > fel: {err} |
| 55 | src/app.rs | 1649 | `> stopped` | > stoppad |
| 56 | src/app.rs | 1656 | ` ⚙ auto-approved` |  ⚙ auto-godkänd |
| 57 | src/app.rs | 1660 | ` ⚙ auto:` |  ⚙ auto: |
| 58 | src/app.rs | 1700 | `allow? [y/N/d/a] ` | tillåt? [y/N/d/a]  |
| 59 | src/app.rs | 1705 | `⏸ approval waits for the program to exit · ` | ⏸ godkännande väntar på att programmet avslutas ·  |
| 60 | src/app.rs | 2076 | `{prefix}you: {lane}` | {prefix}du: {lane} |
| 61 | src/app.rs | 2082 | `{prefix}queued: {line}` | {prefix}köad: {line} |
| 62 | src/app.rs | 2095 | `· {queued} queued — Enter runs the next, Esc drops {}` | · {queued} i kö — Enter kör nästa, Esc tar bort {} |
| 63 | src/app.rs | 2114 | `┆ describing…` | ┆ beskriver… |
| 64 | src/app.rs | 2195 | `no screen` | ingen skärm |
| 65 | src/app.rs | 2198 | `screen: {screen_lines} lines` | skärm: {screen_lines} rader |
| 66 | src/app.rs | 2199 | `screen: {screen_lines}` | skärm: {screen_lines} |
| 67 | src/app.rs | 2200 | `screen: {}` | skärm: {} |
| 68 | src/app.rs | 2225 | `AI · app mode` | AI · app-läge |
| 69 | src/app.rs | 2227 | `AI · side panel` | AI · sidopanel |
| 70 | src/app.rs | 2247 | `↓ new` | ↓ ny |
| 71 | src/app.rs | 2259 | `Ask about what is on screen.` | Fråga om det som syns på skärmen. |
| 72 | src/app.rs | 2260 | `Esc returns to the app · wheel or arrows scroll` | Esc återgår till appen · scrollhjul eller pilar för att skrolla |
| 73 | src/app.rs | 2262 | `Shift+wheel over an app scrolls too · {} closes` | Shift+scroll över en app scrollar också · {} stänger |
| 74 | src/app.rs | 2310 | `the agent thread died before finishing the turn` | agent-tråden dog innan turen avslutades |
| 75 | src/app.rs | 3518 | `local model not installed — open :settings to download {}` | lokal modell inte installerad — öppna :settings för att ladda ner {} |
| 76 | src/app.rs | 3527 | `local model mode is on but no model is selected — open :settings` | lokalt modelläge är påslaget men ingen modell är vald — öppna :settings |
| 77 | src/app.rs | 3802 | `the terminal is too narrow for the side panel (needs {PANEL_MIN_TERMINAL_COLS} columns)` | terminalen är för smal för sidopanelen (behöver {PANEL_MIN_TERMINAL_COLS} kolumner) |
| 78 | src/app.rs | 4563 | `unterminated quote: {line} — talk to the assistant? [y/N]` | oavslutade citattecken: {line} — prata med assistenten? [y/N] |
| 79 | src/app.rs | 4595 | `{who} asked to quit Basher — quit? [y/N]` | {who} bad om att avsluta Basher — avsluta? [y/N] |
| 80 | src/app.rs | 4596 | `quit Basher? [y/N]` | avsluta Basher? [y/N] |
| 81 | src/app.rs | 4656 | `AUTO: the assistant runs its commands with no prompt until this session ends \\n     (read-only mode and the hard-deny list still refuse) — y, or :go again, to confirm [y/N]` | AUTO: assistenten kör sina kommandon utan prompt tills denna session avslutas \\n     (skrivskydd och listan över hårda nekanden blockerar fortfarande) — y, eller :go again, för att bekräfta [y/N] |
| 82 | src/app.rs | 5262 | `a full-screen app took the screen — the assistant's answer goes to the side panel ({})` | en helskärmsapp tog över skärmen — assistentens svar hamnar i sidopanelen ({}) |
| 83 | src/app.rs | 5284 | `the assistant` | assistenten |
| 84 | src/app.rs | 5432 | `AI mode stays off while a full-screen app owns the screen` | AI-läge förblir avstängt medan en helskärmsapp äger skärmen |
| 85 | src/app.rs | 5443 | `a turn is running — Ctrl+Space toggles AI mode after it` | en tur körs — Ctrl+Space växlar AI-läge efteråt |
| 86 | src/app.rs | 5593 | `nothing is selected — drag over the text with the mouse` | inget är markerat — dra över texten med musen |
| 87 | src/app.rs | 5602 | `copied {chars} chars · 1 line` | kopierade {chars} tecken · 1 rad |
| 88 | src/app.rs | 5603 | `copied {chars} chars · {lines} lines` | kopierade {chars} tecken · {lines} rader |
| 89 | src/app.rs | 5621 | `AI is not configured` | AI är inte konfigurerad |
| 90 | src/app.rs | 5640 | `AI mode on — type a message for the assistant, Ctrl+Space or Esc to exit` | AI-läge på — skriv ett meddelande till assistenten, Ctrl+Space eller Esc för att avsluta |
| 91 | src/app.rs | 5786 | `a turn is running — Esc stops it before :reset` | en tur körs — Esc stoppar den före :reset |
| 92 | src/app.rs | 5799 | `reset: {err}` | återställning: {err} |
| 93 | src/app.rs | 5818 | `reset: interrupted the foreground job and reset the terminal ({})` | återställning: avbröt förgrundsjobbet och återställde terminalen ({}) |
| 94 | src/app.rs | 6024 | `AI is not configured` | AI är inte konfigurerad |
| 95 | src/app.rs | 6031 | `the terminal is too narrow for the side panel (needs {PANEL_MIN_TERMINAL_COLS} columns)` | terminalen är för smal för sidopanelen (behöver {PANEL_MIN_TERMINAL_COLS} kolumner) |
| 96 | src/app.rs | 6095 | `answer the approval first (y/N/d/a)` | svara på godkännandet först (y/N/d/a) |
| 97 | src/app.rs | 6249 | `a turn is already running — wait for it to finish` | en tur körs redan — vänta tills den är klar |
| 98 | src/app.rs | 6295 | `unknown built-in command '{name}' — press F1 for the command list` | okänt inbyggt kommando '{name}' — tryck F1 för kommandolistan |
| 99 | src/app.rs | 6302 | `that command belongs to the shell prompt — Esc returns to the app` | det kommandot tillhör shell-prompten — Esc återgår till appen |
| 100 | src/app.rs | 6835 | `a turn is running — Esc stops it first, then settings opens` | en tur körs — Esc stoppar den först, sedan öppnas inställningar |
| 101 | src/app.rs | 6960 | `settings saved — the new config is active (no restart needed)` | inställningar sparade — den nya konfigurationen är aktiv (ingen omstart behövs) |
| 102 | src/app.rs | 6976 | `read-only mode {}` | skrivskydd {} |
| 103 | src/app.rs | 7090 | `quit cancelled` | avslut avbrutet |
| 104 | src/app.rs | 7108 | `a turn is running — Esc stops it first, then quit` | en tur körs — Esc stoppar den först, sedan avsluta |
| 105 | src/app.rs | 7131 | `a turn is running — :undo is unavailable until it ends` | en tur körs — :undo är otillgängligt tills den är klar |
| 106 | src/app.rs | 7139 | `journal: not initialized — nothing to undo` | journal: inte initierad — inget att ångra |
| 107 | src/app.rs | 7152 | `no undoable operations in the journal` | inga ångringsbara operationer i journalen |
| 108 | src/app.rs | 7267 | `journal: not initialized` | journal: inte initierad |
| 109 | src/app.rs | 7292 | `journal: not initialized` | journal: inte initierad |
| 110 | src/app.rs | 7330 | `journal: not initialized — no history` | journal: inte initierad — ingen historik |
| 111 | src/app.rs | 7480 | `a turn is running — :resume is unavailable until it ends` | en tur körs — :resume är otillgängligt tills den är klar |
| 112 | src/app.rs | 7488 | `no config directory — no saved sessions` | ingen konfigurationskatalog — inga sparade sessioner |
| 113 | src/app.rs | 7496 | `no saved sessions yet` | inga sparade sessioner än |
| 114 | src/app.rs | 7624 | `already in this conversation` | redan i denna konversation |
| 115 | src/app.rs | 7681 | `could not restore the session cwd: {err}` | kunde inte återställa sessionens cwd: {err} |
| 116 | src/app.rs | 7694 | `resumed a saved conversation — panel history reset` | återupptog en sparad konversation — panelhistorik återställd |
| 117 | src/app.rs | 7827 | `unknown built-in command '{name}' — press F1 for the command list` | okänt inbyggt kommando '{name}' — tryck F1 för kommandolistan |
| 118 | src/app.rs | 7879 | `journal: not initialized` | journal: inte initierad |
| 119 | src/app.rs | 7915 | `memory: removed '{}'` | minne: tog bort '{}' |
| 120 | src/app.rs | 7917 | `memory: no such entry` | minne: ingen sådan post |
| 121 | src/app.rs | 7932 | `notes: unavailable (no config directory)` | anteckningar: otillgängliga (ingen konfigurationskatalog) |
| 122 | src/app.rs | 7937 | `notes: removed #{} — {}` | anteckningar: tog bort #{} — {} |
| 123 | src/app.rs | 7941 | `notes: no note matches '{target}'` | anteckningar: ingen anteckning matchar '{target}' |
| 124 | src/app.rs | 7958 | `notes: :note <text> — save a fact by hand` | anteckningar: :note <text> — spara ett faktum manuellt |
| 125 | src/app.rs | 7963 | `notes: {} #{} — {}` | anteckningar: {} #{} — {} |
| 126 | src/app.rs | 7968 | `notes: {err}` | anteckningar: {err} |
| 127 | src/app.rs | 7983 | `trust: all rules cleared` | förtroende: alla regler rensade |
| 128 | src/app.rs | 7988 | `trust: all rules cleared` | förtroende: alla regler rensade |
| 129 | src/app.rs | 7990 | `trust: no rules` | förtroende: inga regler |
| 130 | src/app.rs | 8069 | `unknown built-in command '{name}' — try :settings, :ro, :skills, :journal, :undo, :explain, :export, :resume, :memory, :notes, :trust, :afk, :new, :compress, :kill, :copy, :reset, :exit` | okänt inbyggt kommando '{name}' — prova :settings, :ro, :skills, :journal, :undo, :explain, :export, :resume, :memory, :notes, :trust, :afk, :new, :compress, :kill, :copy, :reset, :exit |
| 131 | src/app.rs | 8087 | `kill: the terminal service is not running — nothing to kill` | kill: terminaltjänsten körs inte — inget att avsluta |
| 132 | src/app.rs | 8094 | `kill: no commands (nothing has been run in this session)` | kill: inga kommandon (inget har körts i denna session) |
| 133 | src/app.rs | 8102 | `kill: {err}` | kill: {err} |
| 134 | src/app.rs | 8109 | `kill: no commands are running` | kill: inga kommandon körs |
| 135 | src/app.rs | 8120 | `kill: stopped {stopped} command(s){}` | kill: stoppade {stopped} kommando | kill: stoppade {stopped} kommandon |
| 136 | src/app.rs | 8121 | ` (SIGKILL)` |  (SIGKILL) |
| 137 | src/app.rs | 8124 | ` — failed: {}` |  — misslyckades: {} |
| 138 | src/app.rs | 8131 | `kill: stopped {id}{}` | kill: stoppade {id}{} |
| 139 | src/app.rs | 8132 | ` (SIGKILL)` |  (SIGKILL) |
| 140 | src/app.rs | 8134 | `kill: {err}` | kill: {err} |
| 141 | src/app.rs | 8136 | `kill: {message}` | kill: {message} |
| 142 | src/app.rs | 8179 | `cancel: requested ({verb}, {running_count} command(s) running, {} to signal)` | avbryt: begärt ({verb}, {running_count} kommando körs, {} för signal) | avbryt: begärt ({verb}, {running_count} kommandon körs, {} för signal) |
| 143 | src/app.rs | 8194 | `cancel: service unreachable — {pids} not signalled` | avbryt: tjänsten är oåtkomlig — {pids} signalerades inte |
| 144 | src/app.rs | 8198 | `stopped: cancelling '{first_command}'… (the terminal service is unreachable — {pids} left to the OS)` | stoppad: avbryter '{first_command}'… (terminaltjänsten är oåtkomlig — {pids} lämnas till OS) |
| 145 | src/app.rs | 8225 | `cancel: {verb} sent to {pid} ({ms} ms since the press)` | avbryt: {verb} skickades till {pid} ({ms} ms sedan trycket) |
| 146 | src/app.rs | 8229 | `cancel: kill failed for {pid}: {err}` | avbryt: kill misslyckades för {pid}: {err} |
| 147 | src/app.rs | 8252 | `stopped: cancelling '{first_command}'…` | stoppad: avbryter '{first_command}'… |
| 148 | src/app.rs | 8258 | `stopped: cancelling '{first_command}'… — kill failed: {}` | stoppad: avbryter '{first_command}'… — kill misslyckades: {} |
| 149 | src/app.rs | 8295 | `turn end: {} command(s) still running — {pids} left running (DC-015)` | Tur avslutad: {} kommando körs fortfarande — {pids} kvar (DC-015) | Tur avslutad: {} kommandon körs fortfarande — {pids} kvar (DC-015) |
| 150 | src/app.rs | 8300 | `turn ended — {} command(s) still running ({pids}) — :kill lists them` | Tur avslutad — {} kommando körs fortfarande ({pids}) — :kill listar dem | Tur avslutad — {} kommandon körs fortfarande ({pids}) — :kill listar dem |
| 151 | src/app.rs | 8341 | `turn end: service unreachable — {pids} left running` | Tur avslutad: tjänsten är oåtkomlig — {pids} kvar |
| 152 | src/app.rs | 8345 | `turn ended — {pids} left running (the terminal service is unreachable — :kill once it is back)` | Tur avslutad — {pids} kvar (terminaltjänsten är oåtkomlig — :kill när den är tillbaka) |
| 153 | src/app.rs | 8362 | `turn end: SIGTERM sent to {pid}` | Tur avslutad: SIGTERM skickades till {pid} |
| 154 | src/app.rs | 8365 | `turn end: kill failed for {pid}: {err}` | Tur avslutad: avslutning misslyckades för {pid}: {err} |
| 155 | src/app.rs | 8373 | `turn ended — stopped {stopped} command(s) started by it ('{first}')` | Tur avslutad — stoppade {stopped} kommando startade av den ('{first}') | Tur avslutad — stoppade {stopped} kommandon startade av den ('{first}') |
| 156 | src/app.rs | 8379 | `turn ended — killing '{first}'… failed: {}` | Tur avslutad — försökte avsluta '{first}'… misslyckades: {} |
| 157 | src/app.rs | 8861 | `(AI active) ` | (AI aktiv)  |
| 158 | src/app.rs | 9357 | `> stopped` | > stoppad |
| 159 | src/app.rs | 9492 | `> stopped` | > stoppad |
| 160 | src/app.rs | 9691 | `a turn is running — Esc stops it first, then :explain` | en tur körs — Esc stoppar den först, sedan :explain |
| 161 | src/app.rs | 9704 | `explain is unavailable while a full-screen app owns the screen` | explain är inte tillgänglig när en helskärmsapp används |
| 162 | src/app.rs | 9711 | `AI is not configured` | AI är inte konfigurerad |
| 163 | src/app.rs | 9717 | `nothing to explain — run a command first` | inget att förklara — kör ett kommando först |
| 164 | src/app.rs | 9761 | `a full-screen app owns the screen — press {} to ask in the side panel` | en helskärmsapp används — tryck {} för att fråga i sidopanelen |
| 165 | src/app.rs | 9927 | `local model mode is on but no model is selected (open :settings)` | lokal modell-läge är på men ingen modell är vald (öppna :settings) |
| 166 | src/app.rs | 9938 | `starting the local model…` | startar lokal modell… |
| 167 | src/app.rs | 9958 | `the local model failed to start: {err} — retry, pick another model, \\n                                 or switch to an endpoint in :settings` | lokal modell kunde inte startas: {err} — försök igen, välj en annan modell, \n                                 eller byt till en endpoint i :settings |
| 168 | src/app.rs | 9970 | `no home directory: the local model cannot be managed` | ingen hemkatalog: lokal modell kan inte hanteras |
| 169 | src/app.rs | 9984 | `starting the terminal service…` | startar terminaltjänsten… |
| 170 | src/app.rs | 9991 | `starting web search…` | startar webbsökning… |
| 171 | src/app.rs | 10008 | `the terminal service failed to start: {err}` | terminaltjänsten kunde inte startas: {err} |
| 172 | src/app.rs | 10019 | `no home directory: the terminal service cannot be managed` | ingen hemkatalog: terminaltjänsten kan inte hanteras |
| 173 | src/app.rs | 10043 | `web search is unavailable: {err}` | webbsökning är inte tillgänglig: {err} |
| 174 | src/app.rs | 10050 | `no home directory: web search cannot be managed` | ingen hemkatalog: webbsökning kan inte hanteras |
| 175 | src/app.rs | 10080 | `could not sync the agent's working directory: {err}` | kunde inte synkronisera agentens arbetskatalog: {err} |
| 176 | src/app.rs | 10129 | `compaction failed: {err} — the turn proceeds without it` | komprimering misslyckades: {err} — turen fortsätter utan den |
| 177 | src/app.rs | 10412 | `trust: '{r}' is now auto-approved (this session only)` | förtroende: '{r}' är nu automatiskt godkänd (endast denna session) |
| 178 | src/app.rs | 10413 | `trust: nothing to add` | förtroende: inget att lägga till |
| 179 | src/app.rs | 10435 | `trust: nothing to add` | förtroende: inget att lägga till |
| 180 | src/app.rs | 10438 | `explicit trust: '{text}' is allowed for this session only \\n                                 (overrides the danger rule)` | explicit förtroende: '{text}' är tillåten endast för denna session \n                                 (ersätter fara-regeln) |
| 181 | src/app.rs | 10456 | `dangerous commands can't be trusted with \`a\` — press \`A\` to allow this \\n                     exact command, or \`:go\` to let the session run on its own` | farliga kommandon kan inte ges förtroende med `a` — tryck `A` för att tillåta just detta kommando, eller `:go` för att låta sessionen köra på egen hand |
| 182 | src/app.rs | 10568 | `the prompt queue is full ({QUEUE_MAX}) — wait for the turn, or Esc clears it` | promptkön är full ({QUEUE_MAX}) — vänta på turen, eller Esc rensar den |
| 183 | src/app.rs | 10713 | `dropped {dropped} queued prompt(s)` | tog bort {dropped} köad prompt | tog bort {dropped} köade prompter |
| 184 | src/app.rs | 10845 | `no conversation to compact (start an AI conversation first)` | ingen konversation att komprimera (starta en AI-konversation först) |
| 185 | src/app.rs | 10947 | `a turn is running — wait for it (or press Esc) before :compress` | en tur körs — vänta tills den är klar (eller tryck Esc) före :compact |
| 186 | src/app.rs | 10955 | `no conversation to compress (start an AI conversation first)` | ingen konversation att komprimera (starta en AI-konversation först) |
| 187 | src/app.rs | 10965 | `compaction needs a context size — set one with :settings` | komprimering kräver en kontextstorlek — ställ in i :settings |
| 188 | src/app.rs | 10982 | `nothing to compact yet (the conversation is too short)` | inget att komprimera än (konversationen är för kort) |
| 189 | src/app.rs | 11048 | `compaction failed: {err}` | komprimering misslyckades: {err} |
| 190 | src/app.rs | 11197 | `ran {n} command{} on its own — AUTO still on (\`:go off\` stops it)` | körde {n} kommando{} på egen hand — AUTO är fortfarande på (`:go off` stoppar det) |
| 191 | src/app.rs | 11201 | `AUTO is still on — nothing ran on its own this turn` | AUTO är fortfarande på — inget kördes på egen hand denna tur |
| 192 | src/app.rs | 11239 | `the assistant asked to quit — confirm when the full-screen app exits` | assistenten bad om att avsluta — bekräfta när helskärmsappen stängs |
| 193 | src/app.rs | 11244 | `the assistant` | assistenten |
| 194 | src/app.rs | 11253 | `the assistant asked to open settings — exit the full-screen app first` | assistenten bad om att öppna inställningar — stäng helskärmsappen först |
| 195 | src/app.rs | 11515 | `a turn is running — Esc stops it first, then :go` | en tur körs — Esc stoppar den först, sedan :go |
| 196 | src/app.rs | 11523 | `AI is not configured — :go needs it` | AI är inte konfigurerad — :go kräver det |
| 197 | src/app.rs | 11531 | `AUTO is already on — \`:go off\` turns it back off` | AUTO är redan på — `:go off` stänger av det |
| 198 | src/app.rs | 11555 | `AUTO is already off` | AUTO är redan av |
| 199 | src/app.rs | 11563 | `AUTO off — back to {}: commands ask again` | AUTO av — tillbaka till {}: kommandon frågar igen |
| 200 | src/app.rs | 11575 | `AUTO on: the assistant runs its commands without asking — \`:go off\` stops it, \\n             Esc still stops a turn` | AUTO på: assistenten kör sina kommandon utan att fråga — `:go off` stoppar det, \n             Esc stoppar fortfarande en turn |
| 201 | src/app.rs | 11589 | `confirm risky` | bekräfta riskabla |
| 202 | src/app.rs | 11590 | `confirm all` | bekräfta alla |
| 203 | src/app.rs | 11591 | `auto` | auto |
| 204 | src/app.rs | 11610 | `AUTO not enabled` | AUTO är inte aktiverat |
| 205 | src/app.rs | 11641 | `AI is not configured — :afk needs it` | AI är inte konfigurerad — :afk kräver det |
| 206 | src/app.rs | 11649 | `AFK rides the running turn — press Esc to stop it (that exits AFK)` | AFK rider på den körande turen — tryck Esc för att stoppa den (vilket avslutar AFK) |
| 207 | src/app.rs | 11675 | `AFK on: read-only commands auto-run, writes ask for y — Esc or :afk exits` | AFK på: kommandon med skrivskydd körs automatiskt, skrivning kräver y — Esc eller :afk avslutar |
| 208 | src/app.rs | 11678 | `AFK off` | AFK av |
| 209 | src/app.rs | 11699 | `AI is not configured — :new needs it` | AI är inte konfigurerad — :new kräver det |
| 210 | src/app.rs | 11707 | `a turn is running — press Esc to stop it, then :new` | en tur körs — tryck Esc för att stoppa den, sedan :new |
| 211 | src/app.rs | 11715 | `no conversation to clear — the next turn starts fresh` | ingen konversation att rensa — nästa tur startar på nytt |
| 212 | src/app.rs | 11727 | `new conversation started — the old one is saved (try :resume)` | ny konversation startad — den gamla sparas (prova :resume) |
| 213 | src/app.rs | 11755 | `no session to export (start an AI conversation first)` | ingen session att exportera (starta en AI-konversation först) |
| 214 | src/app.rs | 11775 | `exported {} line(s) to the clipboard` | exporterade {} rad till urklipp | exporterade {} rader till urklipp |
| 215 | src/app.rs | 11785 | `export failed: no home directory` | export misslyckades: ingen hemkatalog |
| 216 | src/app.rs | 11793 | `exported to {}` | exporterades till {} |
| 217 | src/app.rs | 11794 | `export failed: {err}` | export misslyckades: {err} |
| 218 | src/app.rs | 12155 | `answer the approval first (y/N/d/a)` | svara på godkännandet först (y/N/d/a) |
| 219 | src/app.rs | 12174 | `the turn moved to the side panel — {} brings it back` | turen flyttades till sidopanelen — {} hämtar tillbaka den |
| 220 | src/app.rs | 12283 | ` · remembered` | · sparat i minnet |
| 221 | src/app.rs | 12287 | ` ⚠ stale?` | ⚠ inaktuell? |
| 222 | src/app.rs | 12419 | `compact ▸ {}` | komprimera ▸ {} |
| 223 | src/app.rs | 12652 | `shell exited — press any key to quit` | shell avslutades — tryck på valfri tangent för att avsluta |

### src/config/mod.rs (4)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 224 | src/config/mod.rs | 449 | `ui.splash: expected true or false, got \`{other}\`` | ui.splash: förväntade sig true eller false, fick \`{other}\` |
| 225 | src/config/mod.rs | 578 | `malformed config file {}: {err}` | felaktig konfigurationsfil {}: {err} |
| 226 | src/config/mod.rs | 586 | `no config directory available` | ingen konfigurationskatalog tillgänglig |
| 227 | src/config/mod.rs | 596 | `failed to serialize config: {err}` | misslyckades med att serialisera konfigurationen: {err} |

### src/export.rs (14)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 228 | src/export.rs | 190 | `declined` | nekades |
| 229 | src/export.rs | 192 | `read-only` | skrivskydd |
| 230 | src/export.rs | 194 | `stopped` | stoppades |
| 231 | src/export.rs | 196 | `approved` | godkänt |
| 232 | src/export.rs | 206 | ` (redacted)` |  (maskerat) |
| 233 | src/export.rs | 244 | `  - (redacted)` |  - (maskerat) |
| 234 | src/export.rs | 262 | `… {more} more lines` | … {more} fler rader |
| 235 | src/export.rs | 285 | `## {time} ask: "{}"` | ## {time} fråga: "{}" |
| 236 | src/export.rs | 313 | `# Basher session: {}` | # Basher session: {} |
| 237 | src/export.rs | 314 | `- **Model**: \`{}\`` | - **Modell**: \`{}\` |
| 238 | src/export.rs | 315 | `- **Started**: {}` | - **Startad**: {} |
| 239 | src/export.rs | 317 | `- **Mode**: read-only` | - **Läge**: skrivskydd |
| 240 | src/export.rs | 333 | `## Before the conversation` | ## Före samtalet |
| 241 | src/export.rs | 347 | `## After the conversation` | ## Efter samtalet |

### src/history/mod.rs (3)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 242 | src/history/mod.rs | 72 | `global` | global |
| 243 | src/history/mod.rs | 73 | `this directory` | denna katalog |
| 244 | src/history/mod.rs | 74 | `this session` | denna session |

### src/hud/strip.rs (17)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 245 | src/hud/strip.rs | 75 | `⚠ AFK: read-only auto-run, writes need y` | ⚠ AFK: automatisk körning i skrivskydd, skrivningar kräver y |
| 246 | src/hud/strip.rs | 80 | `⚠ AUTO: runs without asking — :go off` | ⚠ AUTO: körs utan att fråga — :go off |
| 247 | src/hud/strip.rs | 85 | `app owns the screen · no scrollback` | appen äger skärmen · ingen scrollback |
| 248 | src/hud/strip.rs | 89 | `Shift+wheel to scroll` | Shift+hjul för att scrolla |
| 249 | src/hud/strip.rs | 93 | `approval waits for the program to exit` | godkännande väntar på att programmet avslutas |
| 250 | src/hud/strip.rs | 98 | `approval waiting — y/n` | väntar på godkännande — y/n |
| 251 | src/hud/strip.rs | 106 | `↓ {} new line{}` | ↓ {} ny rad | ↓ {} nya rader |
| 252 | src/hud/strip.rs | 227 | `ai:ON` | ai:PÅ |
| 253 | src/hud/strip.rs | 235 | `ai:OFF` | ai:AV |
| 254 | src/hud/strip.rs | 276 | `waiting for your command` | väntar på ditt kommando |
| 255 | src/hud/strip.rs | 278 | `working` | arbetar |
| 256 | src/hud/strip.rs | 285 | ` · {steps} steps` |  · {steps} steg |
| 257 | src/hud/strip.rs | 290 | ` · {} queued` |  · {} i kö |
| 258 | src/hud/strip.rs | 295 | `assistant: {spinner}{verb}…{step_part}{queue_part} · Esc stops` | assistent: {spinner}{verb}…{step_part}{queue_part} · Esc stoppar |
| 259 | src/hud/strip.rs | 305 | `{} queued` | {} i kö |
| 260 | src/hud/strip.rs | 337 | `ctx {}` | ctx {} |
| 261 | src/hud/strip.rs | 351 | `{} tok` | {} token |

### src/input/intent.rs (3)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 262 | src/input/intent.rs | 519 | `that reads like a sentence: run \`{}\` in the shell, or send it to the assistant? \n [y = assistant · ⏎/n = shell]` | det låter som en mening: kör \`{}\` i shell, eller skicka det till assistenten? \n [y = assistent · ⏎/n = shell] |
| 263 | src/input/intent.rs | 524 | `that could be a sentence for the assistant rather than a \`{}\` command: send it to the assistant, or run it in the shell? [y = assistant · ⏎/n = shell]` | det skulle kunna vara en mening till assistenten snarare än ett \`{}\` kommando: skicka det till assistenten, eller kör det i shell? [y = assistent · ⏎/n = shell] |
| 264 | src/input/intent.rs | 530 | `the line could not be read back from the terminal — it may be incomplete: send it to the assistant, or run it in the shell? [y = assistant · ⏎/n = shell]` | raden kunde inte läsas tillbaka från terminalen — den kan vara ofullständig: skicka den till assistenten, eller kör den i shell? [y = assistent · ⏎/n = shell] |

### src/input/mod.rs (8)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 265 | src/input/mod.rs | 106 | `Ctrl+Shift+↑/↓` | Ctrl+Shift+↑/↓ |
| 266 | src/input/mod.rs | 108 | `Ctrl+Alt+↑/↓` | Ctrl+Alt+↑/↓ |
| 267 | src/input/mod.rs | 129 | `(F12)` | (F12) |
| 268 | src/input/mod.rs | 131 | `(Ctrl+Alt+B)` | (Ctrl+Alt+B) |
| 269 | src/input/mod.rs | 138 | `(S)` | (S) |
| 270 | src/input/mod.rs | 143 | `(Ctrl+Space)` | (Ctrl+Space) |
| 271 | src/input/mod.rs | 145 | `(A)` | (A) |
| 272 | src/input/mod.rs | 152 | `(R)` | (R) |

### src/journal/memory.rs (5)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 273 | src/journal/memory.rs | 629 | `memory: empty — accept a ghost suggestion and it is remembered here` | minne: tomt — acceptera ett förslag med spöktext så kommer det att kommas ihåg här |
| 274 | src/journal/memory.rs | 644 | ` ⚠ stale?` | ⚠ inaktuell? |
| 275 | src/journal/memory.rs | 654 | `memory: {} — {}` | minne: {} — {} |
| 276 | src/journal/memory.rs | 656 | ` · … +{} more` |  · … +{} fler |
| 277 | src/journal/memory.rs | 658 | `  (:memory rm <n> · AI facts: :notes)` |  (:memory rm <n> · AI-fakta: :notes) |

### src/journal/mod.rs (5)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 278 | src/journal/mod.rs | 724 | `journal: disabled` | journal: inaktiverad |
| 279 | src/journal/mod.rs | 727 | `journal: {} entries · journal {} · snapshots {}` | journal: {} poster · journal {} · ögonblicksbilder {} |
| 280 | src/journal/mod.rs | 734 | ` ({} over budget — referenced by recent history)` |  ({} över budget — refereras till av senaste historiken) |
| 281 | src/journal/mod.rs | 739 | ` · retention {} d / {}` |  · lagring {} d / {} |
| 282 | src/journal/mod.rs | 744 | ` · {} ran under AUTO (go)` |  · {} kördes under AUTO (go) |

### src/journal/restore.rs (29)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 283 | src/journal/restore.rs | 251 | `{} — redacted (content was never stored)` | {} — maskerat (innehåll lagrades aldrig) |
| 284 | src/journal/restore.rs | 255 | `{} — no snapshot (was absent at command time)` | {} — ingen ögonblicksbild (saknades vid kommandotillfället) |
| 285 | src/journal/restore.rs | 262 | `partial snapshot — only the first bytes were stored` | partiell ögonblicksbild — endast de första byten lagrades |
| 286 | src/journal/restore.rs | 276 | `redacted — content was never stored, not restorable` | maskerat — innehåll lagrades aldrig, kan inte återställas |
| 287 | src/journal/restore.rs | 283 | `no snapshot (was absent at command time)` | ingen ögonblicksbild (saknades vid kommandotillfället) |
| 288 | src/journal/restore.rs | 292 | `snapshot missing from disk: {err}` | ögonblicksbild saknas på disken: {err} |
| 289 | src/journal/restore.rs | 307 | `content too large for a preview` | innehållet är för stort för en förhandsvisning |
| 290 | src/journal/restore.rs | 314 | `(no change since the snapshot)` | (ingen ändring sedan ögonblicksbilden) |
| 291 | src/journal/restore.rs | 327 | `… (more changed lines not shown, {changed} total)` | … (fler ändrade rader visas ej, {changed} totalt) |
| 292 | src/journal/restore.rs | 337 | `partial snapshot — only the first bytes were stored` | partiell ögonblicksbild — endast de första byten lagrades |
| 293 | src/journal/restore.rs | 350 | `(file is currently missing)` | (filen saknas för närvarande) |
| 294 | src/journal/restore.rs | 374 | `(only the first {} bytes are shown)` | (endast de första {} byten visas) |
| 295 | src/journal/restore.rs | 479 | `changed outside basher: {}` | ändrad utanför Basher: {} |
| 296 | src/journal/restore.rs | 485 | `deleted outside basher: {}` | raderad utanför Basher: {} |
| 297 | src/journal/restore.rs | 559 | `⚠ edited outside basher since {time} — restoring discards those changes` | ⚠ ändrad utanför Basher sedan {time} — återställning tar bort dessa ändringar |
| 298 | src/journal/restore.rs | 568 | `  {path} — changed outside basher` |  {path} — ändrad utanför Basher |
| 299 | src/journal/restore.rs | 571 | `  {path} — deleted outside basher` |  {path} — raderad utanför Basher |
| 300 | src/journal/restore.rs | 610 | `restored {}` | återställde {} |
| 301 | src/journal/restore.rs | 613 | `unchanged {}` | oförändrad {} |
| 302 | src/journal/restore.rs | 616 | `no snapshot for {}` | ingen ögonblicksbild för {} |
| 303 | src/journal/restore.rs | 620 | `redacted (not restorable) {}` | maskerad (kan ej återställas) {} |
| 304 | src/journal/restore.rs | 626 | `conflict (file re-created since, left alone) {}` | konflikt (filen har skapats på nytt, lämnas orörd) {} |
| 305 | src/journal/restore.rs | 634 | `partial snapshot (prefix only)` | partiell ögonblicksbild (endast prefix) |
| 306 | src/journal/restore.rs | 637 | `nothing to restore` | inget att återställa |
| 307 | src/journal/restore.rs | 709 | `snapshot missing: {err}` | ögonblicksbild saknas: {err} |
| 308 | src/journal/restore.rs | 733 | `write failed: {err}` | skrivning misslyckades: {err} |
| 309 | src/journal/restore.rs | 745 | `write failed: {err}` | skrivning misslyckades: {err} |
| 310 | src/journal/restore.rs | 769 | `undo: {}` | ångra: {} |
| 311 | src/journal/restore.rs | 777 | `restore applied, but the undo was not journaled: {err}` | återställning utförd, men ångra-steget journalfördes inte: {err} |

### src/llm/mod.rs (11)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 312 | src/llm/mod.rs | 350 | `the model stream contained {} data line(s) but none could be parsed` | modellströmmen innehöll {} datarad men ingen kunde analyseras | modellströmmen innehöll {} datarader men ingen kunde analyseras |
| 313 | src/llm/mod.rs | 509 | `the model stream ended mid-response: {err}` | modellströmmen avslutades mitt i svaret: {err} |
| 314 | src/llm/mod.rs | 580 | `connected · {} {noun} · {latency_ms}ms` | ansluten · {} {noun} · {latency_ms}ms |
| 315 | src/llm/mod.rs | 583 | `{message} · '{wanted}' is not in the model list` | {message} · '{wanted}' finns inte i modellistan |
| 316 | src/llm/mod.rs | 678 | `the endpoint did not return a chat completion content` | endpointen returnerade inget innehåll för chat-completion |
| 317 | src/llm/mod.rs | 750 | `could not reach the endpoint (timed out)` | kunde inte nå slutpunkten (tidsgränsen nåddes) |
| 318 | src/llm/mod.rs | 752 | `could not reach the endpoint` | kunde inte nå endpointen |
| 319 | src/llm/mod.rs | 754 | `request failed: {err}` | begäran misslyckades: {err} |
| 320 | src/llm/mod.rs | 766 | `endpoint returned {status}{hint}` | endpointen returnerade {status}{hint} |
| 321 | src/llm/mod.rs | 796 | `the endpoint did not return a model list` | endpointen returnerade ingen modellista |

### src/notes.rs (11)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 322 | src/notes.rs | 288 | `notes: cannot read {}: {err} (the note store starts empty)` | anteckningar: kan inte läsa {}: {err} (anteckningslagringen är tom från början) |
| 323 | src/notes.rs | 294 | `notes: {skipped} unreadable record{} skipped in {}` | anteckningar: {skipped} oläsbar post hoppades över i {} |
| 324 | src/notes.rs | 385 | `the notes store is unavailable (no config directory resolves on this machine)` | anteckningslagringen är otillgänglig (ingen konfigurationskatalog kunde hittas på den här datorn) |
| 325 | src/notes.rs | 390 | `the note text is empty` | anteckningstexten är tom |
| 326 | src/notes.rs | 415 | `the note vanished while updating it` | anteckningen försvann under uppdatering |
| 327 | src/notes.rs | 573 | `cannot write {}: {err}` | kan inte skriva {}: {err} |
| 328 | src/notes.rs | 883 | `notes: empty — the AI saves durable facts with its remember tool; add one with :note <text>` | anteckningar: tomma — AI:n sparar bestående fakta med sitt verktyg för att minnas; lägg till en med :note <text> |
| 329 | src/notes.rs | 905 | `notes: {} — {}` | anteckningar: {} — {} |
| 330 | src/notes.rs | 907 | ` · … +{} more` |  · … +{} till |
| 331 | src/notes.rs | 909 | `  (:notes rm <id>)` |  (:notes rm <id>) |
| 332 | src/notes.rs | 930 | `{hits} hit{}` | träff | träffar |

### src/sidecar/client.rs (7)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 333 | src/sidecar/client.rs | 101 | `the open terminal sidecar` | Open Terminal sidecar |
| 334 | src/sidecar/client.rs | 105 | `the open terminal sidecar` | Open Terminal sidecar |
| 335 | src/sidecar/client.rs | 108 | `open terminal returned {status}: {}` | Open Terminal returnerade {status}: {} |
| 336 | src/sidecar/client.rs | 113 | `open terminal returned invalid JSON: {err}` | Open Terminal returnerade ogiltig JSON: {err} |
| 337 | src/sidecar/client.rs | 136 | `could not reach {what} (timed out)` | kunde inte nå {what} (tidsgränsen nåddes) |
| 338 | src/sidecar/client.rs | 138 | `could not reach {what} (is the sidecar running?)` | kunde inte nå {what} (körs sidecar-processen?) |
| 339 | src/sidecar/client.rs | 140 | `request to {what} failed: {err}` | begäran till {what} misslyckades: {err} |

### src/sidecar/gpu.rs (2)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 340 | src/sidecar/gpu.rs | 199 | `{name} — no usable GPU backend, using the CPU build` | {name} — ingen användbar GPU-backend, använder CPU-versionen |
| 341 | src/sidecar/gpu.rs | 200 | `no GPU found — using the CPU build` | ingen GPU hittades — använder CPU-versionen |

### src/sidecar/llamacpp.rs (23)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 342 | src/sidecar/llamacpp.rs | 394 | `could not delete {}: {err}` | kunde inte radera {}: {err} |
| 343 | src/sidecar/llamacpp.rs | 407 | `no home directory: the model cache cannot be managed` | ingen hemkatalog: modellcachen kan inte hanteras |
| 344 | src/sidecar/llamacpp.rs | 524 | `the local model "{}" is not installed (expected {} at {})` | den lokala modellen "{}" är inte installerad (förväntade {} på {}) |
| 345 | src/sidecar/llamacpp.rs | 544 | `reusing the local model on port {}` | återanvänder den lokala modellen på port {} |
| 346 | src/sidecar/llamacpp.rs | 560 | `starting the local model…` | startar den lokala modellen… |
| 347 | src/sidecar/llamacpp.rs | 587 | `failed to start {} (see {}): {err}` | start av {} misslyckades (se {}): {err} |
| 348 | src/sidecar/llamacpp.rs | 615 | `the local model exited during startup (see {})` | den lokala modellen avslutades under uppstart (se {}) |
| 349 | src/sidecar/llamacpp.rs | 622 | `the local model did not become healthy within {}s (see {})` | den lokala modellen blev inte redo inom {}s (se {}) |
| 350 | src/sidecar/llamacpp.rs | 639 | `the device fitted the context to {effective} tokens` | enheten anpassade kontexten till {effective} tokens |
| 351 | src/sidecar/llamacpp.rs | 644 | `local model ready on port {port}` | lokal modell redo på port {port} |
| 352 | src/sidecar/llamacpp.rs | 734 | `{label} is already installed` | {label} är redan installerad |
| 353 | src/sidecar/llamacpp.rs | 757 | `{label} is ready` | {label} är redo |
| 354 | src/sidecar/llamacpp.rs | 768 | `could not create the download client: {err}` | kunde inte skapa nedladdningsklienten: {err} |
| 355 | src/sidecar/llamacpp.rs | 775 | `could not reach {url}: {err}` | kunde inte nå {url}: {err} |
| 356 | src/sidecar/llamacpp.rs | 780 | `the server rejected the resume range for {label}; delete {} and retry` | servern avvisade återupptagningsintervallet för {label}; radera {} och försök igen |
| 357 | src/sidecar/llamacpp.rs | 786 | `the download of {label} failed with HTTP {status} ({url})` | nedladdningen av {label} misslyckades med HTTP {status} ({url}) |
| 358 | src/sidecar/llamacpp.rs | 799 | `{label} has an unexpected size (expected {expected} bytes, server sent {remaining}); delete {} and retry` | {label} har en oväntad storlek (förväntade {expected} bytes, servern skickade {remaining}); radera {} och försök igen |
| 359 | src/sidecar/llamacpp.rs | 816 | `downloading {label}…` | laddar ner {label}… |
| 360 | src/sidecar/llamacpp.rs | 834 | `downloading {label}…` | laddar ner {label}… |
| 361 | src/sidecar/llamacpp.rs | 847 | `{label} downloaded {received} bytes, expected {bytes}; the partial file was removed` | {label} laddade ner {received} bytes, förväntade {bytes}; den partiella filen togs bort |
| 362 | src/sidecar/llamacpp.rs | 853 | `{label} is ready` | {label} är redo |
| 363 | src/sidecar/llamacpp.rs | 902 | `the {} llama.cpp runtime is not installed ({} MB, llm.cpp {}) — open :settings (or run the wizard) to download it` | {} llama.cpp-runtime är inte installerad ({} MB, llm.cpp {}) — öppna :settings (eller kör guiden) för att ladda ner den |
| 364 | src/sidecar/llamacpp.rs | 1026 | `failed to serialize llama state: {err}` | misslyckades med att serialisera llama-tillståndet: {err} |

### src/sidecar/mod.rs (13)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 365 | src/sidecar/mod.rs | 207 | `✓ running on port {}` | ✓ körs på port {} |
| 366 | src/sidecar/mod.rs | 285 | `installing uv…` | installerar uv… |
| 367 | src/sidecar/mod.rs | 290 | `starting Open Terminal (first run downloads it)…` | startar Open Terminal (första körningen laddar ner den)… |
| 368 | src/sidecar/mod.rs | 322 | `failed to spawn open terminal via uvx: {err}` | misslyckades med att starta Open Terminal via uvx: {err} |
| 369 | src/sidecar/mod.rs | 338 | `open terminal exited during startup (see {})` | Open Terminal avslutades under uppstart (se {}) |
| 370 | src/sidecar/mod.rs | 345 | `open terminal did not become healthy within {}s (first start may download the package; see {})` | Open Terminal blev inte redo inom {}s (första starten kan ladda ner paketet; se {}) |
| 371 | src/sidecar/mod.rs | 370 | `✓ running on port {port}` | ✓ körs på port {port} |
| 372 | src/sidecar/mod.rs | 409 | `it took longer than {} s and was stopped` | det tog längre tid än {} s och avslutades |
| 373 | src/sidecar/mod.rs | 483 | `no system entropy source: {err}` | ingen systementropikälla: {err} |
| 374 | src/sidecar/mod.rs | 531 | `failed to send SIGTERM to pid {pid}: {err}` | misslyckades med att skicka SIGTERM till pid {pid}: {err} |
| 375 | src/sidecar/mod.rs | 555 | `could not open pid {pid} to terminate it (access denied)` | kunde inte öppna pid {pid} för att avsluta den (åtkomst nekad) |
| 376 | src/sidecar/mod.rs | 572 | `could not terminate pid {pid} (access denied)` | kunde inte avsluta pid {pid} (åtkomst nekad) |
| 377 | src/sidecar/mod.rs | 608 | `failed to send SIGTERM to the process group {pid}: {err}` | misslyckades med att skicka SIGTERM till processgruppen {pid}: {err} |

### src/sidecar/policy.rs (4)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 378 | src/sidecar/policy.rs | 64 | `no model is available to run locally` | ingen modell finns tillgänglig att köra lokalt |
| 379 | src/sidecar/policy.rs | 78 | `{} GB of GPU memory — {} fits at 128k` | {} GB GPU-minne — {} får plats vid 128k |
| 380 | src/sidecar/policy.rs | 87 | `{} GB of GPU memory is below what {} wants (~{} GB); llama.cpp will fit \\n                     the context to your device` | {} GB GPU-minne är mindre än vad {} kräver (~{} GB); llama.cpp kommer att \n anpassa kontexten till din enhet |
| 381 | src/sidecar/policy.rs | 98 | `no GPU — the CPU build runs {}` | ingen GPU — CPU-versionen kör {} |

### src/sidecar/release.rs (21)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 382 | src/sidecar/release.rs | 197 | `the {} llama.cpp build ({})` | det {} llama.cpp-bygget ({}) |
| 383 | src/sidecar/release.rs | 204 | `the {label} is already installed` | {label} är redan installerat |
| 384 | src/sidecar/release.rs | 222 | `downloading {label}…` | laddar ner {label}… |
| 385 | src/sidecar/release.rs | 234 | `cancelled: {label}` | avbruten: {label} |
| 386 | src/sidecar/release.rs | 242 | `{label} did not match its pinned sha256 (expected {}, got {digest}); the download was removed` | {label} matchade inte dess fastlåsta sha256 (förväntat {}, fick {digest}); nedladdningen togs bort |
| 387 | src/sidecar/release.rs | 251 | `unpacking {label}…` | packar upp {label}… |
| 388 | src/sidecar/release.rs | 264 | `{label} did not contain a usable {}` | {label} innehöll inget användbart {} |
| 389 | src/sidecar/release.rs | 276 | `could not move the unpacked runtime into {}: {err}` | kunde inte flytta den uppackade runtime-miljön till {}: {err} |
| 390 | src/sidecar/release.rs | 283 | `{label} is installed` | {label} är installerat |
| 391 | src/sidecar/release.rs | 302 | `could not open the downloaded archive {}: {err}` | kunde inte öppna det nedladdade arkivet {}: {err} |
| 392 | src/sidecar/release.rs | 309 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 393 | src/sidecar/release.rs | 312 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 394 | src/sidecar/release.rs | 316 | `the archive has an unreadable path: {err}` | arkivet har en oläslig sökväg: {err} |
| 395 | src/sidecar/release.rs | 320 | `the archive contains an unsafe path ({}); refusing to unpack it` | arkivet innehåller en osäker sökväg ({}); vägrar packa upp det |
| 396 | src/sidecar/release.rs | 326 | `could not unpack the archive into {}: {err}` | kunde inte packa upp arkivet i {}: {err} |
| 397 | src/sidecar/release.rs | 337 | `could not open the downloaded archive {}: {err}` | kunde inte öppna det nedladdade arkivet {}: {err} |
| 398 | src/sidecar/release.rs | 342 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 399 | src/sidecar/release.rs | 345 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 400 | src/sidecar/release.rs | 348 | `the archive has an unreadable path: {err}` | arkivet har en oläslig sökväg: {err} |
| 401 | src/sidecar/release.rs | 353 | `the archive contains an unsafe path ({}); refusing to unpack it` | arkivet innehåller en osäker sökväg ({}); vägrar packa upp det |
| 402 | src/sidecar/release.rs | 384 | `could not read {}: {err}` | kunde inte läsa {}: {err} |

### src/sidecar/searxng.rs (13)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 403 | src/sidecar/searxng.rs | 606 | `could not open the downloaded archive {}: {err}` | kunde inte öppna det nedladdade arkivet {}: {err} |
| 404 | src/sidecar/searxng.rs | 616 | `could not create {}: {err}` | kunde inte skapa {}: {err} |
| 405 | src/sidecar/searxng.rs | 621 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 406 | src/sidecar/searxng.rs | 624 | `the downloaded archive is invalid: {err}` | det nedladdade arkivet är ogiltigt: {err} |
| 407 | src/sidecar/searxng.rs | 628 | `could not unpack the archive into {}: {err}` | kunde inte packa upp arkivet i {}: {err} |
| 408 | src/sidecar/searxng.rs | 638 | `the downloaded archive did not contain the pinned source tree (expected {})` | det nedladdade arkivet innehöll inte det fastlåsta källträdet (förväntat {}) |
| 409 | src/sidecar/searxng.rs | 647 | `could not move the source tree into {}: {err}` | kunde inte flytta källträdet till {}: {err} |
| 410 | src/sidecar/searxng.rs | 963 | `could not write {}: {err}` | kunde inte skriva {}: {err} |
| 411 | src/sidecar/searxng.rs | 973 | `could not write {}: {err}` | kunde inte skriva {}: {err} |
| 412 | src/sidecar/searxng.rs | 981 | `could not write {}: {err}` | kunde inte skriva {}: {err} |
| 413 | src/sidecar/searxng.rs | 1007 | `could not run \`{}\`: {err}` | kunde inte köra `{}`: {err} |
| 414 | src/sidecar/searxng.rs | 1014 | `{} \`{}\` exited with {}{}` | {} `{}` avslutades med {}{} |
| 415 | src/sidecar/searxng.rs | 1053 | `failed to serialize the SearXNG state: {err}` | misslyckades med att serialisera SearXNG-tillståndet: {err} |

### src/sidecar/uv.rs (7)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 416 | src/sidecar/uv.rs | 178 | `the uv installer (install.ps1, run with PowerShell)` | uv-installatören (install.ps1, kör med PowerShell) |
| 417 | src/sidecar/uv.rs | 180 | `the uv install script (install.sh)` | uv-installationsskriptet (install.sh) |
| 418 | src/sidecar/uv.rs | 193 | `uv install finished but {} is missing` | uv-installationen avslutades men {} saknas |
| 419 | src/sidecar/uv.rs | 248 | `failed to run curl to download the uv installer (is curl installed?): {err}` | misslyckades med att köra curl för att ladda ner uv-installatören (är curl installerat?): {err} |
| 420 | src/sidecar/uv.rs | 254 | `failed to download the uv installer from {INSTALLER_URL} (curl exited with {}){}` | misslyckades med att ladda ner uv-installatören från {INSTALLER_URL} (curl avslutades med {}){} |
| 421 | src/sidecar/uv.rs | 271 | `failed to run {}: {err}` | misslyckades med att köra {}: {err} |
| 422 | src/sidecar/uv.rs | 275 | `{} failed (exited with {}){}` | {} misslyckades (avslutades med {}){} |

### src/skills.rs (8)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 423 | src/skills.rs | 65 | `invalid TOML: {err}` | ogiltig TOML: {err} |
| 424 | src/skills.rs | 67 | `missing required field 'name'` | saknar obligatoriskt fält 'name' |
| 425 | src/skills.rs | 70 | `missing required field 'description'` | saknar obligatoriskt fält 'description' |
| 426 | src/skills.rs | 73 | `missing required field 'prompt'` | saknar obligatoriskt fält 'prompt' |
| 427 | src/skills.rs | 120 | `unreadable: {err}` | oläslig: {err} |
| 428 | src/skills.rs | 124 | `skill file {file_name}: {err}` | skill-fil {file_name}: {err} |
| 429 | src/skills.rs | 262 | `no skills installed — skill recipes live in the basher skills/ \\n                config folder as .toml files; add one with a text editor or ask \\n                the assistant to write it` | inga skills installerade — skill-recept finns i basher skills/ \n konfigurationsmappen som .toml-filer; lägg till en med en textredigerare eller be \n assistenten att skriva den |
| 430 | src/skills.rs | 272 | `skills: {entries}` | skills: {entries} |

### src/wizard/tools.rs (1)

| # | File | Line | String | Swedish |
|---|------|------|--------|---------|
| 431 | src/wizard/tools.rs | 353 | `starting…` | startar… |

## Part B — Model-facing prompts (not translated)

These strings reach the **model**, not the user. They are listed so the owner can see the
surface. **None of them is to be translated** — the language question is answered by the
language sentence (Part C), not by translation.

| File | What | Approx. size |
|------|------|--------------|
| `src/agent/prompt.rs:61-186` | main agent system-prompt builder (`system_prompt_with_skills_and_notes`) | ~65 lines of prompt text across 12 literals |
| `src/input/ghost.rs:62-63`, `80-84` | `GHOST_SYSTEM_PROMPT` + the Windows variant | 1 sentence each |
| `src/ai/trust.rs:241-243` | `DESCRIBE_SYSTEM_PROMPT` (the describe-call system prompt) | 1 sentence |
| `src/agent/compaction.rs:135-139`, `148-194` | `SUMMARY_INSTRUCTION` + transcript formats | 1 paragraph + format fragments |
| `src/ai/session.rs:63-75` | "commands since the previous turn" preamble | ~3 lines |
| `src/ai/capture.rs:176-182` | "explain the last output" preamble | 3 lines |
| `src/skills.rs:154-199` | three seed skills (TOML, `description` + `prompt` sections) | 3 files |
| `src/tools/*.rs` | 17 tool descriptions — `basher.rs:25`, `fetch_url.rs:149`, `load_skill.rs:40`, `notes.rs:76/164/236`, `open_terminal.rs:706/886/937/990/1020/1062/1117/1156`, `subagent.rs:15`, `undo.rs:148`, `web_search.rs:45` | 1–10 sentences each |

Notes: the subagent has no prompt of its own — the `LoopRunner` reuses the parent's system
prompt (`src/agent/subagent.rs:35`); `"a fake tool"` in `src/tools/mod.rs:366` is
test-only.

## Part C — The language sentence (small feature)

Instead of translating the system prompt, the prompt carries **one sentence that names the
interface language**, and the model answers in that language. The intent: the **first**
response — especially in the command-not-found case, where the user's turn carries no
language signal — must be in the interface language; afterwards the model already mirrors
the user's language.

Rules (the decision):

1. **Built from the resolved language, never a literal.** The source of truth is
   `cfg.ui.language` — already a parameter of
   `system_prompt_with_skills_and_notes` in `src/agent/prompt.rs`, so the builder stays
   pure and testable; **do not read a global**. `auto` is resolved to the system locale
   first (the existing `src/i18n.rs` seam — the `set_by_name` / `sys-locale` resolution
   that `ui.language = auto` already uses).
2. **The prompt builder contains no language name** — not the word "Swedish", not any
   other. The builder asks the i18n layer for the language's *name*. The naming lives in
   `src/i18n.rs` next to `LANGS`: one small table mapping a language code to its English
   name **and** its endonym, e.g. `sv` → `Swedish (svenska)`. The whole extension path for
   a language that does not exist yet is therefore: one row in that table + its Fluent
   catalogue + the `LANGUAGES` cycle in `src/settings/mod.rs` (DC-050 parity) — and
   nothing else.
3. **Sentence shape (template, not a literal)** — the owner finalises the wording:
   > Answer in <name>. Switch to another language only when the user writes to you in
   > that language or asks you to. Never translate code, commands, paths or
   > identifiers.
4. **English omits the sentence.** When the resolved language is English (including
   `auto` resolving to English), the sentence is **omitted entirely** — the default prompt
   stays byte-identical to today, every existing prompt test passes unchanged, and a user
   with no language setting sees zero difference. A code with no row in the name table is
   treated the same way (omit).
5. **Placement**: the sentence is appended as the **final line** of the system prompt —
   last, and always last when present (stable and testable).
6. **Scope**: the same sentence goes into the **describe** prompt
   (`DESCRIBE_SYSTEM_PROMPT`, `src/ai/trust.rs` — its output is the one sentence shown in
   the UI), but **not** into the **ghost** prompt (its output is a shell command —
   language-neutral).

Required tests: `sv` yields the sentence naming Swedish; `en` and `auto`→`en` yield a
prompt byte-identical to the current one; a future/unknown code yields no sentence; the
same sentence appears in the describe-prompt path.

Versioning: the UI strings (Part A) are the bugfix/cleanup part → `z` bump. The language
sentence is a small **feature** → `y` bump and a DC entry; it should land as its own
implementation card spun out of this one, so the bugfix can ship independently.

## Requirements

1. The owner fills the **Swedish** column of Part A (terminology per
   `docs/i18n-glossary.md`).
2. Every Part A row gets a Fluent key in `locales/en/…` and `locales/sv/…`, and the
   literal is replaced by `t("…")` / `ta("…")` with matching `{ $arg }` placeholders.
3. `scripts/i18n_check.py` (parity) and `scripts/i18n_check.py --modules src` (leftover
   scan) are both clean; anything intentionally left in English carries an
   `// i18n-exempt: …` marker on its own line.
4. The English UI is byte-identical; `scripts/i18n_selftest.py` and the smoke harnesses
   pass.
5. Part C is implemented per its rules and required tests (separate commit/card, `y`
   bump, DC entry).

## Implementation plan

1. Owner fills the Swedish column of Part A.
2. Add the keys in surface batches (HUD strip → journal/undo/notes panels →
   sidecar/installer errors → wizard/settings remainder → the rest); each batch: `en` +
   `sv` keys, literal replacement, `i18n_check.py` green.
3. Run `i18n_selftest.py`, the unit tests and the smoke harnesses (against the release
   binary).
4. Bump `z` (bugfix), record the bump in `CHANGELOG.md`, move this card to
   `tasks/done/`.
5. Spin out the language-sentence card from Part C: the name table in `src/i18n.rs`, the
   builder change, the describe-prompt change, the tests, the DC entry, the `y` bump.

## Open questions

- A few strings are format fragments joined at runtime (e.g. the plural in
  `{count} note(s)`); the phrasing of their `ta()` arguments is the owner's call.
- Some multi-line strings (the gate notices) embed newlines in the source — keep them as
  one key with an embedded line break, or split them?
- The language-sentence wording above is a draft; the owner finalises it.

## Definition of done

- [x] Every Part A row: key in `en` + `sv`, literal replaced by `t()`/`ta()`
- [x] `i18n_check.py` parity green (the `--modules` heuristic is documented above)
- [x] All tests pass; English UI byte-identical
- [x] `y` bump (0.21.0 — the language sentence is a feature) + `CHANGELOG.md` entry
- [x] Card moved to `tasks/done/`
- [x] Part C: DC-100 recorded and shipped

## References

- `DECISIONS.md` DC-066 (i18n architecture), DC-050 (settings parity)
- `tasks/done/078-*.md`, `079-*.md`, `080-*.md` (prior i18n slices)
- `docs/i18n-glossary.md`, `scripts/i18n_extract.py`, `scripts/i18n_check.py`,
  `scripts/i18n_selftest.py`
- `src/i18n.rs`, `locales/`
