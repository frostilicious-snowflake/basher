# 027 — Settings redesign: single-page panel, mouse everywhere

- **Type**: feature (UX redesign)
- **Depends on**: task 026 (hot-reload + honest detection are prerequisites)
- **Origin**: owner test report, 2026-11-06 — "the whole settings page is
  impossible to navigate, no mouse clicks, hard to understand what does what".
  Design approved in chat with ASCII mockups (2026-11-06); mockups live in
  `plans/027-settings-redesign.md`.

## Problem

- The wizard handles only `Event::Key`/`Event::Resize` — mouse events are
  discarded (`run_modal`, `_ => {}`), while the topbar is clickable (task 008).
- The wizard paints strings at hardcoded rows — no layout model, so nothing
  can be hit-tested for clicks.
- Later opens ("flip one setting") must walk Welcome → LLM → Tools → Prefs →
  Review → Finish; Ctrl+Q/Ctrl+C aborts and discards everything. There is no
  per-page save and no explicit Save/Cancel for later opens.

## Requirements

1. **First-run keeps the existing linear wizard** (Welcome → LLM → Tools →
   Prefs → Review → Done) — it is good for onboarding. Only later opens
   (`:settings`, topbar Settings click) switch to the new panel.
2. **Single-page settings panel** per the approved mockup: sections AI / Tools
   / Behavior, toggle chips `[ ON ]`/`[ OFF ]`, editable fields with inline
   status, sidecar status inline, explicit `Save`/`Cancel`.
3. **Mouse everywhere**: every row is clickable (toggle, edit, Test, Save,
   Cancel); hover highlights (same pattern as the topbar). Requires a shared
   pure layout function: render and hit-test derive from ONE model, never
   duplicate geometry.
4. **Keyboard parity**: ↑/↓ move focus, Enter toggles/edits/accepts, Tab next
   section, Esc cancels, Ctrl+Q quits the app (standard). Nothing mouse-only:
   every mouse action has a key.
5. **Hot-reload on Save** (task 026's machinery): Save applies the config live.
   Cancel discards. No restart ever needed.
6. **SearXNG inline status + Test** button with the v2 detection flow of task
   026 available from the panel (`Set up SearXNG…` opens the sub-flow).
7. Architecture: the modal becomes a **modular widgets layer** — one module per
   section, a common `SettingsRow` model (label, kind, action, state) shared by
   renderer + hit-test + key-handler. The existing `src/wizard/` screens remain
   for first-run; shared row/toggle rendering moves into reusable helpers.
8. Tests: layout/hit-map at several widths, key parity, Save/Cancel semantics,
   section rendering, integration with the task-026 sub-flow.
9. E2E PTY: mouse-click toggles + hover, keyboard parity, Save applies live
   (a new turn sees the change without restart), Esc cancels unchanged.

## Definition of done

- [x] Code implemented and run end-to-end (7/7 PTY smoke: `:settings` opens the panel, all sections render, shell intact after exit)
- [x] All tests pass; clippy + fmt clean (544 tests, +21)
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-026 — single-page settings panel vs wizard flow, explicit
      Save/Cancel semantics
- [x] Task card moved to `tasks/done/`

## Files

New `src/settings/` (panel + sections + layout model), `src/wizard/` (kept for
first-run; shared helpers extracted), `src/app.rs` (open path, hot-reload on
Save), `src/input/` (mouse routing into the modal).
