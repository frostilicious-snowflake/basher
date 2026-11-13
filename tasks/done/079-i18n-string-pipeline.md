# 079 — i18n string pipeline: extractor, worklist, FTL generator/checker

- **Type**: chore (tooling)
- **Phase**: Phase 3 (supports cards 078/079+; not user-facing on its own)
- **MODEL**: main agent authors the scripts. `qwen-35b` may **classify** the
  worklist (drop non-UI) and `gemma4-31b`/`gemma4-26b` **translate** it — but
  the extraction itself is deterministic, never a model scan (see
  `plans/078-localization.md`, *String inventory & translation workflow*).
- **Origin**: follow-up to card 078. The plan's key simplification: once the
  code uses `t!(...)`, the **`en` catalogue is the complete string list by
  construction**, so "find all strings" shrinks to a deterministic extractor +
  a parity check — not an LLM fishing through `src/`.

## Description

Build the tooling that makes the localization string work complete, repeatable
and re-checkable, so no English literal is silently missed and `en`/`sv` can
never drift. Card 078's human/agent pass converts modules to `t!(...)`; this
card supplies the mechanical complement.

Three pieces:

1. **`scripts/i18n_extract.py`** — scan `src/**/*.rs` and emit a candidate
   worklist. A small hand-written Rust lexer (states: code, `//`, `/* */`,
   `"..."`, `r#"..."#`/`r"..."`, `'c'`) so raw strings, escapes and comments are
   handled; `#[cfg(test)]` modules are skipped. Each row carries enough context
   to translate correctly:
   `key`, `en`, `file`, `line`, `context` (nearest `fn`/module), `placeholders`
   (from `{}`/named args), `max_width` (if the call site has a width cap),
   `verdict`.
2. **`scripts/i18n_gen.py`** — turn an approved worklist into
   `locales/<lang>/<surface>.ftl`, and `--check` for drift. Checks: `en` and
   `sv` key sets are equal; each key's placeholder set is identical across
   locales; no unkeyed literal remains in the sliced modules.
3. **`docs/i18n-glossary.md`** — the terminology the translator must keep
   consistent (`shell`, `prompt`, `topbar`, `scrollback`, `read-only`, `memory`,
   `session`, `trust`, …).

Worklist format: **TSV** (machine round-trip is the point) plus a rendered
Markdown view for human/model review. Python 3 stdlib only, like
`scripts/tokens.py`.

## Architecture

- Follows the `scripts/` convention (`tokens.py`, `smoke_*.py`): plain Python,
  no third-party deps, no C.
- The **`en` FTL is the source of truth** for what exists; the worklist is the
  translation/review surface; the generator emits the FTL and the checker is
  the guard. This is deliberate — a free-form LLM scan is neither complete nor
  re-runnable, and cannot be diffed across sessions.
- The Rust-side parity test (card 078) and this `--check` overlap on purpose:
  the Rust test guards the shipped binary, the script guards the review flow.

## Requirements

1. Deterministic: identical input → byte-identical output; safe to re-run and
   diff (the whole point vs. an LLM scan).
2. Honest classification: nothing is dropped silently — a literal is either
   keyed or marked `skip:<reason>` (JSON key, shell command, test fixture,
   log/trace, model prompt, format fragment, …), so completeness is auditable.
3. `--check` fails on: a missing key in either locale, a placeholder-set
   mismatch, or an unkeyed UI literal in the sliced modules.
4. No new runtime dependency: the scripts are dev-side only and never ship in
   the binary.

## Implementation plan

1. Lexer + literal extraction (raw strings, escapes, comments, `cfg(test)`
   skip) with unit fixtures for each shape.
2. Context capture (nearest `fn`/module) and placeholder extraction.
3. Worklist writer/reader (TSV) + a Markdown render for review.
4. Generator (`--to-ftl`) grouped by surface, and `--check` (key/placeholder
   parity + unkeyed-literal scan over a module allowlist).
5. `docs/i18n-glossary.md`; wire `--check` into the card-078 DoD and a
   `scripts/`-list mention in the README dev section.

## Open questions

1. **Worklist format**: TSV only, or TSV + a committed Markdown view? (TSV is
   the machine artifact; the Markdown view is for the translation pass —
   recommended: generate the Markdown view, don't hand-maintain it.)
2. **Extractor → `syn`?** A regex/lexer pass is fine for a *reviewed* candidate
   list; a `syn`-based pass would be exact but needs a small Rust binary. Start
   with the lexer; upgrade only if false negatives bite.
3. **Scope of the unkeyed-literal scan**: per-module allowlist maintained by
   hand, or derived from "modules already converted in card 078"?

## Definition of done

- [x] Scripts written and run on the 078 slice (extractor + checker run across
  `src/**`; `--check` clean over the converted modules)
- [x] Extractor fixture tests — `scripts/i18n_selftest.py` covers the lexer
  states (raw string, escape, char literal, lifetime, line/block comment, `//`
  in a string), the `#[cfg(test)] mod` skip and the verdict rules
- [x] `--check` catches a missing key and a placeholder mismatch (negative cases
  in `i18n_selftest.py`, via the pure `i18n_check.parity_problems`)
- [x] CONVENTIONS.md rules respected (Python 3 stdlib only)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Task card moved to `tasks/done/`

## Outcome (2026-11-13)

Delivered as three stdlib-only scripts instead of the card's two, because the
"generator" (an `en` worklist → FTL emitter) turned out to be unnecessary: once
the modules call `t(...)`, the hand-authored `locales/en/*.ftl` **is** the
complete, ordered source of truth, so the pipeline is

- `scripts/i18n_extract.py` — the deterministic Rust string-literal lexer
  (`ui`/`maybe`/`skip` verdicts; `--all`/`--tsv`/`--md`);
- `scripts/i18n_check.py` — catalogue key + placeholder parity (`parity_problems`)
  and a leftover-copy scan (`--modules`, honouring an `i18n-exempt` marker on a
  literal's own line);
- `scripts/i18n_selftest.py` — the fixtures/negatives the card asked for.

`docs/i18n-glossary.md` carries the English→Swedish terminology and style rules
fed to the translator. The worklist TSV is generated, not committed (`data/` is
gitignored). The Rust-side parity test (card 078) and `--check` overlap on
purpose: the test guards the shipped binary, the script guards the review flow.

## References

- `plans/078-localization.md` (*String inventory & translation workflow*)
- `tasks/078-i18n-settings-wizard.md` (the slice this tooling serves)
- `scripts/tokens.py` (the stdlib-only, re-runnable script convention)
