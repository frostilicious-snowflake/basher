# 016 — Status strip: mode · context meter · cost · cwd

- **Type**: feature (research pick #2, effort S)
- **Phase**: quick win; do early
- **Context**: research found "knowing what's happening" is the most-requested
  visibility feature across AI CLIs; competitors bury it behind `/context` commands.

## Requirements

1. A 1-line always-visible strip (bottom row of the TUI, below the HUD — or merged
   into the HUD row if space allows): `basher  ai:OFF  ctx ▓▓░░ 34%  $0.12  ~/dev/basher`.
2. `ai:ON` flips color in AI-mode (reuse the DC-021 dim-red); context ring reuses
   `hud::ring` and turns amber >70%, red >90% (compaction warning hooks into task
   022 later); cost ticks up per turn (token usage from the LLM client response —
   verify what the llm client exposes; if usage is unavailable for a provider,
   show a dim `—`); cwd from the PTY `/proc` readlink, shortened (`~/…`).
3. Git branch is **out of scope** (owner: not a coding harness) — do not add it.
4. The strip must not steal a row from the terminal grid in a way that shifts the
   shell's view mid-session — prefer the existing HUD row layout (the topbar already
   reserves row 0; evaluate whether the strip is a second reserved row or merges
   into the topbar; document the choice).
5. Update cadence: HUD tick (1 s) for clock/cwd; per-event for mode/cost/ctx.
6. Tests: strip rendering in each state (AI on/off, turn running, no cost data),
   truncation on narrow terminals, tick cadence.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (not contentious — documented in the CHANGELOG entry)
- [x] Task card moved to `tasks/done/`

## Files

`src/hud/` (new strip module), `src/app.rs` (layout, state plumbing),
`src/llm/` (usage extraction if missing).
