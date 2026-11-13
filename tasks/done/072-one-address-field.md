# 072 — The setup connect screens take one address field

- **Type**: refactor (owner-requested UX change)
- **Phase**: Phase 4
- **MODEL**: glm-cloud
- **Origin**: owner report (2026-11-13): "På vissa settings så finns
  ip/adress i ett fält och port i ett annat fält. Kolla igenom allt (AI,
  searxng, etc, etc). Det ska bara vara ett fält med adress. Antingen
  skriver man något i stil med http://192.0.2.1:3000/v1 ELLER
  https://openrouter.ai/api/v1. Jag TROR att detta är HELT korrekt i
  openai-kompatibel settingen - så ändra inget som redan funkar. Men kolla
  om det stämmer för andra grejer (som searxng och crawl4ai). I de fallen
  ska det bara vara en adress, ingen /search eller /md ändelse."

## Description

An audit of every endpoint setting found exactly two surfaces that split
the target into an address field and a port field: the SearXNG connect
screen (`src/setup/searxng.rs`) and the page-fetching/crawl4ai connect
screen (`src/setup/fetch.rs`). The OpenAI-compatible `llm.base_url` and
the `:settings` text rows for `tools.searxng.base_url` /
`tools.fetch.base_url` were already single full-URL fields — untouched.

The two setup sub-flows collapse to ONE address field. The stored config
shape does not change (`tools.searxng.base_url` /
`tools.fetch.base_url` were already full URLs): a UI/state refactor only,
no config migration.

Acceptance criteria:

- One `Address` field per connect screen (the page-fetching screen keeps
  its `API key` field — a token-protected deployment needs it).
- The helper behind the field trims, defaults a missing scheme to
  `http://`, drops trailing `/` characters, strips a pasted internal
  endpoint suffix (`/search` for SearXNG, `/md` for page fetching), keeps
  an explicit port, `https`, and a path prefix, and yields empty/`None`
  for empty or scheme-only input.
- `compose_url`/`split_url` are gone; the port digit filters are gone.
- Copy loses the endpoint jargon ("tests /md", "through /md").

## Architecture

- `src/setup/searxng.rs` — `base_url(&str) -> Option<String>` replaces
  `compose_url`/`split_url`; `SetupPhase::Connect` loses `port` and
  `focus`; `ConnectField` deleted; prefills and the stale-test comparison
  go through `base_url`.
- `src/setup/fetch.rs` — `base_url(&str) -> String` (the module's `""`
  convention); `Field` becomes `Address` + `Token`; `Phase::Connect`
  loses `port`; `default_connect()` seeds one full address.
- `src/settings/mod.rs`, `src/settings/subflow.rs` — the panel skin: one
  field row, field-index mapping, key handler, fixtures.
- `src/wizard/tools.rs` — the wizard skin: one address row (plus the API
  key row), digit filter removed, rows re-keyed.
- DC-050 (one behaviour engine, many skins — both hosts change together),
  DC-054 (copy rules), new DC-061.

## Requirements

1. Both `base_url` helpers follow the six rules (trim, scheme default,
   trailing `/`, suffix strip, port/https/path preserved, scheme-only →
   empty).
2. Every call site and test updated; no `Port` field or digit filter
   anywhere in the setup paths.
3. The suffix strip never mangles a host named like the suffix
   (`http://search`, `http://md`).
4. Configuration parity (DC-050) still holds: nothing the wizard sets
   lost its `:settings` row — the row was already the single field.

## Implementation plan

1. Replace `compose_url`/`split_url` with `base_url` in both setup
   modules; drop `port`/`focus` from the connect phases.
2. Update the panel and wizard skins (rows, key handlers, hit-tests,
   hints, fixtures).
3. De-jargon the copy; re-key the smoke scripts' typing sequences.
4. Docs: CHANGELOG entry, DC-061, task card.
5. Verify: unit tests, fmt, release build, four pyte harnesses.

## Open questions

- None — the owner's message fixed the rule and the scope ("ändra inget
  som redan funkar").

## Definition of done

- [x] Code written and run (smoke tests verified)
- [x] All affected tests pass (`cargo fmt --check` clean)
- [x] CONVENTIONS.md rules respected (no unwrap/expect in production
      paths, configuration parity, English everywhere)
- [x] ADR written (DC-061)
- [x] Task card moved to `tasks/done/`

## Verification

- `cargo test`: 1197 passed, 0 failed, 2 ignored (baseline 1194; the
  compose/split round-trip tests were replaced by 6 new `base_url` tests
  across the two modules: scheme default, https + path prefix kept,
  trailing slash, `/search` and `/md` stripped, port kept, empty and
  scheme-only, plus the suffix-named-host guard and a two-field walk).
- `cargo fmt --check`: clean. `cargo build --release`: clean.
- `scripts/smoke_wizard_fetch.py`: 11/11 — the connect screen shows
  Address / API key and no Port row, prefills
  `http://localhost:11235` as one field, and the full-URL + token flow
  saves `tools.fetch` with the token.
- `scripts/smoke_wizard_searxng.py`: 14/14.
- `scripts/smoke_settings_parity.py`: 13/13 — the panel sub-flow types
  one full URL and the real `POST /md` test passes.
- `scripts/probe_subflow_layout.py`: 4/4 — the connect screen keeps
  Address + API key with the Port row gone and plain copy.
- The address field accepts `http://localhost:8888/` (trailing slash)
  and `localhost:8888` (no scheme) — pinned by unit tests in both
  modules.

**Completed 2026-11-13.**

## Review follow-up (2026-11-13)

The rule ("no `/search` or `/md` in what the user sees") was not yet applied
to the *diagnostics*: the probe messages in both setup modules named the
endpoint they hit (`nothing is listening at http://box:8888/search`,
`http://box:11235/md rejected the token`), and the `:settings` Page-fetching
row's in-flight line printed `testing <url> /md …`. All of them now name the
address the user typed (`http://box:8888`, `http://box:11235`), matching the
wizard's line. The 404 message also stopped saying "has no /md endpoint" and
now says it is not a crawl4ai server. `cargo test` 1197, fmt clean, release
build clean, and the same four pyte harnesses stay green (11/11, 14/14, 13/13,
4/4).
