# 070 — The turn's prompt stays visible and the reasoning marker is clickable

- **Type**: bugfix
- **Phase**: Phase 4
- **Origin**: owner report (2026-11-13): "om jag skrev en prompt som AI:n
  snappade upp så försvinner min prompt medan AI:n resonerar. Den kommer
  tillbaka senare. Men under tiden AI tänker så kan man inte se vad man själv
  skrivit. Dessutom kan man inte trycka på 'Reasoning' och få fram reasoning
  tracen."

## Description

Two user-facing gaps in the inline turn transcript:

1. **The submitted prompt is not on screen while a turn runs.** On the
   shell-prompt interception path the typed line is erased with KILL_LINE
   (Ctrl+U) before `start_turn`, and on the AI-mode path the editor row is
   not painted while a turn is active (`compose_ai_row_view` returns `None`).
   The committed scrollback transcript (`commit_transcript`) also rebuilds
   the body from `head_lines` + answer only, so the prompt is never in the
   committed text. The user's own words vanish for the whole turn.
2. **The `> Reasoning…` marker cannot be clicked.** Every mouse event is
   dropped while a turn runs (`Event::Mouse` gated on `app.turn.is_none()`),
   and `handle_turn_key` only accepts Tab (toggle) and Esc (stop). The
   reasoning text can only be revealed with the keyboard.

Acceptance criteria:

- During a turn the user's submitted prompt is the first line of the inline
  transcript, in a style that cannot be mistaken for the shell prompt,
  followed by the `> Reasoning…` marker.
- The committed scrollback transcript starts with the same prompt line.
- The side-panel transcript stays consistent (panel turns already show
  `> {prompt}`; no duplication).
- A left click on the `> Reasoning…` line toggles the streamed reasoning
  text exactly like Tab. Tab keeps working.
- While a turn runs, mouse input still reaches the topbar, the side panel,
  and the inline transcript overlay, and is still forwarded to full-screen
  apps (DC-022/DC-047) — no regression.

## Architecture

- `src/app.rs` — `TKind` (new `Prompt` variant), `head_lines` (new first
  parameter), `ActiveTurn` (new `prompt` field), `start_turn_inner` (capture
  the raw input before shell-context injection), `compose_overlay`
  (marker-position-aware spinner swap / reasoning splice, `Overlay` gains
  `reasoning_row`), `commit_transcript` (prompt in the committed body),
  `panel_body_lines` / `push_panel_turn` (prompt via `head_lines`, no
  separate prompt line), the event-loop mouse arm (ungated, reasoning-row
  hit-test), `draw` (stores the composed reasoning-row geometry, the
  `hovered`-pattern).
- DC-019 (inline transcript shape), DC-022 (mouse priority), DC-045 (the
  two transcript surfaces agree), DC-048 (side panel), DC-047 (app owns the
  screen in app mode).

## Requirements

1. `ActiveTurn.prompt: String` — the line the user submitted, before
   shell-context injection; for panel turns it equals the panel prompt.
2. `head_lines(prompt, …)` emits `> {prompt}` (`TKind::Prompt`, accent
   style, the panel's existing prompt style) as the first line when the
   prompt is non-empty.
3. `commit_transcript` includes that line in the committed body.
4. The inline overlay and the panel body do not render the prompt twice.
5. The `> Reasoning…` line (spinner state included) is a left-click target
   that toggles `turn.reasoning_expanded`; Tab is unchanged.
6. Mouse events are routed during a turn: topbar, panel, overlay hit-test,
   and forwarding to mouse-tracking apps all keep their documented
   behaviour.
7. Unit tests: prompt-first head/transcript composition; reasoning-row
   hit-test. End-to-end: a stub-LLM probe shows the prompt + marker during
   a turn and reveals the reasoning on click/Tab.

## Implementation plan

1. Add `TKind::Prompt` + `style_for` arm (panel prompt accent style).
2. Extend `head_lines` with the prompt parameter; update every call site
   (overlay, commit, panel body, panel history, tests).
3. Store `prompt` on `ActiveTurn` in `start_turn_inner`; thread it through.
4. Make the overlay/panel composition marker-position-aware (spinner swap
   and reasoning splice target the `Reasoning` line, not index 0/1).
5. Expose the reasoning row on `Overlay`/`PanelView`; store absolute screen
   rows on `App` in `draw`.
6. Ungate the mouse arm; add the reasoning-row left-click toggle (overlay +
   panel).
7. Tests (unit + pyte probe), CHANGELOG, DC-060, docs.

## Open questions

- None. A dim `› ` prefix was considered; the panel's existing `> {prompt}`
  accent style was kept so the two transcript surfaces stay identical
  (DC-045).

## Definition of done

- [x] Code written and run (probe: prompt + marker visible during a turn;
      click/Tab reveals the reasoning)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-060)
- [x] Task card moved to `tasks/done/`

## Verification

- `cargo test`: 1190 passed, 0 failed, 2 ignored (4 new tests: prompt-first
  head lines, prompt-first committed body, and the two marker-row screen
  mappings).
- `scripts/probe_turn_prompt_click.py` (new, stub LLM): prompt + `> Reasoning`
  marker visible **during** the turn; a left click on the marker row reveals
  the streamed reasoning; Tab collapses it again; the committed transcript
  keeps the prompt line before the answer. 4/4 checks.
- Smokes: `smoke_ai_output.py` 5/5, `smoke_app_mode.py` 15/15,
  `smoke_chrome.py` 4/4, `smoke_mobile_ux.py` — the same 9 environment
  failures as the untouched baseline (ghost real-config, ring gauge, quote
  timing), no new failures.

**Completed 2026-11-13.**

## Review follow-up (2026-11-13, found while reviewing the implementation)

- The AI-mode path echoed the submitted line into the grid *and* added it to
  the transcript, so the committed scrollback showed the user's prompt twice
  (`PROMPT> line`, then `> line`). The probe only covered the shell-prompt
  path and only searched for the first occurrence, so it could not see this.
  `submit_ai_line` no longer echoes; the commit replaces the prompt row exactly
  like the shell-prompt path. Re-verified with a pyte probe in AI mode
  (Ctrl+Space, Enter as `\r`): one occurrence, and the transcript lands on the
  prompt row.
- While a turn ran, the ungated mouse arm also forwarded clicks and motion into
  a mouse-tracking app's PTY — a new way to interfere with the app the turn is
  driving. Only the wheel is forwarded now (`forwards_to_a_running_turn`,
  unit-tested); Basher's own surfaces stay live. Recorded as a DC-060
  amendment.
- `cargo test`: 1194 passed, 0 failed, 2 ignored (1 new test).
  `cargo fmt --check` clean. `probe_turn_prompt_click.py` 4/4,
  `smoke_ai_output.py` 5/5, `smoke_app_mode.py` 15/15.
