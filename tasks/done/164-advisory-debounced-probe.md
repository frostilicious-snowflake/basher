# 164 — The reachability check is advisory and debounced (no `Ctrl+T`, no save gate)

- **Type**: feature + fix (navigation/behaviour) — applies **DC-114**; third
  card of **plan 114**.
- **Phase**: Phase 4 — wizard/settings polish.
- **Severity**: `S2` — `Ctrl+T as a requirement for save` was the owner's
  headline complaint; a config the user typed had to pass a live test to be
  saved.

## Description

The reachability check was a **wall**, not an action:

- `setup/fetch.rs` ran a test on `Enter`-on-the-last-field and only
  `ConnectState::Ok` called `wire_connected` ("an untested address never
  saves");
- `setup/searxng.rs` "confirmed only with a passing test", otherwise the tool
  was silently turned off;
- the only way to run the test was the global `Ctrl+T` (or `Enter`-on-the-last
  field).

DC-114 makes it **advisory**: the check runs in the background on commit
(a field blur / a short quiet period), is cancellable and one-in-flight, never
sends the API key (reachability first), and never blocks a save; the result is
shown on the row. The mouse `[Test]` chip stays the manual re-check.

## What changed

- **No gate.** `searxng::handle_connect`'s `Activate` saves the typed address
  (`wire_connected`) whether or not a test ran or passed, carrying the test's
  sample when it passed; an empty address reports and stays (it never silently
  turns the tool off). `fetch::handle`'s `Connect` `Activate` walks the fields
  and the last one saves (no test required).
- **No `Ctrl+T`.** Removed from `src/wizard/llm.rs` (the whole manual test —
  the reachability probe replaces it), `src/wizard/tools.rs` (the searxng/fetch
  connect screens), and `src/settings/mod.rs` (the panel and both sub-flows).
  The mouse `[Test]` chip is unchanged (`run_row_test` → the full, authenticated
  `test_connection`).
- **A debounced, keyless probe.** New `crate::setup::probe::Debounce` (pure,
  unit-tested) + `LlmClient::reachable` (GET `/models` **without** the key; any
  HTTP response = reachable) + `setup::llm::reachability`. The wizard's
  `WizardShared` and the panel own a debounce per surface; the host loop fires
  it on `tick`, the result paints the Connection line / row status, and
  `animating()`/`in_flight()` keep the loop polling while it is pending.

## Architecture

- `src/setup/probe.rs` (new): `Debounce` + `DEBOUNCE`.
- `src/llm/mod.rs`: `LlmClient::reachable` (keyless).
- `src/setup/llm.rs`: `reachability`.
- `src/setup/searxng.rs`, `src/setup/fetch.rs`: gate removed; tests rewritten
  (`connect_saves_the_typed_address_without_a_test`,
  `connecting_walks_the_fields_then_saves_without_a_test`).
- `src/wizard/{llm,tools,mod}.rs`, `src/settings/{mod,subflow}.rs`: the
  debounce wiring, the `Ctrl+T` removal, the advisory copy.
- Locales: `en` + `sv` (the `Ctrl+T` mentions gone; new advisory strings and
  `mod-reachable-status`, `setup-{searxng,fetch}-saved-untested`).
- Decisions: **DC-114** (the rule), DC-037 (the fetch probe contract), DC-050
  (parity).

## Requirements

1. A typed address is always savable; a failed/absent test never blocks.
2. No `Ctrl+T` on any surface; the probe is automatic and debounced.
3. The probe never sends the API key and never runs on the UI thread.
4. The `[Test]` chip stays as the manual re-check.
5. Tests rewritten for the advisory behaviour; a `Debounce` unit test.
6. A product change bumps the crate version.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [x] `CONVENTIONS.md` rules respected (no `unwrap`, single LLM client)
- [x] Owning docs updated; DC-114 applied
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Crate version bumped (`0.29.0` — a new capability)
- [x] Task card moved to `tasks/done/`
- [x] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- `DECISIONS.md` / `DECISIONS-ARCHIVE.md` DC-114; `DECISIONS.md` DC-037,
  DC-050
- `docs/ux-overview.md` §9 (the grammar table)
- `plans/done/114-interaction-grammar.md`
