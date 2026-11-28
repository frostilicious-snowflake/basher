# 163 — A choice row has one selector (no `←`/`→` on a choice group)

- **Type**: bugfix (navigation consistency) — applies **DC-114**; second card of
  **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish (the DC-039/DC-054/DC-064/DC-082
  family).
- **Severity**: `S3` — the mode radios and the local-model list each had two
  keys for one choice (`←`/`→` cycled, `↑`/`↓` + `Enter` picked), so the cursor
  and the selection could disagree.

## Description

DC-114 settles the grammar: a **choice group** is drawn as rows for
discoverability, but has **one selector** — `↑`/`↓` move the highlight and
`Enter` commits it. `←`/`→` is *not* a second selector for the same choice.

The wizard's AI screen carried two such double-selectors:

- the **mode radios** (`Field::ModeEndpoint`/`ModeLocal`/`ModeOff`): `←`/`→`
  called `cycle_mode` and `Enter` called `select_mode`;
- the **local-model list** (`Field::LocalModel`): `←`/`→` called
  `cycle_local_model` and `Enter` picked the model under the cursor.

This card removes both `←`/`→` arms and the now-dead `cycle_mode`/
`cycle_local_model` functions. `Enter` on a mode radio still commits the mode
and steps into its body; `Enter` on the local-model row still picks the model
under the cursor. The download row stays its own action (`Field::Download`).

## What already conforms (no change)

- **Tool rows** (wizard Tools, settings tools): `←`/`→` flips the switch and
  `Enter` opens the setup — the DC-114 "tool row" kind, kept.
- **The settings AI-mode row**: `←`/`→` is the on/off switch and `Enter`
  changes the *kind* (endpoint ↔ local) — a toggle plus an action, not two
  selectors for one choice.
- **The settings local-model row**: a *cycle* row (`←`/`→` cycles the model),
  which DC-114 keeps.
- **The sub-flow choosers** (SearXNG mode, fetch mode): already `↑`/`↓` +
  `Enter` only.

## Architecture

- `src/wizard/llm.rs`: the `KeyCode::Left | KeyCode::Right if field_mode(..)`
  and `if self.focus == Field::LocalModel` arms (removed); `cycle_mode` and
  `cycle_local_model` (removed); the LLM footer loses its `←/→ change` hint
  (no value-bearing row on the screen).
- `src/wizard/tools.rs`, `src/settings/mod.rs`: already conforming (above).
- Locales: `wizard-hint-change` removed from `en` + `sv` (now unused).
- Decisions: **DC-114** (the rule), DC-064 (the option list), DC-039 (the form
  model).

## Requirements

1. On the wizard AI screen, `←`/`→` change neither the mode nor the local
   model; `↑`/`↓` (and `Tab`) move the highlight and `Enter` commits.
2. The dead `cycle_mode`/`cycle_local_model` code is removed, not left behind.
3. Every harness that drove the mode with `←`/`→` is updated to `↓` + `Enter`
   (`smoke_wizard_searxng.py`, `smoke_wizard_fetch.py`, `smoke_fetch_real.py`,
   `smoke_searxng_real.py`).
4. Tests rewritten to assert that the arrows do nothing on a choice row.
5. A product fix bumps the crate version.

## Implementation plan

1. Remove the two `←`/`→` arms and the two cycle functions in
   `src/wizard/llm.rs`; drop the `←/→` footer hint.
2. Rewrite the cycle tests to "the arrows do not change the mode/model".
3. Update the harnesses that used `←`/`→` to reach "No AI".
4. `cargo test`, `cargo fmt --check`, `scripts/i18n_check.py`, the wizard
   smokes.
5. CHANGELOG `[Unreleased]`, version bump, move the card to `tasks/done/`.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; DC-114 applied
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114; `DECISIONS.md` DC-039,
  DC-064
- `docs/ux-overview.md` §9 (the grammar table)
- `plans/done/114-interaction-grammar.md`
