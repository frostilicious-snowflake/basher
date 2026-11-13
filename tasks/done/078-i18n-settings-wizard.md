# 078 — Localization: infrastructure + the settings panel and the wizard (en + sv)

- **Type**: feature
- **Phase**: Phase 3 (product surface; no new subsystem is deferred)
- **MODEL**: main agent for the Rust seam + wiring; the string
  extraction/translation pass is delegated to the cheap local models
  (`qwen-35b` to inventory, `gemma4-31b`/`gemma4-26b` to translate — see
  `plans/078-localization.md`, *String inventory & translation workflow*).
- **Origin**: owner request (2026-11-13): "add an option under settings for
  changing languages… initially support Swedish (alongside English)". Decisions
  captured in `plans/078-localization.md`.

## Description

Add runtime localization to Basher: Fluent (`.ftl`) catalogues embedded at
compile time, `en` (current) + `sv` (new), a **Language** row in `:settings`,
and full localization of the **settings panel** and the **onboarding wizard**
(the first slice). `ui.language` defaults to `auto` (system locale via
`sys-locale`), so a Swedish machine onboards in Swedish with no prompt; the
wizard deliberately has **no** language row — language is changed only from
`:settings`, applied on Save.

Acceptance criteria:

1. `ui.language` exists (`auto`/`en`/`sv`, default `auto`, tolerant
   deserialize), is documented in the README config block, and is reachable
   from `:settings` (configuration parity, DC-050).
2. A **Language** row in the Appearance section cycles `Auto` / `English` /
   `Svenska`; Save applies it (the whole UI repaints in the new language, no
   restart); Cancel leaves it unchanged (no live preview — the theme's
   Cancel-doesn't-roll-back bug is **not** replicated).
3. Every user-facing string in the settings panel, the wizard, and the shared
   SearXNG/page-fetching setup flows is served from FTL (`en` + `sv`); no
   hardcoded English copy remains in those modules.
4. English is a complete fallback: a missing `sv` key renders English, never
   the raw key and never a panic.
5. The splash/banner **tagline and pitch** are localized; the wordmark art
   stays `BASHER`; `clap --help` stays English.
6. The panel renders in `sv` without label/value overlap (`value_x` derived, not
   the hardcoded `26`).
7. The static-musl artifact is unchanged (catalogues are compile-time embedded;
   no runtime asset files).

## Architecture

See `plans/078-localization.md` for the full design and the crate rationale.
Key files:

- **New `src/i18n.rs`** — the seam, modelled on `src/theme.rs`: `set_by_name`,
  `current`, `name`, `t(key)`, `ta(key, args)`; the current locale in an atomic;
  `auto` → `sys-locale`; misses return the key. `mod i18n;` in `main.rs`.
- **New `locales/`** — `core.ftl`, `en/{settings,wizard}.ftl`,
  `sv/{settings,wizard}.ftl`; loaded by `fluent-templates::static_loader!`
  (compile time). English is `fallback_language`.
- `src/config/mod.rs` — `UiConfig::language` + tolerant deserializer.
- `src/settings/mod.rs`, `layout.rs` — the Language row, FTL everywhere in
  `model()`, dynamic `value_x`.
- `src/wizard/{mod,welcome,llm,tools,review,done}.rs` — FTL copy;
  `title()`/`STEP_LABELS` become `String`.
- `src/setup/{searxng,fetch}.rs`, `src/settings/subflow.rs` — shared copy.
- `src/main.rs` (~119), `src/app.rs` (`apply_config`, ~4207) — init + hot-apply.
- `Cargo.toml` — add `fluent-templates`, `sys-locale`, `unic-langid`.

## Requirements

1. Pure-Rust dependencies only — the static musl artifact (DC-034) must still
   build (`cargo build --release`); no C link (this rules gettext out).
2. No `.unwrap()`/`.expect()` in the i18n path (CONVENTIONS); a missing
   key/arg degrades to the key/English.
3. Single source of truth for the current locale; safe from any thread
   (explicit `LangId` lookups, no thread-local state).
4. Language change is a Save-time effect via `apply_config`, exactly like a
   theme change but without live preview.
5. Tests pin the locale to English so existing English-string assertions
   (`hud/mod.rs:443`, `settings/layout.rs:428`, `agent/prompt.rs:225`) stay
   valid; add key-parity and placeholder-parity tests.
6. `cargo fmt --check` clean; the smoke harnesses for the touched surfaces run.

## Implementation plan

1. **Seam + deps**: add `fluent-templates`, `sys-locale`, `unic-langid`;
   `src/i18n.rs` (atomic current locale, `static_loader!`, `t`/`ta`), a
   `#[cfg(test)]` English default; `mod i18n;` + init in `main.rs`.
2. **Config**: `ui.language` + deserializer + a round-trip and a
   legacy/unknown-value test (the `de_splash` pattern).
3. **Wiring**: call `i18n::set_by_name` in `apply_config`; add the
   `RowAction::CycleLanguage` row in the Appearance section (draft-only; Save
   applies).
4. **Settings panel copy**: convert `model()`, `footer_hint`, `section_state`,
   the `?` help, the derived enum values, and `theme` descriptions to FTL;
   author `en/settings.ftl`.
5. **Wizard copy**: convert every screen + header/footer/step labels + the
   Welcome pitch to FTL; `title()`/`STEP_LABELS` → `String`; author
   `en/wizard.ftl`.
6. **Shared setup flows**: convert `setup::{searxng,fetch}` + `subflow` copy.
7. **Layout**: derive `value_x`; add the `sv` no-overlap test.
8. **Catalogue**: run the extraction/translation workflow (cheap local models +
   glossary) to produce `sv/*.ftl`; run key/placeholder parity.
9. **Docs**: add DC-066 (see the plan), update the README config block +
   the Configuration/Settings sections, append the CHANGELOG `[Unreleased]`
   entry, move this card to `tasks/done/`.

## Open questions

1. **`auto` when the system locale is neither `en` nor `sv`** (e.g. `de`):
   fall back to `en` (recommended) — confirm there is no "nearest" negotiation
   wanted yet.
2. **Where the glossary lives**: a checked-in `docs/i18n-glossary.md` fed to
   the translator (recommended) vs. comments inside the FTL.
3. **Plural/`select` keys**: a handful of strings ("N found", "N on") need
   Fluent `select` rather than a flat value — confirm the marketing-perfect
   Swedish plural handling is wanted now or deferred to the sv pass.

## Definition of done

- [x] Code written and run — the touched harnesses pass (`smoke_settings_parity`
  15/15, `smoke_splash` 9/9, `smoke_wizard_searxng` 14/14, `smoke_wizard_fetch`
  11/11); the **Language** row is `:settings` → Appearance, applied on Save
- [x] All affected tests pass; key/placeholder parity + `sv` layout tests added
  (`cargo test` 1230 passed / 0 failed / 3 ignored; `scripts/i18n_check.py`
  reports `2 locales, 451 keys, placeholders match`)
- [x] `cargo fmt --check` clean; static release build still succeeds
- [x] CONVENTIONS.md rules respected (no unwrap; configuration parity DC-050)
- [x] New config option reachable from `:settings`
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-066)
- [x] Task card moved to `tasks/done/`

## Outcome (2026-11-13)

Shipped as planned, with four deltas worth recording:

1. **`unic-langid` dropped** — `fluent-templates` re-exports `langid!` /
   `LanguageIdentifier`, so only `fluent-templates` + `sys-locale` were added.
2. **The shared setup flows and the splash tagline joined the slice** (the card
   scoped 078 to the panel + wizard): `src/setup/{searxng,fetch}.rs`, the
   searxng/fetch sidecar progress lines and `src/splash/mod.rs` all route
   through `locales/{en,sv}/{setup,splash}.ftl`, because the panel's sub-flows
   render that copy (DC-050).
3. **`value_x` is derived, not fixed** (`settings::layout::value_column_x`); a
   test parses the shipped `sv` catalogue and proves the longest Swedish label
   ("Minnesomfång för cwd", 20 cells) clears its value column.
4. **Model-facing text stays English by design** — the `web_search` fix hint,
   `fetch_url` tool output, `AppError` diagnostics and `basher.log`, each marked
   `// i18n-exempt` where a reader might expect otherwise. `clap --help` and the
   wordmark remain English.

`cargo fmt --check` clean; `scripts/i18n_check.py` reports the catalogues in
parity; the static artifact is unchanged (compile-time-embedded catalogues).

## References

- `plans/078-localization.md` (design, crate comparison, phasing, workflow)
- `DECISIONS.md` DC-034, DC-050, DC-007, DC-025, DC-026
- `src/theme.rs` (seam pattern), `src/config/mod.rs` (`UiConfig`, `de_splash`),
  `src/settings/{mod,layout}.rs`, `src/wizard/{mod,welcome}.rs`,
  `src/setup/{searxng,fetch}.rs`, `src/brand.rs`
