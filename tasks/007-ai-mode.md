# 007 — AI-mode, 404 choice flow, quote interception, latency

- **Type**: feature + bugfix
- **Phase**: Phase 3 (polish/interaction) per roadmap phases
- **MODEL**: —
- **Origin**: owner request, 2026-11-06 (paste inspection + UX decisions; see
  `plans/007-ai-mode.md`, DECISIONS DC-020/DC-021)

## Description

Four user-visible changes, driven by defects the owner hit while using Basher
normally:

1. On `command not found`, stop silently auto-starting an AI turn; ask
   inline: `command not found: 'foo' — talk to the assistant? [y/N]`.
2. Intercept unmatched quotes (e.g. `what's the current folder`) before the
   shell swallows them into a PS2 continuation; offer the same choice flow.
3. Add a locked **AI-mode** (Ctrl+Space): everything typed goes to the AI;
   the agent runs real commands through its tools; the conversation persists;
   shell lines run between turns are injected as context; Basher renders the
   prompt row with a dim-red `(AI active)` prefix.
4. Show a Basher-drawn `(AI active)` badge while a turn runs.

Plus two investigated bugs from the owner's paste: empty `run_command`
output ("shell command output isn't being captured") and typing latency at
the prompt.

## Architecture

- `src/ai/filter.rs` — `LineFilter` (DC-019): must go from "drop 127 lines"
  to "hold the 127 line until the choice resolves; reveal in red on `n`".
- `src/ai/seam.rs` — 127 detection stays on the raw chunk path.
- `src/input/` (LineWatcher mirror, DC-018) — quote scanner for the pending
  line; new AI-mode editor reuses the mirror's disarm rules.
- `src/app.rs` — key routing (Ctrl+Space, choice keys), AI-mode state,
  turn-start behavior in AI-mode, badge drawing, no-expiry semantics.
- `src/topbar.rs` / overlay compose — `(AI active)` badge.
- LineFilter reveal path goes through `app::filter` feed → PTY-owned grid.

## Requirements

1. The 404 choice prompt must be neutral when the AI is disabled (no seam, no
   prompt). With the AI enabled, a 404 line may never auto-start a turn.
2. `n` reveals `bash: <cmd>: command not found` (red) exactly like the AI-off
   case; no turn starts; conversation state is not touched.
3. Quote interception never fires on balanced quotes or when the AI is off.
4. AI-mode: Enter never reaches the PTY while AI-mode is on; MCP/tool output
   renders as transcript steps; toggling off returns the live bash prompt.
5. The run_command empty-output bug is fixed at whichever layer loses it
   (sidecar HTTP response parsing vs Basher's `format_outcome`), verified by
   driving the sidecar API directly.
6. Typing latency fix is verified by measurement, not by speculation.

## Implementation plan

1. Investigation: sidecar `/execute` probe; fix the output loss layer.
2. Investigation: latency measurement; implement fix from findings.
3. `LineFilter` pending-127 state + reveal; wire the F1 choice prompt keys.
4. Quote scanner + F2 choice piggyback (shared flow).
5. AI-mode state, editor, prompt row, no-expiry + context injection (F3).
6. `(AI active)` badge (F4).
7. Per-chunk: unit tests; end: PTY smoke, CHANGELOG, tokens.

## Open questions

- Whether the choice prompt auto-times-out (e.g. after 30 s → treated as `n`)
  or waits forever. Default: waits.
- AI-mode input history recall (up-arrow) — Basher-side history list nice-to-
  have; defer.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (DC-020/021 — done)
- [ ] Task card moved to `tasks/done/`

## References

- `plans/007-ai-mode.md`; DECISIONS.md DC-016 (expiry semantics), DC-018
  (mirror interception), DC-019 (filter + overlay + commit); tasks/done/005
  (agent loop).
