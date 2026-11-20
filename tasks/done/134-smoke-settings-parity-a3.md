# 134 — `smoke_settings_parity.py` A3 fails because the panel outgrew the fixture

- **Type**: test triage + fix (a suite we trust is red)
- **Phase**: Phase 4 — presentation / verification.
- **Severity**: S3 — a rough edge: a trusted check is red; the product is fine
  (the headings do carry their state), but the report's stated cause is wrong
  and the real cause is a too-short fixture.
- **Origin**: `BR-010` (2026-11-17, while verifying BR-009; "fails identically
  on 0.19.0") — "the fixture passes a whole config object as `Session`'s `llm`
  argument … so `llm.mode` is absent and the app starts with the default AI on.
  A3 waits for `AI — off` and fails."

> **Post-sprint note (2026-11-20).** The `src/app.rs` line references below
> predate the app-extraction sprint (cards 143–152), which split that file into
> `src/app/*.rs`. The code is all still there — grep by symbol name — but the
> `src/app.rs:NNNN` numbers no longer point at it.

## Description

Reproduced in the bug-triage worktree against the 0.21.2 release build:

```
$ python3 scripts/smoke_settings_parity.py
… 15 checks, FAILURES   (14 PASS, 1 FAIL)
[FAIL] A3: every section heading carries its state (no section bar)
```

**The BR's diagnosis does not match the code.** `scripts/smoke_settings_parity.py`
defines its **own** `Session` class (line 127) that takes a `config` dict and
writes it verbatim (`f.write(json.dumps(config))`, line 138) — there is no
`{"llm": llm}` re-wrap, and the A3 fixture (`{"llm": {"mode": "disabled"}, …}`)
lands as written. The suite's own A2b ("the assistant is off, so no endpoint
fields are drawn") **passes**, proving AI mode is off. The `tools.fetch` /
`ui.splash` settings are written too (`Page fetching [ OFF ]` and `Splash intro
[ OFF ]` were observed live).

**Real cause** (probe that opens `:settings` with the A3 fixture at 100×30 and
dumps the screen):

```
 0|  basher — settings
 2|  AI — off
 5|  Tools — 2 on
13|  Appearance — tokyo-night
…                  (panel continues past row 29)
29|  ←/→ on/off · Enter changes the kind · ↑/↓ move · Tab next · Esc cancel
```

The section headings **do** carry their state (DC-064 / task 075). But A3 waits
for `"AI — off"` **and** `"Tools —"` **and** `"General —"` to be on screen
*simultaneously* (`overview = wait_for(…, timeout=8)`,
scripts/smoke_settings_parity.py:287-301). At the fixture's 30-row terminal the
panel is taller than 30 rows, so the **`General` section heading is below the
fold** and `overview` is never true. The panel grew (Animations sub-rows, banner,
approval policy, etc.) since the fixture was sized; the check never scrolls.

Acceptance criteria:

1. A3 asserts the heading mechanism without depending on all sections fitting on
   one screen — e.g. give the fixture a taller terminal, scroll to the `General`
   section and assert there, or assert the headings that do fit plus a separate
   assertion that the section-bar (`"Tools 3 on"`) is gone.
2. The suite is green (15/15) and A3 still catches a real regression (a heading
   that lost its state, or the section bar returning).
3. The card/an ADR note records that the BR's "broken fixture" framing was
   incorrect, so the next reader does not chase it.

## Architecture

- `scripts/smoke_settings_parity.py` — `Session` (127, and its verbatim config
  write at 137-138), the A3 block (284-301); the expected strings (`AI — off`,
  `Tools —`, `General —`).
- `src/settings/mod.rs` — `section_state` (743) and the heading composition
  (`settings-heading = { $title } — { $state }`, `ContentItem::Title` at 2409);
  `locales/en/settings.ftl:11-20,149`; the unit test
  `every_section_heading_carries_its_state` (3924) already proves the behaviour
  at the model level.
- DC-064 (the section headings carry the state; the bar is gone), DC-050
  (settings parity), task 075.

## Requirements

1. Fix A3's fixture/assertion so it does not require every heading to be visible
   at once (a taller terminal is the cheapest; scrolling is the most faithful).
2. Keep A2/A2b/A2c and the sub-flow checks (B1-B4, C1, D1-D2) untouched.
3. Do not weaken the check to a no-op: it must still fail if a heading loses its
   state or the section bar returns.

## Implementation plan

1. Raise the A3 fixture's `height` (or open `:settings` and scroll to `General`)
   and assert the three headings.
2. Re-run `python3 scripts/smoke_settings_parity.py` to 15/15.
3. Confirm the unit test at `src/settings/mod.rs:3924` still covers the model
   behaviour (it does), so the smoke's job is only the on-screen rendering.

## Open questions

- Was the panel always too tall for 30 rows, or did a recent change add rows?
  The check has been red since at least 0.19.0 (per the BR); a `git log` on
  `src/settings/mod.rs` would date the growth if it matters. Recommendation: not
  worth a bisect — the fix is the same either way.

## Definition of done

- [x] Code written and run (the suite is green: 15/15)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bump only if product behaviour changes (a harness-only fix does
      not need one — say so explicitly if so)
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed — harness-only, no version bump)

- **Root cause confirmed by probe, not assumption.** A screen dump at the old
  100×30 fixture showed the four section headings rendering their states
  correctly (`AI — off`, `Tools — 2 on`, `Appearance — tokyo-night`) with
  `General` simply never drawn; a height sweep put `General` on screen at
  **h ≥ 34** (at 100×34 it reads `General — read-write` on row 28). So A3's
  simultaneous `wait_for` timed out over a correct panel — the fixture was too
  short, not broken. This **corrects BR-010's framing** (it claimed a broken
  fixture / `{llm: llm}` re-wrap); the script writes the config dict verbatim,
  and A2b already proved the mode landed.
- **Fix**: fixture height 30 → 40, so every heading is on screen at once, and
  A3's assertion now names all four headings with their states (it previously
  missed `Appearance —`). The bar-absence assertions are unchanged.
- **A3 is strengthened, not weakened**: with all headings visible it no longer
  depends on a scroll position, and a heading that lost its state renders as the
  bare title and fails the check.
- **"It can still fail" evidence** (both demos restored afterwards, `diff`
  clean): expecting `General — read-only` (the app renders `read-write`) → A3
  red; restoring the 30-row fixture → A3 red.
- Two consecutive 15/15 runs after the fix; A2/A2b/A2c, B1–B4, C1 and D1–D2 are
  textually untouched (they now render at 100×40 and stay green).

## References

- `BR-010` (the report), DC-064 (the section headings), DC-050 (parity),
  card 075.
- `scripts/smoke_settings_parity.py` (`Session` 127, A3 284-301),
  `src/settings/mod.rs` (`section_state` 743, heading 2409, test 3924),
  `locales/en/settings.ftl`.
