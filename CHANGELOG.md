# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to semantic versioning.

## [Unreleased]

### Added

- Project initialized with TUI vision: bash-like terminal with AI fallback
- Shell-first command execution strategy
- MCP-style tool system (Open Terminal, SearXNG, Crawl4AI)
- Onboarding wizard and settings page planned
- Token tracking via `scripts/tokens.py`
- DC-010 — PTY-based terminal emulation (Basher is a real terminal emulator, not a command runner)
- `tasks/001-terminal-backbone.md` — Phase 1 backbone card (PTY terminal + HUD + splash + AI seam)
- All process docs and templates normalized to English

### Planned

- Phase 1: Core TUI with ratatui
- Phase 2: Tool integrations
- Phase 3: Polish (streaming, themes, history)
- Phase 4: Advanced (skills, multi-provider LLM, cross-platform)
