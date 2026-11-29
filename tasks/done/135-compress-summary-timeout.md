# 135 — `:compress` (and auto-compaction, and Ctrl+K) time out on a real summary

- **Type**: bugfix (LLM client timeout)
- **Phase**: Phase 3 — the agent / compaction.
- **Severity**: S2 — wrong behaviour: the compaction feature does not do what it
  says; the summary request is aborted client-side before the model answers.
- **Origin**: `BR-011` (2026-11-18, the owner typed `:compress` in a live
  session) — "the summary call uses the non-streaming client whose total budget
  is 5 s … measured against the owner's endpoint it took 7.6 s".

## Description

Reasoned from the code (no live endpoint in triage) and consistent with the
report's measured 7.6 s:

- `compaction::summarize` (src/agent/compaction.rs:231) calls
  `client.chat(&messages, SUMMARY_MAX_TOKENS /* = 1024, line 49 */,
  SUMMARY_TEMPERATURE)` (line 237).
- `LlmClient::chat` (src/llm/mod.rs:662) posts with `self.http`, which is built
  with `TOTAL_TIMEOUT = 5 s` (src/llm/mod.rs:19, applied at 543). Its own doc
  says it is "the client path for short, single-shot calls (e.g. the ghost-text
  translation, task 018)" and "uses the short [`TOTAL_TIMEOUT`] budget — not the
  streaming one". `STREAM_TIMEOUT` is 600 s (line 25) and is used only by the
  separate `stream_http` client (546-550, `chat_stream`).
- A summary is a **real generation** (up to 1024 tokens) over a multi-thousand
  token transcript. Against the owner's cloud endpoint it took 7.6 s > 5 s, so
  reqwest aborts the request; the notice reads `compaction failed: llm client
  error: could not reach the endpoint (timed out)` (locales/en/app.ftl:156 and
  268-269), shown for ~1.5 s.
- The same `summarize` is what **auto-compaction** (`compact_state`, called at
  src/app.rs:10360) and **Ctrl+K / `:compress`** (`submit_compaction_with` →
  `summarize`, src/app.rs:11242-11268) call, so all three compaction paths share
  the defect; `:compress` is just the one a human triggers by hand.

Acceptance criteria:

1. The summary call gets a generation-sized budget, not the one-shot 5 s.
2. The ghost-text translation and other genuinely one-shot calls keep the short
   budget (no regression — a dead endpoint must still fail fast there).
3. `:compress`, auto-compaction and Ctrl+K all complete against a slow-but-live
   endpoint (a stub that delays beyond 5 s proves it).

## Architecture

- `src/agent/compaction.rs` — `summarize` (231), `SUMMARY_MAX_TOKENS` (49),
  `compact_state` (250), the callers in `src/app.rs` (10360 and 11242-11268).
- `src/llm/mod.rs` — `TOTAL_TIMEOUT` (19), `CONNECT_TIMEOUT` (21),
  `STREAM_TIMEOUT` (25), `LlmClient` (522) and its two `reqwest` clients
  (`http` with 5 s, `stream_http` with 600 s; 541-550), `chat` (662) and
  `chat_stream`.
- DC-022 (auto-compaction, the rolling summary), the single-LLM-client hard rule
  (`CONVENTIONS.md` — all calls go through `src/llm`).

## Requirements

1. Give `LlmClient` a generation-sized **non-streaming** budget for the summary
   — the cleanest options: (a) a third `reqwest` client built with a longer
   timeout and a `chat_with_timeout` / `chat_generation` method; or (b) have
   `summarize` use the streaming client (it already has a 600 s budget) if the
   non-streaming wire shape is not required.
2. Keep `TOTAL_TIMEOUT` for ghost text / `/models` / the connect test.
3. The budget should be large enough to be "generation-sized" but not unbounded
   (a stuck endpoint must still error); derive it from the existing
   `STREAM_TIMEOUT` or a named `GENERATION_TIMEOUT`.
4. No new configurable option (DC-050 untouched).

## Implementation plan

1. Add the longer non-streaming client/timeout in `src/llm/mod.rs` (name it for
   its purpose, e.g. `GENERATION_TIMEOUT`, and document why the summary needs it).
2. Point `summarize` at it (`compaction.rs:237`).
3. Unit test the body/URL selection (the wire shape is already pure); a smoke or
   `#[ignore]` PTY test that the summary completes past 5 s.
4. Check the other non-streaming callers (ghost text task 018, `/models`,
   connect test) still use the short budget.

## Resolved (2026-11-28)

- **A named `GENERATION_TIMEOUT` (120 s)** on the non-streaming generation path
  the summary takes. Not `STREAM_TIMEOUT` (600 s) — a summary must not hang a
  worker for ten minutes — but comfortably above a real generation.
  `TOTAL_TIMEOUT` (5 s) stays for ghost text / `/models` / the connect test.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected (single LLM client path; no `unwrap`)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped (bugfix → 0.29.5)
- [x] Task card moved to `tasks/done/`

## Implementation notes (as built, 2026-11-28)

- Added `GENERATION_TIMEOUT = 120 s` and a third `reqwest::blocking::Client`
  (`generation_http`) to `LlmClient`, built with the same connect budget as the
  other two. `chat` and the new `chat_generation` now share one private
  `chat_with(&http, …)` body — wire-identical, differing only in the client's
  total timeout. `compaction::summarize` calls `chat_generation`.
- `TOTAL_TIMEOUT` (5 s) still serves ghost text, `/models` and the connect
  test — verified by inspection (the other three `.chat(` callers in `src/app.rs`
  are the connect test, the approval `d`-describe, and one other short call).
- Test: `llm::tests::timeout_budgets_are_ordered_short_generation_stream`
  asserts `TOTAL_TIMEOUT < GENERATION_TIMEOUT < STREAM_TIMEOUT` and pins
  `GENERATION_TIMEOUT == 120 s`.
- Smoke: `scripts/smoke_compress_manual.py`'s stub now delays the non-streaming
  summary reply by `SUMMARY_DELAY_S = 7 s` — past the old 5 s budget — so the
  harness fails if `summarize` ever drops back to `TOTAL_TIMEOUT`. Ran green on
  Linux (release binary).
- Pre-existing, unrelated: `scripts/smoke_compaction.py` fails on this
  environment (resume/auto-compaction path) identically on the clean tree
  before this change (`git stash` + release rebuild reproduced it) — not chased.

## References

- `BR-011` (the report), DC-022 (auto-compaction), `CONVENTIONS.md` (one LLM
  client path).
- `src/agent/compaction.rs` (`summarize` 231, `SUMMARY_MAX_TOKENS` 49),
  `src/llm/mod.rs` (`TOTAL_TIMEOUT` 19, `STREAM_TIMEOUT` 25, `chat` 662),
  `src/app.rs` (10360, 11242), `locales/en/app.ftl:156,268-269`.
