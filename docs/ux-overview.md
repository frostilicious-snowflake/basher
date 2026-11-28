# Basher — UI/UX overview

A whole-interface map, the conventions every surface follows, and the concrete
navigation/copy/overview improvements made in these passes (settings + wizard).

Status: current as of the **DC-114 interaction-grammar pass** (§9). It follows
the wizard/settings information-architecture pass (task 075, DC-064) and the
settings/wizard UX pass (task 065, DC-054, whose section bar task 075 removed —
see §8). DC-114 supersedes the `Tab` rules those passes left behind: the wizard,
the panel and the sub-flows now share **one** grammar, and a reachability test is
advisory rather than a save gate.

---

## 1. Surfaces at a glance

Basher has one shell and a small number of modal surfaces around it. Everything
below is reachable from the keyboard; most is also clickable.

| # | Surface | How to reach | What it is |
|---|---------|--------------|------------|
| 1 | **Shell view** | launch | The real `$SHELL -i -l` in a real PTY: prompt, scrollback, full-screen apps. |
| 2 | **Topbar** | always | Row 0 chrome: `Commands(F1)  Settings(S)  AI(A)  RO(R)` (+ `Panel(Ctrl+Alt+B)` in app mode). Clickable, hover-highlighted. |
| 3 | **Status strip** | always | Bottom row: mode, context meter, token totals, cwd, memory badge. |
| 4 | **AI mode** | `Ctrl+Space` | Basher owns the prompt; lines go to the agent; results stream as transcript steps. |
| 5 | **Ghost text** | typing at the prompt | Dim command suggestion; `Tab`/`→` accepts. |
| 6 | **Approval prompt** | a destructive command | `allow? [y/N/d/a]` — yes / no / describe / always. |
| 7 | **Turn transcript** | during a turn | Your prompt first (`> …`), then the streaming answer + tool steps, Markdown-rendered, collapsible reasoning (`Tab` or a click on the `> Reasoning…` line). |
| 8 | **Command palette** | `F1` / `:help` / `:commands` | Filterable list of every command and key binding. |
| 9 | **History picker** | `Ctrl+R` | Fuzzy picker over journaled commands; scope cycles with `Tab`. |
| 10 | **Resume picker** | `:resume` | Past conversations (time, cwd, title, turns) → restore. |
| 11 | **Undo picker** | `:undo` | Journaled destructive commands; preview + restore. |
| 12 | **Explain** | `Ctrl+X` / `:explain` | Sends the last ~40 output lines + cwd to the AI. |
| 13 | **AI side panel** | `Ctrl+Alt+B` (app mode) | Splits the screen beside a full-screen app; snapshot-based questions. |
| 14 | **Setup wizard** | first launch / `basher --wizard` | 4 steps: Welcome → AI → Tools → Review (+ Done). |
| 15 | **Settings panel** | `:settings` / topbar `Settings` / `Alt+S` | The permanent control surface; must cover everything the wizard sets (DC-050). |
| 16 | **Splash** | every launch by default (`ui.splash`) | Wordmark + wipe. |
| 17 | **Service sub-flows** | wizard Tools step / `:settings` rows | SearXNG and page-fetching detect · connect · install machines. |

The **wizard** is onboarding (shown once); the **settings panel** is the
permanent surface. The hard rule (DC-050) is one-way: *anything the wizard can
set must also be settable in settings*, and both edit the same config fields
through the same shared helpers (`setup::llm`, `setup::searxng`, `setup::fetch`).

---

## 2. Cross-cutting conventions

**Keys** — one grammar, every surface (wizard, panel and sub-flows), DC-114

| Key | Meaning everywhere |
|-----|--------------------|
| `↑`/`↓` or `Tab`/`Shift+Tab` | Move focus between rows. The two pairs are identical; `Tab`/`Shift+Tab` is the form-familiar spelling, `↑`/`↓` the list-familiar one. There is no "jump to the end" — `Tab` is the next row, not the action row. |
| `Home`/`End` | Jump to the first / last row. |
| `←`/`→` | Change the focused row's **value**, and only rows that carry a cycling value (an on/off toggle, a theme/language/approval cycle, a model cycle). A text field, a choice row and an action row ignore them. |
| `Enter` | Activate the focused row: begin editing a field, open a picker or a sub-flow, choose the highlighted option, or press an action row. Never silently changes a value. |
| `Space` | Mirror of `←`/`→` on an on/off toggle (the checkbox affordance). |
| `Esc` | Back / close / cancel (settings: *nothing is saved*). |
| `Ctrl+S` | Save the settings draft (panel only). |
| `Ctrl+Q` | Quit (in app mode it is the app's key). |
| `Ctrl+C` | Abort/cancel the current modal. |

**Choice rows have one selector.** An option list (`(•) endpoint / ( ) local /
( ) No AI`; the local-model list) is drawn as rows so the choice is visible, but
`↑`/`↓` move the highlight and `Enter` commits it — the marker shows what is
chosen, the focus bar shows where you are. `←`/`→` is *not* a second way to pick
the same option.

**A reachability test is advisory.** Connecting to an endpoint, a SearXNG server
or a crawl4ai server never *requires* a passing probe: you can always save the
address you typed. The test is a normal action whose result is shown; a failure
is a warning, not a wall. There is no global `Ctrl+T`.

**Chrome**

- Row 0 of a modal is a header; the last row is a footer legend. The wizard's
  header carries a numbered step bar; the settings panel's header carries the
  `● unsaved` marker. (The settings panel had a *section bar* under the header
  until task 075/DC-064 removed it: each section heading now carries its own
  state, so `AI — off` / `Tools — 2 on` are read in place. `Tab`/`⇧Tab` is just
  the next/previous row (DC-114) — it does not jump between sections.)
- Status is always a glyph + word: `✓` ok, `✗` failed, `⚠` warning,
  `⟳`/spinner in flight, `●` unsaved. Never a bare color.
- Colors come from the active theme; red/amber/green are reserved for
  destructive/warning/success.

**Copy rules** (applied in this pass)

- A value is never left unexplained: every mode row carries a one-line hint.
- No developer shorthand in user-facing text (no `DC-xxx`, no config-key names
  in the UI; the review screen is the one place the documented spelling shows,
  and it is labelled).
- Name the outcome, not the mechanism: "audit log + file snapshots", not
  "journal (DC-024)"; "the server's /v1 address", not "base_url".

**Width**

- The settings panel is designed for **80×24** and up; labels clip at 21 cells
  and values/hints take the rest. The section headings degrade by dropping
  their state word.
- The AI side panel refuses to open below 80 columns (DC-019).

---

## 3. Findings

### What already works

- One key model across shell, wizard, settings, and sub-flows (Enter/Esc/arrows).
- Mouse and keyboard have parity in the settings panel (one layout model drives
  render, hit-test, and focus).
- The command palette (`F1`) makes every command discoverable.
- Explicit Save/Cancel with hot-reload; no hidden auto-save.

### What was weak (the owner's report)

1. **No overview.** The settings panel was a single flat list; section titles
   scrolled away, and nothing said what the current AI mode / enabled tools
   actually were without scrolling to each row.
2. **Hard to navigate freely.** `Tab`/`Shift+Tab` walked sections but there was
   no jump, no search, and no key legend; long lists meant many `↑/↓` presses.
3. **Unclear copy.** Hints carried developer shorthand (`DC-024`, `base_url`)
   and some values (the AI mode) were bare words with no explanation.
4. **The wizard could only be walked linearly.** `Enter`/`Esc` moved one step at
   a time; there was no way to step back and forth freely while keeping the
   draft.
5. **Review was one run-on line** mixing AI, tools, and appearance.

---

## 4. What changed in the DC-054 pass

*(The settings/wizard UX pass, task 065/DC-054. The section bar it introduced
was removed in task 075/DC-064 — see §8; the rest still holds.)*

### Settings panel (`src/settings/mod.rs`)

- **Section bar = overview (new).** Row 1 lists every section with a one-word
  state, the active one highlighted:
  `AI endpoint   Tools 4 on   Appearance tokyo-night   General read-write`.
  It updates live as the draft changes.
- **`● unsaved` marker (new).** Row 0 right shows it whenever the draft differs
  from what the panel opened with (compared the same way Save resolves it).
- **`1..9` section jumps (new).** Straight to a section's first row.
- **`/` quick search (new).** Filters rows live by label/value/hint; `Enter`
  lands on the first match; `Esc` clears the filter before it would cancel.
- **`?` key legend (new).** A centered box with every key.
- **`Ctrl+S` save (new).** Alongside the `[ Save ]` button.
- **Clearer copy.** "AI mode" with a full value and a one-line explanation;
  "Endpoint URL"; "Context window"; Journal/Notes hints rewritten without
  `DC-xxx`; the Read-only row explains itself.
- **Section split.** `Behavior` → `Appearance` (theme, splash, text width) +
  `General` (read-only), so the bar's states are meaningful.

### Wizard (`src/wizard/*`)

- **Free step navigation (new).** `Ctrl+←`/`Ctrl+→` step back/forward from any
  screen; they reuse each screen's own Back/Next (and validation), and the
  draft is kept.
- **Step label** `Look` → `Appearance`; the screen title follows.
- **Copy.** Welcome pitch clarified; AI modes spelled out
  ("An OpenAI-compatible endpoint (your own server)", "A local model (Basher
  downloads and runs it)", "No AI (shell only)"); Tools says the Open Terminal
  row is "required for the AI's shell tools" and points at `:settings`;
  Appearance points at `:settings` for text width and tools.
- **Review is grouped** into AI / Tools / Appearance / Saved-to blocks.

### Parity

Unchanged and still enforced by the `every_wizard_writable_field_has_a_panel_surface`
test: every wizard-writable field has a settings row/action. The deliberate
file-only exceptions remain the journal retention caps and
`open_terminal.base_url`.

---

## 5. Mockups

*(The DC-054 shapes. The current wizard and settings shapes are in §8.)*

### Settings — before

```
basher — settings
  AI
  > Mode               endpoint
    Endpoint           https://api.openai.com/v1              [Test]
    API key            ●●●●●●●●
    Model              gpt-4o
    Context limit      unset
  Tools
    Open Terminal      ✓ required · always on
    Web search         [ ON ] Basher's own instance
    Set up web search… connect, install, or turn it off
    Page fetching      [ OFF ] off
    Set up page fetching…
    Journal            [ ON ] audit + snapshots (DC-024)
    Notes              [ ON ] the AI's durable notebook (DC-049)
    Memory cwd scoping [ ON ] recall memory only in the current directory
  Behavior
    Theme              tokyo-night
    Splash intro       [ ON ]
    Text width         100
    Read-only          [ OFF ]
                                          [ Save ]  [ Cancel ]
↑/↓/Tab move · ←/→ change · Enter edit · d pick model · Esc = cancel (nothing saved)
```

Problems: no overview; section titles scroll away; `DC-xxx`/bare values;
no jump/search/help; the hint line is a run-on.

### Settings — after

```
basher — settings                                            ● unsaved
AI endpoint   Tools 4 on   Appearance tokyo-night   General read-write
  AI
  > AI mode            OpenAI-compatible
                       any OpenAI-compatible server
    Endpoint URL       https://api.openai.com/v1              [Test]
                       the server's /v1 address
    API key            ●●●●●●●●                            (env: BASHER_LLM_API_KEY)
    Model              gpt-4o                          d pick
    Context window     unset
  Tools
    Open Terminal      ✓ required · always on
    Web search         [ ON ] Basher's own instance
    Set up web search… use a running one, connect, or install
    Page fetching      [ OFF ] off
    Set up page fetching… Basher's own fetcher or a running server
    Journal            [ ON ] audit log + file snapshots
    Notes              [ ON ] a notebook the AI keeps across sessions
    Memory cwd scoping [ ON ] recall memory only in the current directory
  Appearance
    Theme              tokyo-night
    Splash intro       [ ON ]
    Text width         100
  General
    Read-only          [ OFF ] the AI answers, but never runs a command
                                          [ Save ]  [ Cancel ]
↑/↓/Tab move · ←/→ change · Enter edit · 1..4 jump · / search · ? keys · Esc cancel
```

Section bar (overview), unsaved marker, clear labels/hints, jump/search/help.

```
basher — settings                                   ● unsaved
AI local   Tools 3 on   Appearance nord   General read-write
  AI
  > AI mode            Local (managed)
                       Basher runs it for you
    Local model        Gemma 4 E4B (4.2 GB)          ~6 GB RAM · tools · Enter cycles
    Context window     8192
  ...
filter: ram   (/ edit · Esc clear)
```

`/` search: type "ram" and only rows mentioning RAM stay.

```
                        ┌──────────────────────────────────────────────────────┐
                        │ basher — settings · keys                             │
                        │ ↑ / ↓       move between rows                        │
                        │ Tab / ⇧Tab  next / previous row                      │
                        │ ← / →       change the focused value (on/off, next …) │
                        │ Enter       edit a field, open a tool's setup, save  │
                        │ type        on the Model row: filter the models      │
                        │ d           on the Model row: open the model picker  │
                        │ /           search the rows                          │
                        │ [Test]      re-check the row's reachability (advisory)│
                        │ Ctrl+S      save the draft                           │
                        │ Esc         cancel — nothing is saved                │
                        │ any key closes                                       │
                        └──────────────────────────────────────────────────────┘
```

`?` help overlay.

### Wizard — step bar and free navigation

```
Basher setup  › AI                      1 Welcome · 2 AI · 3 Tools · 4 Appearance · 5 Review
────────────────────────────────────────────────────────────────────────────────────────
  > AI mode:  (•) An OpenAI-compatible endpoint (your own server)
              ( ) A local model (Basher downloads and runs it)
              ( ) No AI (shell only)
      Base URL:  https://api.openai.com/v1
      API key:   ●●●●●●●●
      Model:     gpt-4o
      Context size:  131072 (auto)
  Connection: ✓ reachable · 34 models
  ▸ Continue
↑/↓/Tab field · ⏎ select · continue · Esc back        Ctrl+← / Ctrl+→ step
```

### Wizard — Review (grouped)

```
Basher setup  › Review                   1 Welcome · 2 AI · 3 Tools · 4 Appearance · 5 Review
────────────────────────────────────────────────────────────────────────────────────────
AI
  mode: openai_compatible · model: gpt-4o
  endpoint: https://api.openai.com/v1 · API key: yes · context: 131072 tokens (auto-detected)
Tools
  Open Terminal: on · SearXNG: on (http://localhost:8888)
Appearance
  Theme: tokyo-night · splash: plays on every start
Saved to: /home/you/.config/basher/config.json

Running now
  Open Terminal  ✓ ready · 127.0.0.1:53421
  Web search     on — http://localhost:8888

  ▸ Save and launch
⏎ save & launch · Esc back
```

---

## 6. Recommended next steps (not done here)

**P0 — finish the overview idea**

- Settings: show a compact per-section summary row at the top of each section
  (e.g. AI shows mode + model; Tools shows enabled count), so the bar and the
  body agree without scrolling.
- Wizard: let `1..5` jump to a *completed* step (validating forward jumps), the
  way settings does.

**P1 — navigation depth**

- Persist the `/` filter across redraws and let `n`/`N` cycle matches.
- Add `Home`/`End` (first/last row of a section) and `PageUp`/`PageDown`.
- Two-pane layout on terminals ≥ 100 columns (section list on the left), with
  the current single-column layout as the < 100 fallback.

**P1 — copy audit of the non-modal surfaces**

- Approval prompt: make `[y/N/d/a]` self-describing inline (`y yes · N no ·
  d describe · a always`).
- Status strip: label the context meter when unset ("context: not set") instead
  of hiding it silently.

**P2 — discoverability**

- Put the `? keys` hint on the settings title row, not only the footer.
- Link wizard steps to their settings section ("change this in :settings → AI").

**P2 — consistency**

- Unify the picker footers (history / resume / undo / palette) to the same
  legend shape used by the wizard and settings.
- One glyph vocabulary table in the README, matching section 2 here.

---

## 7. Where the code lives

| Concern | File |
|---------|------|
| Settings panel, model, keys, help | `src/settings/mod.rs` |
| Settings geometry (render + hit-test + focus) | `src/settings/layout.rs` |
| Settings sub-flows (SearXNG / fetch skin) | `src/settings/subflow.rs` |
| Wizard flow, screens, chrome, step bar | `src/wizard/mod.rs` (+ `welcome/llm/tools/review/done.rs`) |
| Shared setup logic (DC-050 parity) | `src/setup/{llm,searxng,fetch}.rs` |
| Palette entries (the command map) | `src/input/palette.rs` |
| Topbar + status strip | `src/hud/`, `src/app.rs` |

---

## 8. Task 075 / DC-064 — one row per thing, and no second map

The pass after DC-054, from ten reports in a hands-on session. The rule it
settles: **say what a thing's state is, once, where it is.** The section bar,
the `Set up …` rows beside the toggles, the wizard's Appearance step and the
`Open Terminal` row were all second copies of something the surface already
said (or could not change at all), so they are gone.

What a user can now do that they could not before:

| Report | Now |
|---|---|
| "`↓` goes to Base URL; the choice between endpoint/local/off is invisible" | Three focusable mode rows; `↓` walks them, `Enter` picks one and steps into its fields |
| "`:settings` cannot reach the fetched models" | Typing on the **Model** row opens and filters the picker; the hint says so |
| "`↑` marks *General* in a row I do not understand" | There is no bar; `↑`/`↓` walks rows (and the buttons), headings read `AI — off` |
| "Web search has on/off *and* set up" | One row: `←`/`→` is the switch, `Enter` is the way in (which can also turn it off) |
| "Open Terminal clutters; it cannot be changed" | A dim note in Tools, and nothing in the wizard |
| "Splash intro should not be in the wizard" | The wizard is Welcome → AI → Tools → Review |
| "OpenAI fields are shown while the AI is off" | Only the mode row is drawn — on the panel and on Review |

The screens below are captured from the real renderer at 100×30 by
`scripts/probe_wizard_settings_ia.py` (which also asserts them), with trailing
blank rows trimmed.

### Wizard — the AI step: the modes are rows

```
  Basher setup   › LLM                                       1 Welcome · 2 AI · 3 Tools · 4 Review
────────────────────────────────────────────────────────────────────────────────────────────────────
  How should Basher talk to a model?
  > (•) An OpenAI-compatible endpoint  your own server
    ( ) A local model                  Basher runs it for you
    ( ) No AI                          shell only
    Base URL                           [ https://api.openai.com/v1 ]
    API key                            [  ]
    Model                              [ gpt-4o ]
    Context size                       [  ]
      required — the compressor needs an accurate value
  Connection: — not checked yet

    Continue
────────────────────────────────────────────────────────────────────────────────────────────────────
  ↑/↓/Tab  field     ⏎  select · continue     Esc  back
```

### Wizard — the Tools step: one row per tool

```
  Basher setup   › Tools                                     1 Welcome · 2 AI · 3 Tools · 4 Review
────────────────────────────────────────────────────────────────────────────────────────────────────
    Web search        [ OFF ] not searching the web
    the AI answers from its own knowledge only

    Page fetching     [ OFF ] working from search snippets
    reads the pages the search finds

    ↑/↓ picks a row · ←/→ turns it on or off · Enter opens its setup

  Every option here can be changed later with  :settings

  ▸ Continue
────────────────────────────────────────────────────────────────────────────────────────────────────
  ↑/↓/Tab  row     ←/→  on/off     ⏎  set up / continue     Esc  back
```

### Wizard — Review: the active mode only

```
  Basher setup   › Review                                    1 Welcome · 2 AI · 3 Tools · 4 Review
────────────────────────────────────────────────────────────────────────────────────────────────────

    AI
      off — Basher runs as a plain terminal (no model, no network calls)
    Tools
      Web search: off
      Page fetching: off
    Saved to: /home/you/.config/basher/config.json

    Tools now
      Web search     off — the AI will not search the web
      Page fetching  off — the AI keeps to search snippets

  ▸ Save and launch
────────────────────────────────────────────────────────────────────────────────────────────────────
  ⏎  save & launch     Esc  back
```

### Settings — the assistant is off

```
  basher — settings

  AI — off
  > AI mode               [ OFF ]   off — ←/→ turns the assistant on

  Tools — 4 on
                          Open Terminal is always available to the AI (its shell tools need it)
    Web search            [ ON ]  Basher's own instance  Enter changes it                   [Test]
    Page fetching         [ ON ]  Basher's own fetcher  trafilatura · Enter changes it
    Journal               [ ON ]    audit log + file snapshots
    Notes                 [ ON ]    a notebook the AI keeps across sessions
    Memory cwd scoping    [ ON ]    recall memory only in the current directory

  Appearance — tokyo-night
    Theme                 tokyo-night  cool blue-grey dark
    Splash intro          [ OFF ]   the wordmark reveal at startup
    Startup banner        always  the wordmark above the first prompt
    Text width            100  0 = full width

  General — read-write
    Read-only             [ OFF ]   the AI answers, but never runs a command

                                                                                  [ Save ][ Cancel ]
  ←/→ on/off · Enter changes the kind · ↑/↓/Tab move · Esc cancel
```

Note what is *not* there: no section bar, no `Set up …` rows, no terminal row,
no endpoint/key/model rows while the assistant is off. The note row is the
terminal's single mention; `Tab`/`⇧Tab` is the next row, `/` searches rows.

### Settings — `←` on the AI row turns it on (endpoint)

```
  basher — settings                                                                    ● unsaved

  AI — endpoint
  > AI mode               [ ON ]  OpenAI-compatible  any OpenAI-compatible server
    Endpoint URL          https://api.openai.com/v1  the server's /v1 address               [Test]
    API key
    Model                 gpt-4o  type to filter · Enter writes one
    Context window        unset

  Tools — 2 on
                          Open Terminal is always available to the AI (its shell tools need it)
    Web search            [ OFF ]   the AI answers from its own knowledge                   [Test]
    Page fetching         [ OFF ]   reads the pages a search finds
    …
```

Typing on the **Model** row opens the picker and filters it (the list the
wizard could reach and the panel could not); `Enter` writes the highlighted
name; the row's `[Test]` chip re-checks the endpoint (advisory).

### Settings — `Enter` changes the kind (local)

```
  AI — local
  > AI mode               [ ON ]  Local (managed)  Basher runs it for you · Apple M2 (Metal)
    Local model           Qwen 3.5 9B Fable (IQ4_NL) (6.6 GB)  runtime missing · ~9.7 GB RAM · tools
    Context window        131072
```

(The probe runs with an isolated state directory, so the runtime reads
`missing` there; a machine that has downloaded the runtime says `runtime
ready`, and the model label carries the download size while the hint leads
with the runtime because a long model name must never clip the part that needs
an action.)

### Settings — `←` again turns it off, and the fields go with it

```
  AI — off
  > AI mode               [ OFF ]   off — ←/→ turns the assistant on
```

`Enter` on the AI row cycles the kind (endpoint ↔ local); `←`/`→` is the
switch. Both are how the owner asked for it: "man lätt kan stänga och sätta på
när man 'går in i' ett menyval" — from the row, and from inside the sub-flow,
whose own `Turn web search off` / `Don't fetch pages` entries are unchanged.

---

## 9. The one interaction grammar (DC-114)

Four passes tried to fix the wizard and the panel, and each **added** a path
rather than converging, so three grammars coexisted — the **form** model
(DC-039), the **list/menu** model (DC-064) and the wizard's **`Tab`-to-end**
(0.27.2). The same key did different things on different rows, and the same
choice had two keys. DC-114 settles it with one grammar, used by the wizard, the
panel and the sub-flows alike.

| Key | Does |
|---|---|
| `↑`/`↓`, `Tab`/`Shift+Tab` | Move focus between rows. Identical meaning; **no jump-to-end**. |
| `Home`/`End` | Jump to the first / last row. |
| `←`/`→` | Change the focused row's value (a toggle, a cycle). |
| `Enter` | Activate the focused row (edit, open, choose, save). |
| `Space` | Toggle an on/off row. |
| `Esc` | Back / close / cancel. |

Each row kind has exactly one action:

| Row | What the keys do |
|---|---|
| Choice (`(•)` / `( )`) | `↑`/`↓` move the highlight, `Enter` commits it. `←`/`→` does nothing. |
| Toggle (`[ ON ]`) | `←`/`→` or `Space` flips it. |
| Cycle (theme, language, approval policy) | `←`/`→` cycles the value. |
| Text field | `Enter` edits; arrows move the caret inside; `Enter` commits, `Esc` cancels. |
| Action (`Continue`, `Save`) | `Enter` presses it. |
| Tool row (Web search, Page fetching) | `←`/`→` flips the switch, `Enter` opens its setup. |

**A reachability test is advisory.** There is no `Ctrl+T`. The check runs as a
**debounced background probe** on commit (off-thread, cancellable, one in
flight, and it never sends the API key), its result is shown on the row, and you
can always save the address you typed; a failed check is a warning, not a wall.
The mouse `[Test]` chip is the manual re-check.

**The sub-flows are rows, not mini-apps.** In the panel, SearXNG and page-fetch
setup render as ordinary panel rows (the shared state machine, no overlay) and
take the same keys and row vocabulary; the bare `s`/`c` shortcuts become visible
action rows, and the hints come from the one legend rule. The wizard keeps its
guided screens for onboarding and uses the same grammar.

*The §8 screens are captured from the real renderer at 100×30 by
`scripts/probe_wizard_settings_ia.py`; the §5 mockups are the earlier DC-054
shapes. Both now carry the DC-114 legend (`↑`/`↓`/`Tab` move — no `Ctrl+T`).*
