# 022 — Steerable, visible compaction

- **Type**: feature (research pick #8, effort M)
- **Phase**: medium
- **Context**: compaction is the #1 silent failure mode of 2026 agent CLIs — summaries
  that grow instead of shrink, bad timing, unrecoverable "chat too long" deaths.
  Users praise Claude Code's *steerable* compaction and Q CLI's visible meter, but
  nobody shows what the summary kept.

## Requirements

1. **Auto-compaction between turns only** (never mid-turn): when context usage
   crosses ~70%, the next turn start first compacts older turns into a summary
   message, then proceeds. The status meter (task 016) reflects the drop.
2. **Visible result**: a collapsible transcript line `┆ context compacted 14k→1.2k
   tokens — "<gist>"` (expandable to read the full summary, like the reasoning
   collapse). The gist is the first line of the summary.
3. **Manual steering**: `Ctrl+K` compacts now, with an optional steering phrase —
   a mini prompt row `compact ▸ _` accepts free text ("focus on the Makefile work,
   drop the test debugging") that biases the summary instruction. Empty steering =
   default summary.
4. Compaction replaces the oldest messages in `ConversationState` with the summary
   (keep the most recent K turns verbatim); the full history stays in the session
   file so `:undo`-style recovery and resume see everything.
5. Failure handling: if the summary call fails, skip compaction (turn proceeds),
   show a notice, retry next threshold crossing — never block the turn.
6. Tests: threshold logic, message replacement shape, gist extraction, steering
   plumbing, failure path, status meter updates.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## Files

`src/ai/session.rs` / `src/agent/mod.rs` (message compaction), `src/app.rs`
(threshold + UI), `src/llm/` (summary call), `src/ai/persistence.rs`.
