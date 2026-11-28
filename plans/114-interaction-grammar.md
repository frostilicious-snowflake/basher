# Plan 114 — One interaction grammar for the wizard, `:settings` and the sub-flows

> **Status: LANDED on `sprint/interaction-grammar` — cards 162–167 all in; branch
> frozen for the owner's cross-platform check.** The interaction grammar is
> **standard form** and the reachability check is **advisory (debounced
> background probe)**; the four open questions were closed and are recorded in
> **DC-114** (`DECISIONS-ARCHIVE.md`; current state in `DECISIONS.md`) and in
> §Decisions below. The documentation amendment (DC-114 + `docs/ux-overview.md`
> §9 + `docs/keyboard.md`) is in. When the owner verifies across
> Linux/macOS/Windows, this plan moves to `plans/done/`.

Owner request 2026-11-28: *"Even after several rounds of UX improvements both
wizard and settings are still subpar. Particularly SearXNG and web fetch are
extremely confusing. `Ctrl+T` as a requirement for save is extremely
counter-intuitive. Let's look at all aspects one more time. … Lots of software
have settings and wizards. Why are we failing miserably? Amend the
documentation first. Then a plan. … Why don't you consider this carefully from
the perspective of a UX expert."*

## Why the last four passes did not fix it

DC-039 (the wizard is a form), DC-054/DC-064 (the panel is an overview; one row
per thing) and 0.27.2 (the wizard's `Tab`-to-end) each fixed a **symptom** by
**adding** an interaction path. The result is three grammars at once — form,
list/menu, and `Tab`-to-end — so the same key means different things on
different rows, and the same choice has two keys:

- the mode radios are both a form group (`←`/`→` cycles) and a list (`↑`/`↓`
  walks, `Enter` selects), so cursor and selection can disagree;
- the local-model list keeps a cursor separate from the selection and lets
  `←`/`→` "drag" it — a third rule;
- `Tab` walks rows (`:settings`), jumps to the action row (wizard), walks rows
  (sub-flows);
- connecting requires a **passing live test** (`setup/fetch.rs`'s
  "an untested address never saves"; `setup/searxng.rs`'s "confirms only with a
  passing test"), reachable only via `Ctrl+T` or `Enter`-on-the-last-field;
- the SearXNG/fetch sub-flows are separate mini-apps with their own phases,
  bare-letter keys (`s` skip, `c` connect-instead), hint dialect and layout.

The through-line: **we kept adding mechanisms instead of converging on one.**
DC-114 fixes the grammar; this plan implements it.

## The grammar (DC-114)

| Key | Does |
|---|---|
| `↑`/`↓`, `Tab`/`Shift+Tab` | Move focus between rows. Identical; **no jump-to-end**. |
| `←`/`→` | Change the focused row's value (a toggle, a cycle). |
| `Enter` | Activate the focused row (edit, open, choose, save). |
| `Space` | Toggle an on/off row. |
| `Esc` | Back / close / cancel. |

Each row kind has one action (choice → `↑`/`↓` highlight + `Enter` commit;
toggle → `←`/`→`/`Space`; cycle → `←`/`→`; text → `Enter` edits; action →
`Enter`). A reachability test is advisory and never a gate; there is no
`Ctrl+T`. `docs/ux-overview.md` §9 is the owner of the table.

## The card queue

| # | Card | Scope |
|---|------|-------|
| **162** | One focus grammar | `Tab`/`↑`/`↓` walk rows on every surface; undo the wizard's `Tab`-to-end (`src/wizard/llm.rs`, `tools.rs`); **add `Home`/`End`** (first/last row) as the one-key jump; legends. **Landed (0.28.2).** |
| **163** | A choice row has one selector | Mode radios + local-model list + tool rows: `↑`/`↓` highlight, `Enter` commits; remove `←`/`→` as a second selector (`src/wizard/llm.rs`, `tools.rs`, `src/settings/mod.rs`). **Landed (0.28.3) — wizard AI screen only; tools/settings already conform.** |
| **164** | The reachability check is advisory and debounced | Remove the save gate in `setup/searxng.rs` + `setup/fetch.rs`; drop the global `Ctrl+T`; check in the **background on commit** (off-thread, cancellable, one in flight, **no API key in the probe**) and show the result on the row; a failure never blocks save; rewrite `an_untested_address_never_saves` and the "confirms only with a passing test" tests. **Landed (0.29.0).** |
| **165** | Fold the sub-flows into the panel body | Render the SearXNG/fetch phases as ordinary panel rows (keep the shared state machines, DC-050); no overlay, no bare `s`/`c`; the wizard keeps its guided screens but takes the same grammar. **Landed (0.29.1).** |
| **166** | The picker and the text layout | Frame + solid-background the model picker (`src/widgets/combobox.rs`), scroll it with a "+N more" count, fix its column alignment; unify the value column across the wizard (`VALUE_COLUMN`) and the panel (`value_column_x`); wrap hints instead of clipping; fix the toggle renderer's clipped-value advance (`src/settings/mod.rs:2619`). **Landed (0.29.2).** |
| **167** | Copy, docs and harness sweep | Legends/help in `en` + `sv`; regenerate `docs/ux-overview.md`'s captured screens and `docs/keyboard.md`; update `probe_wizard_settings_ia.py`, `smoke_wizard_*`, `smoke_settings_parity.py`, `scripts/i18n_check.py` parity. **Landed (0.29.3).** |

Order: **162 → 163 → 164 → 165 → 166 → 167.** 162 and 163 share
`wizard/llm.rs` and must land in order; 164 and 165/166 are independent; 167 is
last (it regenerates captures the earlier cards change).

## Delivery mechanics (per `CONVENTIONS.md` § Sprints)

- Branch: `sprint/interaction-grammar`; publish at once; sync `main` in after
  every card; one card per commit; a card moves to `tasks/done/` when done.
- One version bump per card (`z` is a fix; `y` if a card adds a genuinely new
  surface — 164's "save anyway" path may be the `y`, decide in the card).
- The owner verifies across Linux/macOS/Windows before the branch lands.
- The plan is the sprint board; check off each card as it lands.

## Decisions (closed 2026-11-28)

1. **The advisory check is a debounced background probe.** No `Ctrl+T`, and no
   visible "Test" row as the primary path. The check runs off-thread on commit
   (field blur / a short idle), is cancellable and one-in-flight, **never sends
   the API key** (reachability first), and never blocks save; the result paints
   on the row. The mouse `[Test]` chip stays as a manual re-check. (Card 164.)
2. **No `Tab`-to-end; add `Home`/`End`.** `Tab` is always the next row;
   `Home`/`End` move to the first/last row on every surface. (Card 162.)
3. **Fold the panel's sub-flows into the panel body.** Keep the shared state
   machines (DC-050); render the phases as panel rows instead of an overlay. The
   wizard keeps its guided screens and takes the same grammar. (Card 165.)
4. **The local-model list: highlight + `Enter` commits.** `←`/`→` unbound; the
   download stays its own action. (Card 163.)
5. **The picker and the text layout are in scope** (owner follow-up: the model
   list "is mashed together with other elements"). Frame + background the picker,
   scroll it with a "+N more" count, unify the value column across surfaces, and
   wrap hints. (Card 166.)

## Definition of done

- [ ] Every card in the queue is in `tasks/done/`
- [ ] `docs/ux-overview.md` §9 matches the shipped code; the §5/§8 captures are
      regenerated
- [ ] `docs/keyboard.md` matches; no surface still advertises `Tab`-to-end or
      `Ctrl+T`
- [ ] `scripts/i18n_check.py` parity holds in `en` + `sv`
- [ ] The touched smokes/probes pass; the suite is green
- [ ] Each card bumped the version and appended its CHANGELOG bullet
- [ ] The branch is frozen for the owner's cross-platform check, then merged and
      deleted

## References

- `DECISIONS.md` DC-114 (current state); `DECISIONS-ARCHIVE.md` DC-114 (full
  ADR), DC-039, DC-050, DC-054, DC-064, DC-078, DC-082
- `docs/ux-overview.md` (§2 conventions, §9 the grammar), `docs/keyboard.md`
- `tasks/162-one-focus-grammar.md`
- `src/wizard/{llm,tools}.rs`, `src/settings/{mod,subflow}.rs`,
  `src/setup/{llm,searxng,fetch}.rs`
