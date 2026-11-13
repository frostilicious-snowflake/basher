# 075 — The wizard and the settings panel state a thing once, where it is

- **Type**: refactor (information architecture of the two configuration surfaces)
- **Phase**: Phase 4
- **MODEL**: deepseek-cloud (this session)
- **Origin**: owner report (2026-11-13), ten items after a hands-on session —
  verbatim themes: "Första sidan: AI-mode. Man trycker nerpil men kommer till
  Base url … Det är svårt att förstå att man ska trycka högerpil för att komma
  till valet mellan OpenAI endpoint, lokal eller off", "i settings syns inte ens
  listan över de hämtade modellerna", "Alla hänvisningar till open terminal kan
  tas bort … Det går ju inte att stänga av. Just nu är det bara clutter", "web
  search on/off OCH set up web search två olika ingångar. Varför???", "Splash
  intro behöver inte finnas i wizarden", "I settings syns alla openAI
  inställningar även när man har valt off för AI", "Om man trycker upp så
  markeras 'General' i översta raden. Vad är den här raden ens?", "Menyraden
  överst (AI, Tools, Appearance, etc) är helt onödig och skapa bara meningslöst
  clutter. Ta bort det."

## Description

Ten reports, one shape: a thing was explained twice, in the wrong place, or not
at all. Fix the information architecture of both surfaces — the wizard (the
minimum that must be decided once) and `:settings` (the permanent surface) —
without touching what either can set (DC-050 parity is intact).

Acceptance criteria:

1. The wizard's AI step shows the mode choice as three rows a `↓` can reach;
   `Enter` picks one and steps into its fields. `←`/`→` stays as a shortcut.
2. `:settings` can reach the endpoint's fetched models: typing on the **Model**
   row opens and filters the picker, and the row says so.
3. The settings section bar is gone; every heading carries its own state;
   `↑`/`↓` walks rows without jumping to the buttons.
4. `←`/`→` works wherever the footer advertises it, and the footer names only
   the focused row's keys.
5. Web search and page fetching are one row each (the switch *and* the way in),
   and each can be turned off from inside its own setup.
6. Open Terminal is a note in Tools, not a row — and gone from the wizard.
7. The wizard is four steps (no Appearance); the Review screen reports only the
   active AI mode's fields.
8. Turning a tool or the AI on from its row is one press; turning it off is one
   press, wherever the cursor is.

## Architecture

- `src/wizard/llm.rs` — `Field::Mode` → `ModeEndpoint`/`ModeLocal`/`ModeOff`,
  `mode_field`/`field_mode`, `select_mode`, `focus_mode`, the three-row render.
- `src/wizard/tools.rs` — one `tool_row` per tool (chip + state + `Enter` into
  the setup); `toggle_search`/`toggle_fetch`; no terminal row.
- `src/wizard/mod.rs` — `Screen::Prefs` removed (`TOTAL_STEPS = 4`).
- `src/wizard/prefs.rs` — deleted (theme/splash live in `:settings`).
- `src/wizard/review.rs` — the Tools-now block; the off-mode summary line.
- `src/settings/mod.rs` — `change_value`, `set_mode`, `toggle_search`/
  `toggle_fetch`, `type_into_model_picker`, `footer_hint`, `section_state`;
  `section_bar`/`active_section`/`jump_to_section` deleted; values/hints clipped
  to their `[Test]` chip.
- `src/settings/layout.rs` — `RowAction::{SetupSearxng, SetupFetch}` removed.
- Shared sub-flows unchanged: `src/setup/{searxng,fetch}.rs` (their own
  `Turn … off` / `Don't fetch pages` entries are the "off from inside" path).

## Requirements

1. No field is lost: every wizard-writable field keeps a panel surface
   (`every_wizard_writable_field_has_a_panel_surface`).
2. No key is advertised that does nothing (`←`/`→` now works).
3. The state is visible without pressing anything (heading state, chip, hint).
4. Nothing turns "on" without somewhere to talk to (an unconfigured tool opens
   its setup).

## Implementation plan

1. `llm.rs`: three focus fields + `select_mode`; the AI step renders three rows.
2. `tools.rs`: one row per tool; drop the terminal row and the install line.
3. `mod.rs`/`prefs.rs`/`review.rs`: four-step flow; the Review block.
4. `settings/mod.rs` + `layout.rs`: headings, arrows, the model picker typing
   hook, the one-row tools, the note, the contextual footer.
5. Probe + smokes (they all walked the removed rows).

## Open questions

None left. The owner approved the shape and added one constraint: "Se bara till
att man lätt kan stänga och sätta på när man 'går in i' ett menyval som t ex
searxng eller AI" — answered by the sub-flows keeping their explicit off
entries and by `←`/`→` flipping the row.

## Definition of done

- [x] Code written and run (PTY probe + smokes verified)
- [x] All affected tests pass (`cargo test`: 1212 passed / 0 failed / 3 ignored)
- [x] CONVENTIONS.md rules respected (`cargo fmt --check` clean)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-064)
- [x] Task card moved to `tasks/done/`

## Completion notes (2026-11-13)

- The probe `scripts/probe_wizard_settings_ia.py` prints the captured screens
  and asserts 11 checks (they are also the mockups in `docs/ux-overview.md` §8).
- Two defects the probe caught while it was written: the Web search row's hint
  ran into its `[Test]` chip (`Enter changes it · ←/→ turns it off[Test]`), and
  the local-model hint (`~9.7 GB RAM · tools · Metal build not`) was clipped
  mid-clause by a long model name. Values/hints are now clipped to the chip's
  edge and the runtime state leads the local-model hint.
- The wizard's Review screen printed the endpoint, key and model of the *inactive*
  mode when the assistant was off; it now prints "off — Basher runs as a plain
  terminal (no model, no network calls)".
- Four smokes encoded the removed UI and were updated:
  `smoke_settings_parity.py` (the parity rows, the section bar, the
  `Set up page fetching…` row), `smoke_wizard_fetch.py` (the state/action row
  pair, the Prefs step), `smoke_wizard_searxng.py` (the Open Terminal row, the
  Prefs step, `SearXNG: off` → `Web search: off`), `smoke_searxng_real.py` and
  `smoke_fetch_real.py` (the Tools-step walks and the Prefs step).
- `smoke_llama_real.py` and the Windows/vendor matrices are untouched.

## References

- `DECISIONS.md` DC-064 (this decision), DC-054 (the section bar it removes),
  DC-050 (parity), DC-058 (the splash row's value bug, the same renderer).
- `docs/ux-overview.md` §8 (the mockups), §2 (the key table).
- Cards 070/071 (the same surfaces, the previous pass).
