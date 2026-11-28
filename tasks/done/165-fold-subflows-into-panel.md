# 165 — Fold the panel's sub-flows into the panel body

- **Type**: refactor (presentation) — applies **DC-114**; fourth card of
  **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish.
- **Severity**: `S2` — the SearXNG/page-fetch setup was the owner's headline
  confusion ("extremely confusing"): a separate mini-app with its own phases,
  its own bare-letter keys (`s` skip, `c` connect-instead), its own hint dialect
  and its own layout — a fourth grammar.

## Description

The settings panel's SearXNG and page-fetching sub-flows were a **mini-app**: a
line model, a private layout, a private hit-test and a private renderer
(`src/settings/subflow.rs`), with bare `s`/`c` shortcuts and a per-phase hint
line. DC-114 folds them into the panel: they render as **ordinary panel rows**,
take the panel's own keys and footer legend, and the shared `setup::{searxng,
fetch}` state machines are untouched (DC-050).

## What changed

- **`subflow.rs` is a row model now.** `build_lines` / `layout_subflow` /
  `render_subflow` / `SubflowHit` / `SubflowLine` / `hint_line` are gone;
  `subflow::model(&Subflow) -> PanelModel` builds the phase's rows.
- **New row kinds/actions.** `RowKind::Choice` (an option: the label spans the
  row, the note follows dimmed, `Enter` commits) and `RowAction::{SubflowOption,
  SubflowField, SubflowPrimary, SubflowSkip, SubflowConnectInstead,
  SubflowClose}`.
- **One path.** `SettingsPanel::model()` returns the open sub-flow's model, so
  the panel's own `render`, `move_focus`, `focus_edge`, `ensure_visible`,
  `activate`, `change_value`, `handle_mouse` and mouse hit-test drive it — no
  special-case overlay, no second key handler.
- **No bare keys.** The old `s`/`c` arms are gone; "Turn web search/page
  fetching off" and "Connect to a server instead" are visible action rows
  (activated by `Enter`). The footer is the one panel legend
  (`settings-sub-footer`).
- **Focus.** The panel owns the cursor (`self.focus`); `subflow_sync_machine_
  focus` tells the machine where the cursor is before it acts (one selector),
  and `subflow_focus_from_machine` re-lands it after a phase change. The
  machine's own `MoveFocus`/`Input`/`Activate`/`Skip`/`ConnectInstead`/
  `Back`/`Close` intents are unchanged.
- **The advisory probe is preserved.** Editing a connect field re-arms the
  debounced probe (`subflow_rearm_debounce`); `tick` fires it (card 164).

## Architecture

- `src/settings/subflow.rs`: `model()` + the per-phase row builders.
- `src/settings/layout.rs`: `RowKind::Choice`; the six `RowAction::Subflow*`
  variants; `value_column_x` skips `Choice` rows.
- `src/settings/mod.rs`: `model()` returns the sub-flow model; the sub-flow key
  grammar; `activate` dispatch; the mouse path is unified; the sub-flow overlay
  render and its fields (`subflow_hovered`/`subflow_scroll`) are removed.
- Locales `en` + `sv`: the per-phase hint dialect and the `(s)` skip labels are
  replaced by the action-row labels and `settings-sub-footer`.
- Decisions: **DC-114** (the rule), DC-050 (parity), DC-039 (the form model).

## Requirements

1. The panel's sub-flows render as ordinary panel rows (no overlay, no private
   layout/hit-test/renderer).
2. No bare `s`/`c`; the steps are visible action rows; one footer legend.
3. The shared `setup/` state machines are unchanged (DC-050).
4. The wizard keeps its guided screens (card 164 grammar).
5. Tests cover the row model and the new navigation; the touched probes
   (`smoke_settings_parity.py`, `probe_subflow_layout.py`) are updated.
6. A product change bumps the crate version.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` / `probe_*.py` harnesses run for the touched
      surfaces
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; DC-114 applied
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped (`0.29.1` — a fix/refactor of the presentation)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114; `DECISIONS.md` DC-039,
  DC-050
- `docs/ux-overview.md` §9 (the grammar table)
- `plans/done/114-interaction-grammar.md`
