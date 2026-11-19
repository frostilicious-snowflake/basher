# 142 — Readability & modularity audit: split the `App` god-module

- **Type**: chore (audit) → refactor (the extractions it queues)
- **Phase**: cross-cutting — maintainability (it touches every phase)
- **Origin**: owner request, 2026-11-19 — *"this is written in Rust. I've noticed
  some files are thousands of lines long. Is that really optimal? Isn't it about
  time we created a card on auditing the codebase for readability,
  maintainability, modularity…?"* Owner decision: draft it as an **audit that
  outputs a plan**, *not* a big-bang rewrite.
- **Status**: **Scoped — no implementation.** This card's deliverable is a
  written audit: a measured map of the problem plus a ranked queue of small,
  independently-landable extraction cards. **This card moves no production
  code**; each extraction is its own card.

## Description

The codebase has grown to ~90k lines of Rust and one file dominates it. The
question is not "are files too long" (length is a symptom, not the metric) but
"does each file have one reason to change, and are its seams where the domain
boundaries are". By that standard most of the tree is healthy — but `src/app.rs`
is a genuine god-module, and it is also the repo's merge-conflict and review
hotspot.

### Measured baseline (2026-11-19)

- `src`: **100 files, 90 482 lines**, of which **~42 % is inline `#[cfg(test)]`**
  code (37 646 test / 52 836 production).
- Files that *look* like monsters but are **mostly tests** — **not a problem**:
  `agent/mod.rs` (50 prod / 2 994 test), `ai/markdown.rs` (165 / 2 657),
  `input/mod.rs` (922 / 1 148).
- The genuine outlier: **`src/app.rs` = 18 457 lines, ~13 444 production
  (≈ 25 % of *all* production code), 494 functions, 12 `impl` blocks.**
- Next largest *production* files (all plausibly cohesive single surfaces):
  `settings/mod.rs` ~2 886, `journal/parse.rs` ~1 541 (a parser — expected),
  `wizard/llm.rs` ~1 495, `tools/open_terminal.rs` ~1 187,
  `sidecar/searxng.rs` ~1 102, `notes.rs` ~1 021.

### Preliminary `app.rs` cluster map (line ranges, to be confirmed)

| Range | Concern | App-dependent? |
|---|---|---|
| 1–195 | `const`s, `GhostKeyAction` | no |
| 196–500 | terminal setup/teardown, signals, abnormal-exit & console guards (`capture_terminal_state`, `restore_terminal`, `install_*`) | no (OS-level) |
| 500–620 | modal structs: `Overlay`, `ModalTransition` | no |
| 624–1 236 | modal view structs + line composers: `UndoView`, `HistoryView`, `InfoView`, palette, `ResumeView` | no (pure fns) |
| 1 244–1 337 | recall helpers (`RecallDir`, `recall_push`/`recall_step`), `CompactionNote` | no |
| 1 338–2 520 | turn rendering: `apply_event_to_turn`, `head_lines`, wrap/width helpers, `TurnHead`, `compose_turn_head`, gate lines, `debug_assert_fit`, `compose_panel_header` | no (pure fns) |
| 2 653–2 741 | `CancelState` | no |
| 2 742–5 475 | `impl HumanLane` (**~2 700 lines — needs confirmation**) | partly |
| 5 476–9 010 | `impl App` #1: grid recovery, `submit_panel_line`, `compose_panel_view`, `run_builtin`/`apply_builtin`, `submit_ai_line` | yes |
| 9 011–10 140 | `PromptCapture`, `AiRow`, `LineSelection`, `LivePanelTurn` | no (render helpers) |
| 10 140–13 444 | `impl App` #2: `start_turn*`, `handle_turn_key`, `submit_lane_line`, `submit_compaction*`, `draw`, `open_info`/`handle_info_key`, `compose_overlay` | yes |
| 13 445–18 457 | `#[cfg(test)] mod tests` (~5 013 lines) | — |

Candidate seams implied by the map: `app/terminal.rs` (196–500),
`app/modal/*` (624–1 236), `app/overlay.rs`, `app/turn_render.rs`,
`app/panel.rs`, `app/lane.rs`, `app/recovery.rs` (recovery + `PromptCapture` /
`AiRow` / `LineSelection`), `app/builtins.rs` (dispatch), `app/input.rs`
(keys/paste), `app/draw.rs`.

## Acceptance criteria (for *this* card)

1. An audit report with: the re-measured baseline (prod vs test lines **per
   file**), the confirmed `app.rs` cluster map, and the ranking rationale.
2. A **ranked queue of extraction candidates**, each with: the proposed seam and
   module path; the exact symbols/line ranges it takes; why it is
   behaviour-preserving and how risky it is; the expected test/visibility
   fallout (`pub(crate)`, `use` re-exports).
3. An explicit **"leave alone" list** (long test modules, the parsers, single
   cohesive surfaces) so the audit generates no busywork.
4. Extraction candidates ordered **lowest-risk first**, so the first one can be
   attempted without touching the `App` internals it depends on.
5. A guardrail proposal so the tree does not re-rot (e.g. a soft *production*
   line threshold per file, and "a new concern gets its own module"), written up
   as a DC draft.
6. **No production code changed by this card.**

## Architecture

- `src/app.rs` is the subject; the audit reads it, it does not edit it.
- The repo already values seams: `AGENTS.md` § Portability Rules ("portable core,
  named seams"), DC-025 (tiers), `terminal/pty.rs`, `config`, `hud` are the model
  to imitate. `app.rs` is the one place that ignores its own philosophy.
- Tests live inline in `app.rs` (from ~13 445) and reach private items; an
  extraction must keep them compiling — expect `pub(crate)` promotions or
  `pub(crate) use` re-exports in `app.rs`.
- Tolerance note: inline `#[cfg(test)]` modules are **kept** (tests belong next
  to their subject). The audit measures production lines, not raw lines.

## Implementation plan

1. Re-measure: per-file prod/test split (`awk` over `#[cfg(test)]`) and record
   it in the report.
2. Confirm the `app.rs` cluster map, especially the `HumanLane` block (2 742–5 475)
   and the two `impl App` blocks.
3. Classify each cluster: pure (no `App`), render-only (reads a view struct),
   or `App`-coupled; rank by (risk × churn).
4. Write the report (`plans/` doc or the card body) and the queue of extraction
   cards (one card each, or one card with an ordered checklist — see open
   questions).
5. Draft the guardrail DC.

## Open questions

- **Queue shape**: one card per extraction, or one umbrella card with an ordered
  checklist? (One per extraction is more in keeping with "small cards", but
  the pure-function clusters could batch.)
- **Timing**: extractions should land *between* features, never during — the
  in-flight Phase-3 cards (095/112/113/136) and any UI work land heavily in
  `app.rs`. Confirm the audit may be produced now but the pulls deferred.
- **Guardrail**: is a soft production-line threshold wanted, and at what number
  (e.g. warn past ~2 000 prod lines/file)? Would it be enforced by a script or
  just a convention?
- **Delegation**: which model — this is analysis-heavy, no local model needed.

## Definition of done

- [ ] Audit report written (baseline + map + ranking + leave-alone list)
- [ ] Extraction queue created as task card(s), lowest-risk first
- [ ] Guardrail DC drafted
- [ ] No production code changed by this card
- [ ] Task card moved to `tasks/done/`

## References

- `AGENTS.md` § Portability Rules and § Reading Order
- `CONVENTIONS.md` § Workflow / Definition of done
- `DECISIONS.md` DC-025 (platform tiers), DC-050 (config parity)
- Cards 130 (panel compose cache) and 132 (split-panel `:copy`) — both touch the
  panel paths this audit would carve out; sequence extractions around them.
