# 162 — One focus grammar: `Tab`/`↑`/`↓` walk rows everywhere (the wizard's `Tab`-to-end is undone)

- **Type**: bugfix (navigation consistency) — applies **DC-114**; first card of
  **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish (the DC-039/DC-054/DC-064/DC-082
  family).
- **Severity**: `S3` — it works, but `Tab` means a different thing on the
  wizard than on every other surface, which is what cost the owner trust.
- **Origin**: `BR-033` (2026-11-28) — the owner noted the wizard's `Tab` jumps
  to `Continue` while `:settings` still walks. The triage for this card
  **reverses the requested direction**: DC-114 decides `Tab`/`↑`/`↓` move focus
  between rows on every surface, so the *wizard* is the outlier and the panel is
  already correct.

## Description

`Tab` is the one key every form teaches. Basher's own surfaces disagree about
it:

- **The wizard** (`src/wizard/llm.rs`, `src/wizard/tools.rs`) maps `Tab` to
  *jump to the action row* — `self.focus = Field::Continue` /
  `self.focus = Self::continue_row()`. This landed in **0.27.2 without an ADR**
  and contradicts DC-082.
- **`:settings`** (`src/settings/mod.rs`) maps `Tab` to `move_focus(1)` — walk
  the focusable rows, Save/Cancel included, wrapping.
- **The sub-flows** (`src/settings/mod.rs`'s `SetupIntent`/`fetch::Intent`
  handlers) map `Tab` to `MoveFocus(1)` — walk.

DC-114 settles it: `↑`/`↓` **and** `Tab`/`Shift+Tab` move the focus between rows,
with **no** "jump to the end" on any surface. This card removes the wizard's
outlier so all three agree. (The second half of DC-114 — a choice row's single
selector — is card 163; the advisory test is card 164.)

## Architecture

- `src/wizard/llm.rs` — the `KeyCode::Tab => { self.focus = Field::Continue; … }`
  arm and the `BackTab`/`SHIFT`+`Tab` arms above it.
- `src/wizard/tools.rs` — the same arm (`self.focus = Self::continue_row()`).
- `src/settings/mod.rs` — `move_focus` and the settings + sub-flow `Tab` maps
  (already correct; they stay).
- `locales/{en,sv}/wizard.ftl`, `settings.ftl` — the footer legends
  (`settings-footer-*`, `settings-help-tab`) and any wizard hint that says
  `Tab` jumps.
- Decisions: **DC-114** (the rule), DC-082 (the walk it restores), DC-039 (the
  form model), DC-078 (`BackTab`), DC-050 (parity).

## Requirements

1. `Tab` and `↑`/`↓` do the same thing on the wizard's AI and Tools screens:
   move the focus one row forward, wrapping; `Shift+Tab`/`BackTab` move back.
   No screen jumps to the action row.
2. `:settings` and the sub-flows are unchanged (already conforming).
3. The dead `Field::Continue`-jump code is removed, not left behind a flag.
4. Every legend in both locales describes the new rule; no surface still says
   `Tab` jumps.
5. Tests: the wizard's `Tab`-jump tests
   (`wizard::llm::tests::…tab…`, `wizard::tools::tests::…`) are rewritten to
   assert the walk; a test pins that `Tab` and `↓` agree on every screen.
6. A product fix bumps the crate version.

## Implementation plan

1. Replace the three `Tab`-jump arms (llm AI, llm Tools, any other screen) with
   `move_focus(1)`; keep the `BackTab`/`SHIFT`+`Tab` arms.
2. Rewrite the wizard navigation tests to the walk; add the `Tab == ↓` pin.
3. Update the wizard/settings legends in `en` + `sv`.
4. `cargo test`, `cargo fmt --check`, `scripts/i18n_check.py`, and the wizard
   smoke/probe harnesses for the touched screens.
5. CHANGELOG `[Unreleased]`, version bump, move the card to `tasks/done/`.

## Open questions

- The wizard's `Tab`-jump was an explicit 0.27.2 request ("get me to the end is
  one key"). DC-114 weighs the universal `Tab` expectation higher, and `End`
  (or repeated `↓`) is the standard way to the end. If the owner still wants a
  one-key jump, it should be a *new*, clearly-labelled chord on **every**
  surface — not `Tab` — and would amend DC-114. Default: no jump, no new chord.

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

- `BR-033` (deleted from `BUG_REPORTS.md` when this card was written)
- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114; `DECISIONS.md` DC-039, DC-050,
  DC-064, DC-078, DC-082
- `docs/ux-overview.md` §9 (the grammar table)
- `plans/done/114-interaction-grammar.md`
