# Plan: 078 — Localization (Fluent), settings panel + wizard first

- **Cards**: `078` (this slice: the i18n infrastructure, the settings panel and
  the onboarding wizard, in `en` + `sv`). Later phases (chrome, notices,
  approvals, errors) get their own cards — see *Phasing* below.
- **Owner's decisions (2026-11-13)**:
  - Engine: **Project Fluent** (`.ftl`), embedded at compile time via
    **`fluent-templates`** behind one `src/i18n.rs` seam modeled on `theme.rs`.
    Not `i18n-embed`, not `fluent-i18n` — see the table below.
  - First slice = **settings panel + onboarding wizard, fully**, for `en` + `sv`.
  - **Language is changed from `:settings` only.** The wizard gets **no**
    language row; it follows `ui.language`, which is `auto` by default — so a
    Swedish-locale machine onboards in Swedish without a choice.
  - `ui.language` default **`auto`**, resolved from the system locale.
  - FTL layout: a shared `core.ftl` + per-surface files, per locale.
  - The splash/wizard tagline and pitch localize in this slice; `clap --help`
    stays English.
  - Tests pin the locale to English; a **key-parity** test guards the catalogues.

## Why Fluent via `fluent-templates`

Basher is a single self-contained static-musl binary (DC-034), hot-reloads
config without restart (`app.rs::apply_config`), is multi-threaded (agent,
ghost, probe, journal threads), and holds ~1,000 user-facing strings. Those
facts decide the crate:

| Crate | Format | Embed | Runtime switch | Threads | musl-clean | Key safety |
|---|---|---|---|---|---|---|
| **`fluent-templates`** (chosen) | Fluent | `static_loader!` (compile time) | pass a `LangId` you own | explicit, no globals | ✅ | ❌ |
| `fluent-i18n` | Fluent | `i18n!` (compile time) | `set_locale()` — **thread-local** | needs per-thread set | ✅ | ❌ |
| `i18n-embed` + `-fl` | Fluent | rust-embed | loader swap | shared loader | ✅ | ✅ `fl!()` |
| `rust-i18n` | YAML/TOML | compile time | global `set_locale()` | ✅ | ✅ | ❌ |
| gettext | PO/MO | — | — | — | ❌ links libintl | ❌ |

- **Fluent, not gettext/rust-i18n**: FTL gives real plural/`select`/gender logic
  and translator-friendly files; Swedish needs plurals and long compounds.
  gettext links `libintl`, which breaks the static musl artifact.
- **Compile-time embedding is mandatory** (no runtime asset folder ships), so
  `i18n-embed`'s headline feature (filesystem hot-reload) is irrelevant here;
  its only real draw is the `fl!()` compile-time key check, not worth the
  scaffolding (`i18n.toml`, `rust-embed`, a loader) for this slice.
- **`fluent-templates` wins on thread-safety**: it takes an explicit `LangId` at
  every lookup, so we store the current language once (an atomic, exactly like
  `theme`'s index) and every thread agrees. `fluent-i18n`'s `set_locale` is
  thread-local — strings produced on the agent/journal threads would silently
  fall back. `fluent-templates` is also the mature core both wrappers build on
  (`fluent-i18n` is a 375-line wrapper; `i18n-embed` re-exports the same engine).

## Architecture

### Config (`src/config/mod.rs`, `UiConfig`)

Add `pub language: String`, values `"auto" | "en" | "sv"`, default `"auto"`,
with a tolerant deserializer (unknown/garbage → `"auto"`), in the same style as
`de_splash`. Serialized under `ui.language`; documented in the README config
block. No `BannerMode`-style enum — a plain string keeps a future locale a
data-only addition (`en`/`sv` today, more later without a code change).

### The seam (`src/i18n.rs`, new — the one new module)

Modelled on `src/theme.rs` (a process-wide current value + accessors):

```rust
i18n::set_by_name(&config.ui.language); // "auto" → sys-locale, else "en"/"sv"
let label = i18n::t("settings.appearance.theme");        // no args
let line  = i18n::ta("settings.ai.port", &[("port", port.into())]); // args
```

- Current locale held in an atomic (or `OnceLock<RwLock<LangId>>`); `t`/`ta`
  read it and call the static loader's `lookup` / `lookup_with_args`.
- `i18n::current()` / `i18n::name()` for the settings row value and the README.
- A miss returns the **key text**, never a panic (CONVENTIONS: no `unwrap`).
- `"auto"` resolves through **`sys-locale`** (new dep; correct on Linux via
  `LC_ALL`/`LANG`, and on macOS/Windows where `brand.rs`'s manual sniffing is
  not). Falls back to `en` when the system locale is not `sv`/`en`.

### Catalogue layout

```
locales/core.ftl          # shared: app name, yes/no, "on"/"off", units
locales/en/settings.ftl   # the settings panel
locales/en/wizard.ftl     # the onboarding wizard
locales/sv/settings.ftl
locales/sv/wizard.ftl
```

`fluent-templates::static_loader!` collects these at **compile time** — the
static-musl artifact is unchanged, and there is no runtime file to ship.
Keys are namespaced, kebab-case: `settings.appearance.theme`,
`wizard.welcome.pitch`, `wizard.step.review`.

### Fallback guarantee

`fallback_language = "en"`, and to make a *missing key inside an existing
locale* fall back to English (not render the key), the loader's `customise`
hook appends the English `core.ftl` as a fallback resource to every bundle.
Verify at implementation time whether the StaticLoader already wires per-locale
fallback; if it does, the `customise` append is belt-and-braces.

### Init + apply

- `main.rs`, next to `theme::set_by_name` (line ~119): `i18n::set_by_name(&config.ui.language)`.
- `app.rs::apply_config` (line ~4207), next to the theme line: same call — a
  saved language change repaints on the next frame, no restart.

## Apply semantics (the one real design choice)

**Language is not live-previewed.** The settings row edits the *draft*; a
`● unsaved` marker shows the difference; **Save** applies it via `apply_config`
(the whole UI repaints in the new language); **Cancel** leaves it untouched.

This is deliberately not the theme's behaviour. The theme live-previews
(`settings/mod.rs` calls `theme::set_by_name` on every `←/→`) but **Cancel does
not roll it back** (`app.rs:4190` just drops the draft) — a latent
inconsistency. Flipping the whole UI language on an arrow key is also far more
jarring than a palette swap, and the panel being in the old language until Save
is honest. (The theme Cancel bug is noted here but **not** fixed in this card.)

## Surfaces in this slice

### Settings panel (`src/settings/mod.rs`, `subflow.rs`)

- A **Language** row in the **Appearance** section, `RowAction::CycleLanguage`,
  value `Auto` / `English` / `Svenska`.
- Every label, hint, footer legend (the per-row `footer_hint`), the `?` help
  overlay, the section titles + `section_state` words (`"2 on"`), and every
  `SettingsRow::value`/`hint` built in `model()` move from literals to FTL keys.
- Derived values that are currently literals: `mode_label`
  (`"OpenAI-compatible"`, `"Local (managed)"`, `"Off"`), `mode_hint`,
  `search_value` (`"Basher's own instance"`), fetch values, banner labels.
- `crate::theme::current().description` (`theme.rs`, `&'static str`) becomes a
  localized description looked up by theme name.

### Wizard (`src/wizard/*`)

- Every screen's copy, the shared `draw_header`/`draw_footer` legends, the
  `continue_row` labels, the `Screen::title()` and `STEP_LABELS`.
- `Screen::title()`/`STEP_LABELS` change from `&'static str` to localized
  `String` (mechanical signature churn; `step()` stays numeric).
- `welcome.rs`: the pitch, the bullet lines, the "about a minute…" line.
- No language row (owner's decision) — the wizard renders in `ui.language`.

### Shared setup flows (`src/setup/searxng.rs`, `src/setup/fetch.rs`)

These state machines are driven by **both** the wizard and the settings panel
(re-skinned in `settings/subflow.rs`), so localizing them once covers both
surfaces — this is why they belong in this slice, not the chrome phase.

### Brand (`src/brand.rs`, splash)

The tagline/pitch strings localize. The wordmark art itself stays ASCII
`BASHER`. `unicode_ok()` (the UTF-8 locale gate) is separate from the FTL
locale and is unchanged.

## Layout width (must not regress)

`settings/layout.rs` hardcodes `value_x: 26`, sized to the longest **English**
label ("Set up page fetching…", 21 cells). Swedish labels are longer and can
collide with the value column. Fix in this card: derive `value_x` from the
longest label of the active catalogue (or add a per-locale floor), and clamp
rather than overwrite. A unit test renders the panel in `sv` and asserts no
label/value overlap.

## Tests

- **Pin the locale to English in `#[cfg(test)]`** (a test-only default in
  `i18n`), so the existing English-string assertions
  (`hud/mod.rs:443`, `settings/layout.rs:428`, `agent/prompt.rs:225`, the
  wizard step-label tests) keep passing without being rewritten per locale.
- **Key-parity test**: every `en` key exists in `sv` and vice-versa (parse both
  FTL files; assert the identifier sets are equal). Guards the catalogue.
- **Placeholder-parity test**: for each key carrying `{ $name }` args, `en` and
  `sv` declare the same argument names (a translator must not drop or add one).
- **Layout test in `sv`** (above).
- Cross-locale behaviour is otherwise covered by the existing PTY smoke
  harnesses, which should run with `ui.language` set explicitly (a new smoke
  assertion: `:settings` → Language → Svenska → Save → the panel reopens in
  Swedish).

## String inventory & translation workflow (proposed; to confirm)

The repo holds ~9,400 quoted literals, of which only a minority are
user-facing UI copy (the rest are JSON keys, shell commands, test fixtures,
log/trace lines, model prompts, and FTL-free data). Finding and translating
them is **two different jobs**:

1. **Extraction is deterministic, not a model task.** A script (regex over
   `src/`, or `syn`-based) produces a candidate table — `key, en, file:line,
   context, placeholders, max_width` — that is *complete and repeatable*. An
   LLM scanning the tree will miss literals and cannot be re-run for parity.
2. **Classification + key assignment** can be model-assisted (drop JSON keys,
   shell strings, tests, prompts; propose FTL keys), reviewed against the
   deterministic list.
3. **Translation** is where a cheap expert model fits well — see the strategy
   note in the session; the 078 work feeds it a controlled table + a
   **glossary** (shell, prompt, scrollback, topbar, read-only, memory, …) so
   terminology stays consistent, plus width hints.
4. A generator/checker emits the `.ftl` from the table and runs the
   key/placeholder parity checks, so the `.ftl` and the table cannot drift.

Markdown is fine as the *review* surface; a machine-readable column set (TSV or
a Markdown table with fixed columns) is what the tooling round-trips.

## Phasing (as built)

- **078 (this card)**: infra + settings panel + wizard + shared setup flows +
  splash tagline.
- **079**: the string pipeline (extractor, checker, glossary) — not a surface
  conversion; the extractor was built first so the `en` catalogue is the
  complete worklist.
- **080**: chrome — topbar segments + the command palette (`F1`). Done.
- **081**: notices, `:`-built-in output, approval prompts (`allow? …`),
  error/notice text, `:undo`/`:memory`/`:notes` listings, and the remaining
  overlays (`:undo`, `:sessions`, `:resume`).

Deliberately **never** localized: the shell-output needles the router matches
(`command not found` is shell text, not ours), LLM system prompts and tool
schemas (English for model quality; a `reply in <locale>` directive is a
separate idea), trace/`basher.log` lines, JSON keys, and shell command strings.
`clap --help` stays English this pass.

## Proposed ADR (DC-066)

> **DC-066 — Localization: Fluent catalogues, compile-time embed, one locale
> seam.** Basher's UI copy is localized with Project Fluent (`.ftl`) embedded at
> compile time via `fluent-templates::static_loader!` behind a single
> `src/i18n.rs` seam (a process-wide current locale + `t`/`ta`), modelled on
> `theme.rs`. English is the fallback language. `ui.language` (`auto`/`en`/`sv`)
> is changed from `:settings` only and applied on Save via `apply_config`;
> `auto` resolves through `sys-locale`. English remains the language of all
> source, comments, FTL keys and dev artifacts — DC-007 governs *development*
> language and is explicitly **not** a constraint on user-facing translations.
> Alternatives (gettext, `rust-i18n`, `fluent-i18n`, `i18n-embed`) and why they
> lose are recorded in `plans/done/078-localization.md`.

(Write DC-066 when this slice lands — `DECISIONS.md` is not touched by the
planning commit.)

## Risks

- **Signature churn**: any `-> &'static str` UI string (wizard `title()`,
  `STEP_LABELS`, theme `description`) must become an owned `String`.
- **Layout**: `value_x: 26` vs. longer Swedish labels (addressed above).
- **Test churn**: contained by the test-only English default; without it,
  dozens of assertions break per locale.
- **Placeholder drift**: FTL `{ $x }` replaces `format!`; translators must not
  touch arg names (guard test above).
- **Scope creep**: the panel + wizard is ~600 string literals; treat it as the
  real workload, not an afterthought. Incremental commits per screen.
- **Background threads**: no per-thread state, by design (explicit `LangId`).

## References

- `DECISIONS.md` DC-034 (self-contained binary), DC-050 (settings/wizard
  parity — the Language row lands in both surfaces' parity story), DC-007
  (English in development), DC-025 (portability — `sys-locale` is the right
  seam), DC-026 (the panel layout model).
- `src/theme.rs` (the seam pattern to copy), `src/settings/mod.rs` +
  `layout.rs`, `src/wizard/mod.rs` + `welcome.rs`, `src/setup/{searxng,fetch}.rs`,
  `src/config/mod.rs` (`UiConfig`, `de_splash` as the tolerant-deserialize
  model), `src/brand.rs`.
