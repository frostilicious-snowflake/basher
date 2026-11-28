# Audit: readability & modularity — the `App` god-module

- **Card**: `tasks/142-readability-modularity-audit.md` (audit → outputs a plan).
- **Owner request** (2026-11-19): *"some files are thousands of lines long. Is
  that really optimal? Isn't it about time we created a card on auditing the
  codebase for readability, maintainability, modularity…?"* The owner drew the
  line at an **audit that outputs a plan**, *not* a big-bang rewrite.
- **This document moves no production code.** It measures, maps, ranks and
  queues; each extraction is its own card (`tasks/143-…` … `tasks/152-…`).
- **Guardrail**: `DECISIONS.md` **DC-106** (proposal) — "one concern, one
  module", plus a soft production-line ceiling so the tree does not re-rot.

> The question is not "are files too long" — length is a symptom. It is "does a
> file have one reason to change, and are its seams where the domain boundaries
> are". By that standard almost the whole tree is healthy. One file is not:
> `src/app.rs`.

## 1. Re-measured baseline (2026-11-19)

### Method

Per `*.rs` under `src/`, I split **production** lines from inline test lines:

- a line counts as **test** if it is inside a `#[cfg(test)]`-gated item — the
  conventional tail `#[cfg(test)] mod tests { … }` (which runs to EOF) **plus**
  any small `#[cfg(test)]` item earlier in the file (a test-only `use`/re-export
  or a test-only helper `fn`), whose span is brace-matched;
- everything else is **production**.

This matters: the naive rule "everything after the *first* `#[cfg(test)]` is
test" miscounts any file that has a test-only helper near the top. The card's
in-table figures for `agent/mod.rs` and `ai/markdown.rs` used that naive rule
and are **wrong** (see §1.2). The numbers below are the honest split.

Totals: **100 files, 90 448 lines — 55 753 production / 34 695 inline test
(≈ 38 % test).**

### 1.1 Per-file production / test split

Sorted by production lines, descending.

| prod | test | total | file |
|---:|---:|---:|---|
| 13410 | 5013 | 18423 | `src/app.rs` |
| 2880 | 1285 | 4165 | `src/settings/mod.rs` |
| 1787 | 1035 | 2822 | `src/ai/markdown.rs` |
| 1541 | 815 | 2356 | `src/journal/parse.rs` |
| 1495 | 595 | 2090 | `src/wizard/llm.rs` |
| 1187 | 1015 | 2202 | `src/tools/open_terminal.rs` |
| 1168 | 1876 | 3044 | `src/agent/mod.rs` |
| 1105 | 591 | 1696 | `src/wizard/tools.rs` |
| 1088 | 399 | 1487 | `src/sidecar/llamacpp.rs` |
| 1077 | 686 | 1763 | `src/sidecar/searxng.rs` |
| 1044 | 706 | 1750 | `src/setup/searxng.rs` |
| 1021 | 631 | 1652 | `src/notes.rs` |
| 936 | 296 | 1232 | `src/wizard/mod.rs` |
| 922 | 1148 | 2070 | `src/input/mod.rs` |
| 877 | 945 | 1822 | `src/journal/memory.rs` |
| 874 | 559 | 1433 | `src/llm/mod.rs` |
| 832 | 451 | 1283 | `src/sidecar/mod.rs` |
| 826 | 780 | 1606 | `src/journal/restore.rs` |
| 816 | 625 | 1441 | `src/journal/mod.rs` |
| 802 | 1115 | 1917 | `src/input/builtins.rs` |
| 802 | 419 | 1221 | `src/terminal/pty.rs` |
| 716 | 385 | 1101 | `src/setup/fetch.rs` |
| 667 | 395 | 1062 | `src/settings/subflow.rs` |
| 661 | 0 | 661 | `src/splash/mod.rs` |
| 614 | 255 | 869 | `src/config/mod.rs` |
| 605 | 162 | 767 | `src/sidecar/gpu.rs` |
| 547 | 335 | 882 | `src/input/shell_defs.rs` |
| 531 | 528 | 1059 | `src/input/intent.rs` |
| 516 | 574 | 1090 | `src/hud/strip.rs` |
| 495 | 202 | 697 | `src/sidecar/release.rs` |
| 449 | 397 | 846 | `src/agent/context.rs` |
| 427 | 338 | 765 | `src/export.rs` |
| 425 | 342 | 767 | `src/input/editor.rs` |
| 398 | 549 | 947 | `src/ai/persistence.rs` |
| 396 | 249 | 645 | `src/anim/mod.rs` |
| 382 | 285 | 667 | `src/settings/layout.rs` |
| 377 | 321 | 698 | `src/input/ghost.rs` |
| 372 | 149 | 521 | `src/hud/ram.rs` |
| 368 | 36 | 404 | `src/terminal/liveness.rs` |
| 350 | 235 | 585 | `src/tools/mod.rs` |
| 339 | 205 | 544 | `src/journal/snapshots.rs` |
| 330 | 98 | 428 | `src/wizard/review.rs` |
| 314 | 251 | 565 | `src/agent/compaction.rs` |
| 312 | 198 | 510 | `src/sidecar/uv.rs` |
| 308 | 506 | 814 | `src/hud/mod.rs` |
| 308 | 378 | 686 | `src/history/mod.rs` |
| 308 | 123 | 431 | `src/input/palette.rs` |
| 306 | 270 | 576 | `src/tools/notes.rs` |
| 303 | 0 | 303 | `src/main.rs` |
| 281 | 254 | 535 | `src/skills.rs` |
| 277 | 137 | 414 | `src/theme.rs` |
| 269 | 254 | 523 | `src/ai/trust.rs` |
| 263 | 176 | 439 | `src/ai/seam.rs` |
| 253 | 208 | 461 | `src/anim/transcript.rs` |
| 227 | 117 | 344 | `src/agent/events.rs` |
| 225 | 164 | 389 | `src/anim/clear.rs` |
| 225 | 125 | 350 | `src/terminal/shell_integration.rs` |
| 220 | 219 | 439 | `src/anim/modal.rs` |
| 220 | 114 | 334 | `src/wizard/job.rs` |
| 211 | 138 | 349 | `src/brand.rs` |
| 205 | 67 | 272 | `src/sidecar/fetch.rs` |
| 198 | 162 | 360 | `src/ai/capture.rs` |
| 195 | 364 | 559 | `src/agent/prompt.rs` |
| 194 | 70 | 264 | `src/widgets/combobox.rs` |
| 189 | 243 | 432 | `src/terminal/state.rs` |
| 189 | 142 | 331 | `src/ai/session.rs` |
| 185 | 264 | 449 | `src/tools/undo.rs` |
| 185 | 87 | 272 | `src/tools/fetch_url.rs` |
| 179 | 179 | 358 | `src/terminal/render.rs` |
| 166 | 32 | 198 | `src/sidecar/client.rs` |
| 162 | 267 | 429 | `src/anim/output.rs` |
| 162 | 179 | 341 | `src/anim/prompt.rs` |
| 162 | 100 | 262 | `src/i18n.rs` |
| 153 | 116 | 269 | `src/tools/web_search.rs` |
| 152 | 204 | 356 | `src/journal/retention.rs` |
| 145 | 118 | 263 | `src/anim/panel.rs` |
| 137 | 49 | 186 | `src/terminal/wake.rs` |
| 130 | 159 | 289 | `src/agent/subagent.rs` |
| 129 | 19 | 148 | `src/trace.rs` |
| 128 | 52 | 180 | `src/wizard/welcome.rs` |
| 126 | 79 | 205 | `src/sidecar/policy.rs` |
| 119 | 90 | 209 | `src/tools/basher.rs` |
| 117 | 105 | 222 | `src/ai/screen.rs` |
| 112 | 100 | 212 | `src/ai/filter.rs` |
| 90 | 83 | 173 | `src/tools/load_skill.rs` |
| 84 | 148 | 232 | `src/agent/transport.rs` |
| 81 | 65 | 146 | `src/tools/subagent.rs` |
| 80 | 317 | 397 | `src/agent/thread.rs` |
| 59 | 43 | 102 | `src/setup/llm.rs` |
| 56 | 40 | 96 | `src/agent/gate.rs` |
| 43 | 28 | 71 | `src/wizard/done.rs` |
| 37 | 0 | 37 | `src/error.rs` |
| 34 | 55 | 89 | `src/hud/ring.rs` |
| 17 | 0 | 17 | `src/hud/badges.rs` |
| 15 | 0 | 15 | `src/cli.rs` |
| 13 | 0 | 13 | `src/terminal/mod.rs` |
| 12 | 0 | 12 | `src/setup/mod.rs` |
| 12 | 0 | 12 | `src/ai/mod.rs` |
| 10 | 12 | 22 | `src/hud/clock.rs` |
| 6 | 0 | 6 | `src/widgets/mod.rs` |
| **55 753** | **34 695** | **90 448** | **100 files** |

### 1.2 What the numbers say

- **One genuine outlier.** `src/app.rs` is **13 410 production lines** — ≈ 24 %
  of all production code in the crate, and **2.6× the next largest file**. It
  also holds 494 functions, 12 `impl` blocks and the whole 5012-line inline test
  module. It is the repo's merge-conflict and review hotspot.
- **The rest of the tree is healthy.** The next-largest production files are
  single cohesive surfaces (`settings/mod.rs` the settings page;
  `journal/parse.rs` a parser; `wizard/llm.rs` the LLM step; `wizard/tools.rs`
  the tools step; `notes.rs` the notes store). See §4 for the leave-alone list.
- **Two card figures were wrong** (naive-split artefacts), corrected here:
  - `src/agent/mod.rs`: card said **50 prod / 2994 test**; the truth is
    **1168 / 1876**. The card's `50` came from the test-only re-export at line 51
    (`#[cfg(test)] pub use transport::MockTransport;`); ~1120 lines of real
    `Agent` code sit between it and the tail `mod tests`.
  - `src/ai/markdown.rs`: card said **165 prod / 2657 test**; the truth is
    **1787 / 1035**. A `#[cfg(test)]`-gated test convenience `fn parse` at line
    166 is followed by ~1600 lines of production renderer.
  - Neither changes the verdict — both are still normal single-surface files
    (1168 and 1787 production lines) — but the card should not be trusted as a
    prose source. The table in §1.1 supersedes it.

## 2. Confirmed `app.rs` cluster map

Line ranges confirmed by a brace-aware depth-0 scan (ranges are the item
extents; comment/doc lines attach to the item they describe).

| Range | Concern | Class |
|---|---|---|
| 1–82 | module doc + `use` imports | — |
| 84–171 | `const`s (poll/animation/panel/head budgets) | pure consts |
| 174–176 | `truncated_marker` (i18n string helper) | pure |
| 180–187 | `GhostKeyAction` (ghost-text accept/dismiss) | state (input) |
| 196–226 | `drain_pending_events`, `flush_stdin` (stdin plumbing) | OS seam |
| 231–495 | **terminal lifecycle**: `ORIGINAL_TERMIOS`, `capture_terminal_state` (+ non-unix no-op), `RESTORE_SEQUENCES`, `restore_terminal`, `write_stdout_bytes`, `install_abnormal_exit_guard`, `install_console_ctrl_handler`/`console_ctrl_handler` (windows), `terminate_process`, `install_signal_handler`, `sigint/sigterm/sighup/sigquit_handler` | OS seam (pure) |
| 500–560 | transcript state types: `ActivityEntry`, `DescribeState`, `TKind`, `TLine` | state |
| 571–621 | `Overlay` (+ `plain`/`boxed`), `ModalTransition` | model |
| 624–1232 | **modal / picker views + composers**: `UNDO_LIST_LIMIT`, `UndoView`, `UndoWarning`, `UndoAction`, `preview_to_lines`, `undo_warning_header`, `truncate_line`, `truncate_keep_tail`, `undo_warning_lines`, `undo_confirm_press`, `undo_view_lines`, `HistoryView` (+ impl), `InfoView`, `info_view_lines`, `palette_view_lines`, `history_view_lines`, `ResumeView`, `filter_resume_entries`, `resume_view_lines`, `resume_banner` | pure render |
| 1236–1240 | `trim_activity` | pure |
| 1244–1296 | recall helpers: `RecallDir`, `recall_push`, `recall_step` | pure |
| 1303–1320 | `CompactionNote` (+ impl) | state |
| 1338–2520 | **turn rendering**: `apply_event_to_turn`, `head_lines`, `turn_spinner_*`, `reasoning_head_line`, `wrapped_reasoning_lines`, `wrap_ansi_line`, `strip_ansi_text`, `display_len`, `consume_escape`, `flush_wrapped_word`, `error_of`, `write_clipboard`, `last_raw_lines`, `tail_line`, `stopped_line`, `auto_tag`, `afk_tag`, `auto_tag_style`, `head_line_to_line`, `approval_marker`, `approval_deferred_marker`, `approval_line`, `cell_width`, `str_cells`, `line_display_width`, `line_text`, `cells_to_spans`, `wrap_head_line`, `TurnHead` (+ impl), `compose_turn_head`, `lane_head_lines`, `queue_offer_line`, `compose_gate_lines`, `debug_assert_fit`, `truncate_with_marker`, `compact_count`, `context_label_for`, `compose_panel_header`, `empty_state_lines`, `style_for`, `death_reason` | pure render |
| 2528–2616 | **overlay geometry/draw**: `draw_overlay`, `overlay_area`, `overlay_anchor_row`, `overlay_anchor_clamped`, `overlay_reasoning_screen_row`, `panel_reasoning_screen_row` | pure render |
| 2625–2710 | **cancel bookkeeping**: `RunningCommand`, `CancelState` (+ impl), `StopVerb`, `stop_key_verb`, `cancel_kill_plan` | pure |
| 2712–2982 | **human lane**: `QUEUE_MAX`, `HUMAN_LEASE_FALLBACK`, `HumanLane` (+ impl), `should_drain_queue`, `LaneSubmit`, `lane_submit`, `HumanLease`, `LaneKey`, `lane_key_action`, `is_approval_answer_key`, `is_lane_edit_key`, `LaneEdit`, `lane_edit`, `lane_display`, `LANE_CURSOR` | pure |
| 2986–3148 | turn/panel state: `ActiveTurn`, `PaneFocus`, `PanelTurn`, `PanelView` | state |
| 3151–3476 | `struct App` — the god struct (326 lines of fields) | state |
| 3485–3531 | `pub fn run` | entry |
| 3534–4853 | `run_inner` — the event loop (1320 lines) | App core |
| 4859–5011 | choice models: `QuoteChoice`, `ExitChoice`, `GoChoice` + `*_line`/`*_decision`/`is_exit_word` | pure |
| 5020–5475 | geometry/routing/helpers: `MIN_GRID_DIM`, `ChoiceDecision`, `banner_enabled`, `splash_ending`, `terminal_area`, `grid_rect`, `panel_width`, `split_areas`, `MouseRoute`, `TopbarOutcome`, `route_mouse`, `is_selection_gesture`, `grid_point`, `forwards_to_a_running_turn`, `key_class`, `apply_turn_event`, `drain_events` | pure |
| 5477–8993 | `impl App` **#1**: topbar/scroll, panel open-*/edit/submit, history/resume/undo, ghost, ai-mode key, **builtin dispatch** (`apply_builtin`/`run_builtin`), cancel, `submit_ai_line`, `compose_ai_row_view` | App |
| 9007–9078 | `PromptCapture` (+ impl), `prompt_capture_plausible` | pure |
| 9084–9099 | `AiRow` (+ impl) | pure render |
| 9104–9233 | **grid recovery**: `RecoveredLine`, `recover_line_from_grid`, `prompt_prefix_len` | pure |
| 9243–9281 | `replay_splash_input`, `push_shell_log_entry` | pure |
| 9285–9310 | `ai_prefix_style`/`ai_cursor_style`/`ai_prefix`, `AiEditorLayout` | pure render |
| 9318–9481 | AI-mode editor rows: `ai_editor_layout`, `ai_editor_rows`, `editor_scroll_deficit`, `compose_ai_rows` | pure render |
| 9486–9517 | `paint_ai_row`, `paint_ai_row_buf` | pure render |
| 9522–9559 | `GhostView`, `paint_ghost_buf` | pure render |
| 9563–9574 | `panel_prompt_style` | pure render |
| 9579–9724 | selection: `LineSelection` (+ impl), `line_chars`, `cell_range_to_chars`, `line_selection_text`, `selected_line` | pure render |
| 9735–10069 | **panel compose**: `panel_body_window`, `panel_body_point`, `push_panel_turn`, `truncated_line`, `LivePanelTurn` (+ impl), `compaction_note_lines`, `push_live_panel_turn`, `push_panel_answer`, `push_panel_window`, `panel_input_line` | pure render |
| 10083–10151 | `paint_panel`, `context_usage` | pure render |
| 10153–13409 | `impl App` **#2**: `start_turn*`, `handle_turn_key`, lane methods, approval/go/afk, compaction, `end_turn`, `commit_transcript`, **`draw`**, info/palette, `compose_overlay`, `cleanup` | App |
| 13412–18423 | `#[cfg(test)] mod tests` (5012 lines) | test |

Corrections to the card's preliminary map: `impl HumanLane` is **24 lines**
(2742–2765), not ~2700 — the card's "2742–5475 impl HumanLane" was a line-range
guess, and that span is in fact a *mix* of free lane functions, state types
(`ActiveTurn`, `PanelTurn`, `PanelView`), geometry/route helpers and `drain_events`.
The two `impl App` blocks are **5477–8993** (3517 lines) and **10153–13409**
(3257 lines).

## 3. The extraction ranking (lowest risk first)

**Risk** = how much the moved code leans on `App` internals × how many app-local
types it drags × how much visibility churn it forces × how much the inline test
module reaches into it. **Churn** = how many call sites move. Because every moved
item is re-exported from `app.rs` (`pub(crate) use app::<mod>::*;`), call sites
and the `use super::*` test module keep compiling untouched — so churn is near
zero for *every* candidate and does not reorder the queue. The ordering is
therefore by **coupling**, and the pure, `App`-free clusters come first.

| # | Card | Seam → module | Coupling | Delegate |
|---|---|---|---|---|
| 1 | 143 | terminal lifecycle + stdin plumbing → `app/terminal.rs` | no app types | `swift` |
| 2 | 144 | human lane policy + `HumanLane` → `app/lane.rs` | no `App` | `swift` |
| 3 | 145 | `Overlay` + geometry/draw → `app/overlay.rs` | no `App` | `swift` |
| 4 | 146 | modal/picker views + composers → `app/modal/` | no `App` | `swift` |
| 5 | 147 | grid recovery + `PromptCapture` → `app/recovery.rs` | `TerminalState` | `swift` |
| 6 | 148 | panel + AI-mode render helpers → `app/panel.rs` | state types | `deepseek-cloud` |
| 7 | 149 | turn transcript rendering → `app/turn_render.rs` | state types | `deepseek-cloud` |
| 8 | 150 | built-in dispatch (`impl App`) → `app/builtins.rs` | `impl App` | `deepseek-cloud` |
| 9 | 151 | key/mouse routing (`impl App` + free helpers) → `app/input.rs` | `impl App` | `deepseek-cloud` |
| 10 | 152 | `draw` + paint (`impl App`) → `app/draw.rs` | `impl App` | `deepseek-cloud` |

Cards 1–7 move only free functions, `struct`s and `enum`s (plus the state types
they own) and add no `impl App`. Cards 8–10 carve methods out of the two
`impl App` blocks; they are behaviour-preserving because a Rust **inherent impl
may be written in any module of the crate** (`app/builtins.rs` can contain
`impl App { … }` with `use super::App;`), so no `impl` merge or trait is needed.

**Visibility fallout (applies to every card).** Moved items that are currently
private `fn`/`struct`/`enum` become `pub(crate)`; `app.rs` adds
`mod <name>;` + `pub(crate) use <name>::*;` (or a named list). The inline
`mod tests` opens with `use super::*;`, so it keeps seeing everything through
that re-export with **no test edits** — except where a test asserts on a *path*
or `#[must_use]`, of which there are none in `app.rs`'s tests today. Items that
are already `pub` (`quote_choice_line`, `is_exit_word`, `exit_choice_line`,
`go_choice_line`, `*_decision`, `QuoteChoice`, `ExitChoice`, `GoChoice`,
`ChoiceDecision`) keep `pub` and are re-exported with `pub use` so external
callers (`main.rs`, `smoke`-adjacent code) keep resolving.

Implementation timing: extractions must land **between** features, never during
— the in-flight Phase-3 cards (095/112/113/136) and the panel cards (130/132)
churn `app.rs`. See §6, open question 2.

## 4. Leave alone

The audit deliberately generates **no** cards for these — each is already one
surface with one reason to change, or its bulk is tests:

- **Long inline test modules** — tests belong beside their subject (card 142
  tolerance note). Not a smell: `ai/markdown.rs` (1035 test),
  `input/mod.rs` (1148), `input/builtins.rs` (1115), `agent/mod.rs` (1876),
  `hud/strip.rs` (574), `agent/thread.rs` (317).
- **The parsers** — expected to be dense and self-contained:
  `journal/parse.rs` (1541), `input/shell_defs.rs` (547), `input/intent.rs` (531),
  `ai/markdown.rs` (1787).
- **Single cohesive surfaces** — one page/step/store each, under or near the
  ceiling: `settings/mod.rs` (2880) and `settings/subflow.rs` (667) and
  `settings/layout.rs` (382), `wizard/llm.rs` (1495) / `wizard/tools.rs` (1105) /
  `wizard/mod.rs` (936), `tools/open_terminal.rs` (1187), `sidecar/searxng.rs`
  (1077) / `sidecar/llamacpp.rs` (1088) / `setup/searxng.rs` (1044),
  `notes.rs` (1021), `journal/memory.rs` (877) / `journal/restore.rs` (826) /
  `journal/mod.rs` (816), `llm/mod.rs` (874), `terminal/pty.rs` (802),
  `config/mod.rs` (614), `history/mod.rs` (308).
- **The `App` orchestration core** — `run_inner` (1320 lines) *is* the event
  loop; carving it further yields modules with the same single reason to change
  and a much worse call graph. Out of scope for this audit; revisited only if it
  grows. Same for `struct App`'s field block and `pub fn run`.
- **Small leaf modules** — `error.rs`, `cli.rs`, `trace.rs`, `brand.rs`,
  `hud/badges.rs`, the `anim/*` sprites; each well under the ceiling.

## 5. The queue

Ten cards, lowest-risk first (the table in §3). Each states its seam, the exact
symbols/ranges it moves, why it is behaviour-preserving, its risk, and its
visibility fallout:

`tasks/143-extract-app-terminal.md` · `tasks/144-extract-app-lane.md` ·
`tasks/145-extract-app-overlay.md` · `tasks/146-extract-app-modal-views.md` ·
`tasks/147-extract-app-recovery.md` · `tasks/148-extract-app-panel.md` ·
`tasks/149-extract-app-turn-render.md` · `tasks/150-extract-app-builtins.md` ·
`tasks/151-extract-app-input.md` · `tasks/152-extract-app-draw.md`.

Cards 1–7 are independent pure-function pulls and could in principle batch, but
the queue is **one card per extraction** (open question 1). A natural follow-on
(not carded here, to keep the queue tight) would fold the shared state types
(`ActivityEntry`, `DescribeState`, `TKind`, `TLine`, `ActiveTurn`,
`RunningCommand`, `CancelState`, `PaneFocus`, `PanelTurn`, `PanelView`,
`CompactionNote`) into `app/state.rs` once cards 148/149 exist; until then they
stay in `app.rs` and are re-exported.

**Landed 0.23.12 (card 154):** the seven types listed above moved to
`src/app/state.rs`, token-identically (`app.rs` 11 696 → 11 482); the constants,
the recall helpers and `CancelState` stayed behind. The two 151/152 nits were
fixed in the same card (the `draw()` doc comment, the `modal/{info,undo}.rs`
import spelling).

## 6. Open questions for the owner

1. **Queue shape** — *one card per extraction* (chosen; see §5) vs one umbrella
   card with an ordered checklist. One-per-extraction matches the repo's "small
   cards" rule and keeps each landing independently bisectable. **Ratified
   2026-11-19: as built (one card per extraction).**
2. **Timing** — the audit is produced now; the pulls should be **deferred to a
   quiet window** between features. Cards 095/112/113/136 are in flight and any
   UI work lands in `app.rs`; card 130 (panel compose cache) and 132 (`:copy`)
   touch the panel paths cards 148 would carve out. **Ratified 2026-11-19:
   defer to a quiet window between features.**
3. **Guardrail threshold** — DC-106 proposes a **soft 2000-production-line**
   ceiling, *warn-only*, measured excluding `#[cfg(test)]`. Enforced by
   convention first; a tiny script (a `scripts/` reader that re-runs the §1
   measurement) only if the owner wants CI teeth. **Ratified 2026-11-19: soft
   ≈2 000 lines, warn-only, convention-enforced (no script yet).**
4. **Docs-only versioning** — this card changes no production code. CONVENTIONS'
   DoD wants a version bump and a CHANGELOG line; the card's DoD does not.
   **Decided 2026-11-19: no version bump** (nothing a user can observe changes),
   but a one-line `[Unreleased]` session summary.
5. **`app/terminal.rs` home** — the card suggests a submodule of `app`. The crate
   already has `src/terminal/` (the PTY seam, DC-025). The block in question is
   the *App's* terminal lifecycle (raw mode, alternate screen, signal/exit
   guards), not the PTY seam, so **`src/app/terminal.rs`** keeps DC-025's
   `src/terminal/` a pure portability seam. **Adopted: `src/app/terminal.rs`.**

## 7. Guardrail

Adopted as **DC-106** in `DECISIONS.md` (*Accepted* 2026-11-19): *one concern, one
module* — a new responsibility gets its own file (and, for the shell, its own
file under `src/app/`), and a production file is expected to stay under a soft
2000-production-line ceiling; inline `#[cfg(test)]` modules do not count against
it. Warn-only; the ceiling is a smell detector, not a build gate.

## 8. Sprint board

**Branch**: `sprint/app-extraction`, opened 2026-11-19 off `main` and held per
`CONVENTIONS.md` § Sprints. One card at a time; commit and push after each; **sync
`main` into the branch after every card** (fetch, fast-forward `main` from
`origin/main`, merge `main` into the branch) so each conflict stays next to the
card that caused it; freeze at the end for the owner's three-platform compile
(Windows, macOS, Linux); then merge into `main` and delete the branch.

**Delegation** — which model *writes the move*, never who owns the card. The line
is the queue's own risk boundary: the small `App`-free moves go to **`swift`**
(local, mechanical, one at a time); the large clusters and the `impl App`
surgeries go to **`deepseek-cloud`** (volume and judgement).

Every card is verified here regardless of its writer: the symbol inventory before
versus after, the moved text byte-identical apart from indentation and module
path, `cargo test`, `cargo fmt --check`, and the `scripts/smoke_*.py` harnesses for
the touched surfaces. **Card 143 is the pilot** — drift there moves 144–147 to
`deepseek-cloud` as well. Cards 151/152 take a `glm-cloud` second opinion before
the freeze, because both are where DC-093 / DC-097 / DC-104 meet and a mis-split
hides in precedence rather than in a compile error.

| # | Card | Module | Risk | Delegate | Landed |
|---|---|---|---|---|---|
| 1 | 143 | `app/terminal.rs` | Low | `swift` | [x] |
| 2 | 144 | `app/lane.rs` | Low | `swift` | [x] |
| 3 | 145 | `app/overlay.rs` | Low | `swift` | [x] |
| 4 | 146 | `app/modal/` | Low–medium | `swift` | [x] |
| 5 | 147 | `app/recovery.rs` | Low–medium | `swift` | [x] |
| 6 | 148 | `app/panel.rs` | Medium | `deepseek-cloud` | [x] |
| 7 | 149 | `app/turn_render.rs` | Medium | `deepseek-cloud` | [x] |
| 8 | 150 | `app/builtins.rs` | Medium | `deepseek-cloud` | [x] |
| 9 | 151 | `app/input.rs` | Medium–high | `deepseek-cloud` | [x] |
| 10 | 152 | `app/draw.rs` | Medium–high | `deepseek-cloud` | [x] |

A card's `Landed` box is ticked in the same commit that pushes it to the branch.

**Status (2026-11-20): code complete, frozen.** All ten cards landed as
0.23.2–0.23.11 with the series' rules held (one bump each, a card per commit, the
suite at 1549/0/4 throughout, `main` merged in after every card). `src/app.rs`
fell **18 457 → 11 696 lines** across twelve new modules. The 151/152 cards'
second opinion returned **ship**; its two nits are pre-existing and deferred: the
`draw()` doc comment sits on `modal_transition` in `src/app/draw.rs` (it sat
there in `app.rs` too), and `modal/{info,undo}.rs` reach the parent by absolute
path instead of `super::`. The branch is frozen for the owner's three-platform
compile; merge with `--no-ff` and delete `sprint/app-extraction` only on their
go-ahead.
