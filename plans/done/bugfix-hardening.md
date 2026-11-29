# Plan — Bugfix / hardening sprint

> **Status: LANDED (2026-11-29).** Branch `sprint/bugfix-hardening` merged to
> `main` as `cd14b93` (no-ff) at 0.30.2. Ten cards, one version bump each. The
> owner chose to land without the manual Linux pass, so the tier-2 gate
> (macOS/Windows) stays open.

## Why

Ten cards on the board are fixes or hardening rather than new capability, and
they share no plan of their own. This plan is their sprint board: one branch
keeps `main` releasable while they land together (CONVENTIONS § Sprints).

## Cards (in order)

| # | Card | Type | Area |
|---|---|---|---|
| 133 | `Vendor::Apple` warns as dead code on Linux/Windows | bugfix | `src/sidecar/gpu.rs` |
| 135 | `:compress` / auto-compaction / Ctrl+K time out | bugfix | `src/llm/`, `src/agent/compaction.rs` |
| 127 | A bracket-paste during a turn lands in the lane, or is refused | bugfix | `src/app.rs`, `src/app/input.rs` |
| 128 | The stale-Enter gate must show the text it will send, or refuse | bugfix | `src/app.rs`, `src/app/input.rs`, `src/input/intent.rs` |
| 129 | The grid-recovery fallback anchor must not trust a `$ ` inside typed text | bugfix | `src/app/recovery.rs` |
| 155 | The stale-Enter gate must not misfire on a one-burst line + Enter | bugfix / dismissal | `src/app/recovery.rs` |
| 161 | Basher's "here" can disagree with the shell's cwd | research → bugfix | `src/app.rs`, `src/ai/session.rs`, `src/agent/prompt.rs` |
| 130 | The panel must compose its body once per change | perf | `src/app.rs`, `src/app/panel.rs` |
| 136 | Check free disk before a model download | feature | `src/sidecar/`, `src/wizard/` |
| 168 | Short-lived notices ride their own row, coloured by kind | bugfix | `src/hud/strip.rs`, `src/app/draw.rs`, `src/theme.rs` |

Landed (one version bump per card):

- [x] 133 — `[sidecar]` fix the inverted dead-code guard on `Vendor` (0.29.4)
- [x] 135 — `[llm]` give the compaction summary a generation-sized budget (0.29.5)
- [x] 127 — `[input]` route a mid-turn paste to the lane or refuse it with a notice (0.29.6)
- [x] 128 — `[input]` show the exact text in the stale-Enter ask gate (0.29.7)
- [x] 129 — `[app]` harden the grid-recovery fallback anchor against a wrapped continuation (0.29.8)
- [x] 155 — `[app]` settle a bursted stale Enter before asking (0.29.9)
- [x] 161 — `[ai]` always tell the model the current working directory (0.29.10)
- [x] 130 — `[app]` cache the panel's committed-history compose once per change (0.29.11)
- [x] 136 — `[sidecar]` refuse a managed download that cannot fit the disk (0.30.0)
- [x] 168 — `[hud]` move the short-lived notice to its own row, with kinds (0.30.2)

Order notes:

- **133 and 135** are isolated and can go first.
- **127 → 128** both touch the paste / Enter gate in `src/app.rs`.
- **129 → 155** both touch `src/app/recovery.rs` (155's settle-retry reuses the
  recovery path 129 hardens).
- **161** is research-first; **155** may close as a dismissal — both say so in
  the card.
- **136** is the only `y` bump (a feature); the rest are `z`.

## Definition of done (plan)

- [x] Each card implemented and verified (`cargo test --bin basher`,
      `cargo fmt --check`, the touched `scripts/smoke_*.py`), committed with its
      version bump and CHANGELOG `[Unreleased]` bullet, and its card moved to
      `tasks/done/`.
- [x] The branch pushed after every card, and `main` merged into it per card
      (CONVENTIONS § Sprints).
- [x] Landed on the owner's instruction without the manual Linux pass;
      macOS/Windows remain the tier-2 gate.
- [x] Plan moved to `plans/done/`.

## References

- `CONVENTIONS.md` § Sprints, § Hard Rules, § Definition of Done.
- `AGENTS.md` § Versioning, § Portability Rules.
