# Plan 009 — Roadmap: bug fixes, chat UX, foundation, feature ladder

Owner-driven roadmap agreed 2026-11-06. Cards live in `tasks/`; this plan is the
sequencing and dependency record.

## Phase A — stability + direct UX complaints (do first)

| Card | What | Deps |
|---|---|---|
| 010 | Overlay-garbage hang bug (investigate-first) | — |
| 011 | Chat UX: input wrap + AI-output indent | — |
| 015 | SearXNG guided install + wiring | — |

## Phase B — foundation

| Card | What | Deps |
|---|---|---|
| 012 | Config layout + skills (AI-available recipes) | — |
| 013 | Journal + snapshot engine (terminal-undo foundation) | — |

## Phase C — undo + quick-win features

| Card | What | Deps |
|---|---|---|
| 014 | `:undo` UX + AI-usable undo tool | 013 |
| 016 | Status strip (mode · ctx · cost · cwd) | — |
| 017 | One-key "explain last output" | — |
| 024 | Transcript export (`:export`) | — |

## Phase D — the hero + history layer

| Card | What | Deps |
|---|---|---|
| 018 | Ghost-text NL→command | — |
| 019 | Fuzzy history picker | 013 |
| 020 | Session resume picker | — |
| 023 | NL→command memory | 018 + 013/019 |

## Phase E — trust + context management

| Card | What | Deps |
|---|---|---|
| 021 | Trust prefixes E/D/A + danger highlighting | — |
| 022 | Steerable, visible compaction | 016 (meter) |
| 025 | AFK mode | 021 |

## Deliberately deferred (owner agreement)

- Git integration anywhere (owner: "not a coding harness") — git appears only
  opportunistically inside features (e.g. /undo reverts via git when a repo exists).
- Shell integration (PS1 hooks for exit codes) — future card; 017/019 ship without
  exit codes for human commands until then.
- Plugin system — reserved folder only (task 012).

## Principles (from research, protected by owner)

One flat loop, one real shell, zero accounts, opt-in AI, inspectable state. No
multi-agent fleets, no plugin labyrinths, no opt-out AI.

## Addendum (2026-11-06, evening): tasks 026-027

Owner test report on the task-015 settings flow: five root causes confirmed
(no mouse in the wizard; config saved but never hot-applied; prompt advertises
unregistered tools; SearXNG detection too narrow + the stock 403 JSON-API trap;
hostile linear flow for quick tweaks). Task 026 = functional fixes (do first);
task 027 = the approved single-page settings redesign (plans/done/027). These slot
ahead of the Phase B cards.
