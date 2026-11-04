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
- DC-011 — Basher built-in `:`-commands (intercepted before the shell)
- `tasks/002-onboarding-wizard.md` — Phase 2 onboarding wizard card (5-screen first-run setup)
- **Terminal backbone (task 001)**: full-screen ratatui TUI that is a real terminal — spawns `bash -il` in a PTY (`portable-pty`), feeds the byte stream into `alacritty_terminal::Term`, and renders the live cell grid. Forwards keys, handles resize (ratatui + PTY/SIGWINCH) and scrollback (10k-line grid buffer, wheel + Ctrl+Alt+arrows).
- Top HUD row: `basher v0.1.0` badge, live RAM (`VmRSS`), and a 1s-ticking `HH:MM:SS` clock.
- Animated skippable splash (ASCII particles + typewriter `basher`) with a first-launch marker file (`~/.config/basher/.seen-splash`) and `--splash` to replay.
- AI-fallback seam: detects the shell's `command not found` (exit 127) in the ANSI-stripped PTY output and calls a logging stub hook (`ai::seam::on_command_not_found`) — no LLM yet.
- PTY smoke-test harnesses (`scripts/smoke_test.py`, `scripts/smoke_interactive.py`).

### Session — 2026-11-04 (task 001: terminal backbone)

Built the Phase 1 backbone from scratch. All 13 implementation steps completed and
verified: `cargo build`/`cargo build --release` clean, `cargo clippy` clean, 13 unit
tests pass (RAM parsing, clock format, ANSI strip + `command not found` detection).
PTY smoke tests confirm a command runs end to end, the AI seam fires on a nonsense
command, tab-completion works, and a full-screen app (`less`) renders and returns to
the prompt. No `.unwrap()`/`.expect()` in production paths. `vim` is not installed in
the dev environment, so it was not smoke-tested (htop/less/top cover the full-screen
case; `less` verified). The AI seam is a stub (logs only) per the card.

### Planned

- Phase 1: Core TUI with ratatui
- Phase 2: Tool integrations
- Phase 3: Polish (streaming, themes, history)
- Phase 4: Advanced (skills, multi-provider LLM, cross-platform)
