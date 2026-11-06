# 015 — SearXNG: guided install + wiring

- **Type**: feature (onboarding)
- **Phase**: anytime; small
- **Context**: the `web_search` tool already exists (DC-005, `src/tools/web_search.rs`,
  wizard-toggleable at `config.tools.searxng`). What's missing is a guided way to get
  a SearXNG instance running and wire `base_url` — today the user must hand-roll it.

## Requirements

1. A guided setup (wizard Tools page action, e.g. "Set up SearXNG…"): detect an
   existing instance first (`localhost:8080`, config value) with a health probe
   (`/search?q=test&format=json`), and offer to reuse it.
2. Offer install paths (user-consented, commands shown before running): a docker
   compose snippet (preferred if docker exists) or a uv/pipx venv install. Keep it
   minimal and idempotent; never auto-run without showing the commands.
3. On success: write `tools.searxng.base_url` (and enable it) into `config.toml`,
   register the tool, and show a success notice with a one-line test search.
4. Failure paths (no docker, port busy, probe fails) produce clear messages and
   leave config untouched.
5. Tests: detection probe (stub HTTP), config write, idempotency (re-run detects
   existing), wizard row integration.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (none needed — no
      contentious decision; see the 2026-11-06 session note)
- [x] Task card moved to `tasks/done/`

## Files

`src/wizard/tools.rs`, new `src/setup/searxng.rs`, `src/config/mod.rs`.
