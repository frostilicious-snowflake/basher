# Basher — UI/UX overview

A whole-interface map, the conventions every surface follows, and the concrete
navigation/copy/overview improvements made in this pass (settings + wizard).

Status: current as of the settings/wizard UX pass (task 065, DC-054).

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
| 14 | **Setup wizard** | first launch / `basher --wizard` | 5 steps: Welcome → AI → Tools → Appearance → Review (+ Done). |
| 15 | **Settings panel** | `:settings` / topbar `Settings` / `Alt+S` | The permanent control surface; must cover everything the wizard sets (DC-050). |
| 16 | **Splash** | every launch by default (`ui.splash`) | Wordmark + wipe. |
| 17 | **Service sub-flows** | wizard Tools step / `:settings` rows | SearXNG and page-fetching detect · connect · install machines. |

The **wizard** is onboarding (shown once); the **settings panel** is the
permanent surface. The hard rule (DC-050) is one-way: *anything the wizard can
set must also be settable in settings*, and both edit the same config fields
through the same shared helpers (`setup::llm`, `setup::searxng`, `setup::fetch`).

---

## 2. Cross-cutting conventions

**Keys**

| Key | Meaning everywhere |
|-----|--------------------|
| `↑/↓` or `Tab`/`Shift+Tab` | Move focus (rows; in settings `Tab` = next section) |
| `←/→` | Change the focused value (toggles, cycles, pickers) |
| `Enter` | Activate: edit a field, open a sub-flow, advance a step, save |
| `Esc` | Back / close / cancel (settings: *nothing is saved*) |
| `Ctrl+Q` | Quit (in app mode it is the app's key) |
| `Ctrl+C` | Abort/cancel the current modal |

**Chrome**

- Row 0 of a modal is a header; the last row is a footer legend. The wizard's
  header carries a numbered step bar; the settings panel's header carries the
  unsaved marker and a section bar.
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
  and values/hints take the rest. The section bar degrades by dropping states.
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

## 4. What changed in this pass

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
↑/↓ move · Enter edit · d pick model · Ctrl+T test · Tab next section · Esc = cancel (nothing saved)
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
↑/↓ move · ←/→ change · Enter edit · Tab section · 1..4 jump · / search · ? keys · Esc cancel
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
                          ┌────────────────────────────────────────────┐
                          │ basher — settings · keys                   │
                          │ ↑ / ↓       move between rows              │
                          │ Tab / ⇧Tab  next / previous section        │
                          │ 1 .. 4      jump straight to a section     │
                          │ ← / →       change the focused value       │
                          │ Enter       edit a field, open a setup, or save │
                          │ /           search the rows                │
                          │ d           pick a model (on the Model row)│
                          │ Ctrl+T      test the endpoint              │
                          │ Ctrl+S      save the draft                 │
                          │ Esc         cancel — nothing is saved      │
                          │ any key closes                             │
                          └────────────────────────────────────────────┘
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
↑/↓ field · ←/→ change · Ctrl+T test · ⏎ continue · Esc back        Ctrl+← / Ctrl+→ step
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
| Settings panel, model, keys, help, section bar | `src/settings/mod.rs` |
| Settings geometry (render + hit-test + focus) | `src/settings/layout.rs` |
| Settings sub-flows (SearXNG / fetch skin) | `src/settings/subflow.rs` |
| Wizard flow, screens, chrome, step bar | `src/wizard/mod.rs` (+ `welcome/llm/tools/prefs/review/done.rs`) |
| Shared setup logic (DC-050 parity) | `src/setup/{llm,searxng,fetch}.rs` |
| Palette entries (the command map) | `src/input/palette.rs` |
| Topbar + status strip | `src/hud/`, `src/app.rs` |
