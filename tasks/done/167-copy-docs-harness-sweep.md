# 167 — Copy, docs and harness sweep

- **Type**: docs + copy + harness (the sprint close-out) — applies **DC-114**;
  last card of **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish.
- **Severity**: `S3` — stale legends (`Tab next`, `Ctrl+T`) survived in the
  panel footers, the `docs/` captures and the harnesses after the grammar
  landed.

## Description

The sprint's code is in (cards 162–166); this card makes the **words and the
checks** agree with it:

- the panel footers still read `Tab next` (ambiguous after DC-114 makes `Tab`
  the next **row**);
- `docs/ux-overview.md`'s §5/§8 captures and `docs/keyboard.md` still showed the
  old grammar (`Ctrl+T test`, `Tab section`);
- the harnesses still sent a dead `Ctrl+T` / looked for `Tab section`.

## What changed

- **Legends.** `settings-footer-*` (`en` + `sv`): `↑/↓ move` → `↑/↓/Tab move`,
  the redundant `Tab next` fragments dropped.
- **Docs.** `docs/ux-overview.md`: §5's help overlay and wizard footer, §8's
  captured screens (regenerated from the probe at 100×30), the §2/§9 tables
  (added `Home`/`End`), and the closing note all match the shipped grammar.
  `docs/keyboard.md`: added `Home`/`End` and `Ctrl+Q`.
- **Harnesses.** `probe_wizard_settings_ia.py` disables animations so the whole
  panel fits at 100×30 (its long-standing `B1` false failure is gone);
  `smoke_wizard_fetch.py`, `smoke_settings_parity.py` drop the dead `Ctrl+T`
  sends and reword their checks; `smoke_turn_control.py`'s not-open marker is
  the panel title.
- **`scripts/i18n_check.py`** parity holds (`en` + `sv`).

## Architecture

- Locales `en` + `sv` (`settings.ftl` footers).
- `docs/ux-overview.md`, `docs/keyboard.md`.
- `scripts/probe_wizard_settings_ia.py`, `smoke_wizard_fetch.py`,
  `smoke_settings_parity.py`, `smoke_turn_control.py`.

## Requirements

1. No surface advertises `Tab`-to-end or `Ctrl+T`; both locales carry the new
   legends.
2. The §5/§8 captures and `keyboard.md` match the shipped grammar.
3. `i18n_check.py` passes; the touched harnesses are green.
4. A product copy change bumps the crate version.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` / `probe_*.py` harnesses run for the touched
      surfaces
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; DC-114 applied
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped (`0.29.3` — a copy/doc fix)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114
- `docs/ux-overview.md` §9 (the grammar table), `docs/keyboard.md`
- `plans/done/114-interaction-grammar.md`
