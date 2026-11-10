# 059 — Settings panel parity with the wizard (page fetching and the missing rows)

- **Type**: feature / UX (gap fix)
- **Phase**: Phase 2 (after the current sprint; independent of 054-058)
- **Origin**: owner, 2026-11-10: "the settings page doesn't let me change all
  the things the wizard does. For example, there's no way to set up url
  fetching. Can you look over the settings page and see what's missing and
  propose a fix."
- **Status**: done — implemented (task 059). Every wizard-writable config value is now editable from `:settings`, including full page-fetching setup; the sub-flow router is panel-owned (`Subflow::{Searxng, Fetch}`) and the connection/pick logic moved to the shared `setup::llm` (and the fetch probe to `setup::fetch`). Tests and smokes green; DC-050 records the parity invariant.

## What the panel has today

`src/settings/mod.rs::SettingsPanel::model` (around lines 186–347) builds three
sections:

- **AI** — `Mode` (ON = `openai_compatible` / OFF = `disabled`), `Model`
  (text), `API key` (text), `Context limit` (text).
- **Tools** — `Open Terminal` (info only, "always on"), `Web search`
  (toggle + `[Test]` probe), `Journal` (toggle), `Set up SearXNG…`
  (action; the shared `setup::searxng` flow in `src/settings/subflow.rs`).
- **Behavior** — `Theme` (cycle, live preview), `Read-only` (toggle).

## Gaps versus the wizard

The wizard's capabilities, and what the panel cannot reach:

| Wizard capability | Where | Panel today |
|---|---|---|
| LLM endpoint (`llm.base_url`) | `src/wizard/llm.rs` `Field::BaseUrl` | **missing** — only `config.json` can change it |
| LLM connection test (`Ctrl+T`) | `Field::Continue` + test thread | **missing** |
| Model picker (`d`, fetches `/models`) | `wizard/llm.rs` `model_box` | **missing** — model is a blind text field |
| Context size | `Field::ContextSize` | present |
| API key | `Field::ApiKey` | present |
| Web search (connect/manage/off) | `setup::searxng` + wizard Tools | present via `Set up SearXNG…` (plus the inline `[Test]`) |
| **Page fetching** (`tools.fetch`: managed trafilatura or crawl4ai, with a real `POST /md` test) | `src/setup/fetch.rs` + `wizard/tools.rs` | **missing entirely** — the owner's complaint |
| Splash intro (`ui.splash`) | `wizard/prefs.rs` row 2 | **missing** |
| Theme (`ui.theme`) | `wizard/prefs.rs` row 1 | present |

Newer options that neither surface exposes (and should now live in the panel,
because the wizard should not have to grow for everything):

| Config | Field | Surface |
|---|---|---|
| `tools.notes.enabled` | notes on/off (task 054) | panel only (new row) |
| `tools.memory.same_cwd_only` | ghost-memory cwd scoping | panel only (new row) |
| `ui.text_width` | AI answer width (task 043) | panel only (new row) |

Also worth noting: `EditTarget::SearchUrl` and its commit/probe plumbing exist
(`settings/mod.rs:74–79, 604–648`) but **no row activates it** — the Web search
row toggles and pins a default URL, so the URL is only reachable through the
SearXNG sub-flow. Wiring it directly (or documenting the sub-flow as the only
path) is part of this card.

## Proposed design

### 1. Make the panel the one place for post-setup changes

The wizard stays the guided first-run path; every value it writes must be
editable from `:settings`. The panel already hot-reloads on Save and has the
one-model layout — extend it, do not build a second settings surface.

### 2. AI section

- Add an **Endpoint** row (text, `llm.base_url`) with the wizard's editing
  conventions and a normalizing commit.
- Add the **connection test** (`Ctrl+T` in edit/row context, or a `[Test]`
  button on the row) using the same background-thread + spinner +
  `✓ connected · N models · ms` / `✗ failed + reason` pattern as the wizard.
- Make the **Model** row a picker: `d` (or Enter on a value) opens the
  fetched model list when the endpoint answers, with the text field as the
  fallback (the wizard's `Combobox` behavior). Reuse `wizard/llm.rs`'s
  `ModelFetch`/`open_model_picker` logic by moving the shared part into a small
  module (`src/setup/llm.rs` or a `wizard` helper) so the two surfaces cannot
  drift.
- Keep `Mode` as the ON/OFF chip; `native` stays out until task 041 makes it
  real, and the card should say so in a hint.

### 3. Tools section

- Add the **Page fetching** rows, mirroring Web search:
  - a toggle/state row (`tools.fetch.enabled`; value: `off` ·
    `Basher's own fetcher` · the crawl4ai URL · `not installed`);
  - a `[Test]` button for a configured crawl4ai server that exercises the real
    `POST /md` contract (task 055's contract), not `/health`;
  - `Set up page fetching…` opening the **shared** `setup::fetch::FetchSetup`
    state machine (`src/setup/fetch.rs` — the wizard drives the same one).
- Reuse the wizard's host actions: the managed install
  (`sidecar::fetch::FetchPaths` + `ensure_installed`, on a worker thread with
  live progress) and the connect test. Prefer moving `spawn_fetch_test` out of
  `wizard/tools.rs` into `setup::fetch` so both hosts share it.
- Add **Notes** (`tools.notes.enabled`) and **Memory cwd scoping**
  (`tools.memory.same_cwd_only`) toggles with one-line hints.
- Optionally expose the **journal** caps (`retention_days`, `retention_bytes`,
  `max_snapshot_bytes`) as advanced rows or leave them file-only — see open
  questions. Do not expose `Open Terminal` as editable unless it is genuinely
  useful: the wizard says required/always-on, and a base URL is an expert
  escape hatch that could get its own row later.

### 4. Behavior section

- Add **Splash intro** (cycle: `first launch` → `always` → `never`), matching
  `wizard/prefs.rs`'s `splash_label`.
- Add **Text width** (text, `ui.text_width`; `0` shown as "full width"), with
  a short hint.
- Keep Theme and Read-only where they are.

### 5. Sub-flow architecture

`src/settings/subflow.rs` is SearXNG-specific today (`SearxngSetup`, its own
line model/layout/render). The fetch flow has its own state machine
(`setup::fetch::FetchSetup`) and the wizard has its own renderer. Before adding
the fetch sub-flow, make the panel own a small `Subflow` enum:

```rust
enum Subflow {
    Searxng(SearxngSetup),
    Fetch(FetchSetup),
}
```

with a shared "sub-flow owns the panel keys while open" contract (the panel's
existing `searxng.is_some()` guard generalizes to `subflow.is_some()`). The
line model can stay per-flow, or one `SubflowLine` model can be reused for both
if the fetch flow is shaped to it. The key property to keep: the state machine
stays in `setup::*` (shared with the wizard); the panel only skins and hosts
it.

## Requirements

1. `:settings` can edit every value the wizard writes: `llm.base_url`,
   `api_key`, `model` (with picker), `context_size`, `tools.searxng.*`,
   `tools.fetch.*`, `ui.theme`, `ui.splash`.
2. Page fetching is fully configurable from the panel: managed install with
   consent/progress, or a crawl4ai address + token with a real `POST /md`
   test, or off.
3. The LLM endpoint has a connection test and a model picker; a failed test
   never silently saves.
4. New rows: `tools.notes.enabled`, `tools.memory.same_cwd_only`,
   `ui.text_width`.
5. The fetch sub-flow reuses `setup::fetch` (no duplicated state machine) and
   the SearXNG sub-flow keeps working unchanged.
6. Save hot-reloads; Cancel discards; the sub-flows own the keyboard while
   open and close back to the row that opened them.
7. Narrow-width behavior stays sane: new labels/hints fit or truncate like the
   existing rows; the layout model remains the single source of truth.
8. Tests: layout/model tests for the new rows (labels, actions, values,
   toggles), edit/commit tests for Endpoint/Text width, sub-flow open/close
   tests for fetch, Save-writes-fetch-config test, and a settings E2E (stub
   server) proving the page-fetching row opens, the connect test runs, and the
   saved config reaches `tools.fetch`.
9. README's settings bullet and Configuration section updated; CHANGELOG
   `[Unreleased]`; small ADR (DC-0xx) only if the sub-flow routing or a new
   config surface is a decision worth recording.

## Implementation plan

1. Generalize the panel's sub-flow state to `Subflow::{Searxng, Fetch}` and
   route keys/render/hit-test through it (no behavior change for SearXNG; add
   tests).
2. Add the fetch sub-flow: build the lines from `FetchSetup`, host the install
   and test threads (prefer moving the wizard's `spawn_fetch_test` into
   `setup::fetch`).
3. Add the Tools rows: Page fetching toggle+state+`[Test]`+`Set up page
   fetching…`, Notes toggle, Memory toggle. Wire Save to the draft.
4. Add the AI **Endpoint** row, the connection test, and the model picker
   (share the wizard's fetch/pick logic).
5. Add Behavior **Splash** and **Text width**.
6. Wire `EditTarget::SearchUrl` to a direct URL edit row (or explicitly keep
   the sub-flow as the only path and delete the dead target — decide in the
   card).
7. Write the unit + E2E tests; run `cargo fmt`, `cargo test`, and the
   settings/wizard smokes; update docs/changelog.

## Open questions

1. **Scope of parity vs new**: expose `journal` retention caps and
   `open_terminal.base_url` too, or keep them file-only? (Recommendation:
   file-only for now; the panel should stay scannable.)
2. **Model picker reuse**: move the fetch/pick logic into a shared
   `setup::llm` helper (recommended, no drift) or duplicate the small threads
   in settings?
3. **Direct Web-search URL edit**: wire the existing `EditTarget::SearchUrl`
   to a row, or keep the sub-flow as the only path and remove the dead target?
4. **Page-fetching `[Test]`**: the wizard tests `POST /md`; expose the same
   button on the settings row (recommended) or only inside the sub-flow?
5. **Native mode**: leave the `Mode` chip ON/OFF until task 041 exists
   (recommended), or show a disabled "Local model (coming)" option for
   honesty?

## Definition of done

- [ ] Every wizard-written config value is editable in `:settings`
- [ ] Page fetching can be set up (managed or crawl4ai) and tested from the panel
- [ ] Endpoint test + model picker work and never silently save a bad endpoint
- [ ] Notes / Memory / Text width / Splash rows exist and Save them
- [ ] Fetch sub-flow reuses `setup::fetch`; SearXNG sub-flow unchanged
- [ ] Unit + E2E tests pass; docs/changelog updated
- [ ] Task card moved to `tasks/done/`

## References

- `src/settings/mod.rs` (`SettingsPanel::model`, `activate`, `EditTarget`,
  `start_search_probe`), `src/settings/layout.rs` (`RowAction`, `PanelModel`),
  `src/settings/subflow.rs` (SearXNG skin)
- `src/wizard/llm.rs` (endpoint, `Ctrl+T` test, model picker),
  `src/wizard/prefs.rs` (theme + splash), `src/wizard/tools.rs` (page-fetching
  host actions)
- `src/setup/searxng.rs` and `src/setup/fetch.rs` (the shared state machines)
- Task 055 (the page-fetching setup, and the real `POST /md` contract),
  task 054 (notes config), task 048 (themes), task 043 (`ui.text_width`)
- DC-026 (settings: single-page panel after first run), DC-035/DC-037 (web
  search optionality), DC-043 (page fetching)