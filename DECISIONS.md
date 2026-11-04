# DECISIONS.md — Architectural Decisions (ADR)

> Format: date / status / context / decision / alternatives / consequences. Binding. Never override a decision in code without writing a new ADR.

---

## DC-001 — Project name is Basher

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Projektet behöver ett namn. Directory är `basher`.
- **Beslut**: Basher. Lowercase in code/paths, capitalized in branding (`Basher`).
- **Konsekvenser**: UI copy uses "Basher". Binary name: `basher`.

## DC-002 — TUI-first for Linux, cross-platform target

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Should this be a shell replacement or a standalone TUI? Cross-platform eventually, Linux first.
- **Beslut**: Standalone TUI application (like `htop` or `nvim`) using ratatui. Looks and feels like bash with the familiar `user@device:$PATH` prompt. Not a shell replacement that runs inside an existing terminal emulator.
- **Alternativ**: Shell replacement (`exec bash -l` style) — simpler but less control over rendering and AI integration.
- **Konsekvenser**: ratatui + crossterm stack. User launches `basher` to get the experience. Can be set as default shell later if desired.

## DC-003 — Shell-first command execution

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: How to distinguish real commands from AI queries?
- **Beslut**: Always try the local shell first. If the command exits successfully, show the output. If it fails (command not found, non-zero exit), fall back to the LLM. Simple, fast for known commands, zero latency path for everyday use.
- **Alternativ**: Lexer-based detection, user confirmation prompt.
- **Konsekvenser**: Fast path is instant. Unrecognized input becomes an AI conversation. Destructive command safety is a user-configurable concern (system prompt + approval flow), not part of core detection.

## DC-004 — Tech stack: Rust + ratatui + crossterm

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Language and TUI framework choice.
- **Beslut**: Rust with ratatui for rendering, crossterm for terminal I/O. OpenAI-compatible API for LLM integration (other providers planned later). JSON config file at `~/.config/basher/config.json`.
- **Alternativ**: Go + bubbletea, Python with textual, Node with ink.
- **Konsekvenser**: Compile times, learning curve for Rust newcomers. But: performance, safety, no runtime dependencies, excellent TUI ecosystem.

## DC-005 — MCP-style tool system for AI agent

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: How should the LLM interact with external capabilities?
- **Beslut**: MCP-style tool system. The LLM agent has access to tools including Open Terminal (shell execution), SearXNG (web search), Crawl4AI (web fetch), and Basher self-management. Tools can be embedded services or external/optional.
- **Konsekvenser**: Clean extensibility. Each tool is a separate concern. Users enable/disable tools in config.

## DC-006 — Configuration: JSON, not TOML or YAML

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Config file format and location.
- **Beslut**: JSON config at `~/.config/basher/config.json`. The config directory also serves as the base for future features (skills subfolder, etc.). Simple, universally parseable, no external dependencies.
- **Alternativ**: TOML (saldo uses it), YAML, environment variables only.
- **Konsekvenser**: No comments in JSON (known limitation). But simplicity wins for a config file that users may edit manually.

## DC-007 — 100% English for all development work

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Saldo mixes Swedish and English; synaps uses Swedish for UI but English for code. Basher will be used internationally.
- **Besjut**: All development work is in English: code, comments, commit messages, documentation, task cards, conventions, decisions. No Swedish.
- **Konsekvenser**: No dual-language maintenance burden. Easier to onboard contributors.

## DC-008 — Token tracking via scripts/tokens.py

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Need cost awareness and debugging data for AI usage. Inspired by synaps' token counter approach.
- **Beslut**: `scripts/tokens.py` reads opencode's SQLite database, aggregates tokens per session/model/provider, classifies local vs. cloud, and writes `data/tokens.json`. Run at the end of every session.
- **Alternativ**: No tracking, manual logging, external analytics.
- **Konsekvenser**: Zero overhead (read-only DB query). Provides transparency into AI costs and model usage patterns. Script is idempotent.

## DC-009 — Two documentation files, not three

- **Datum**: 2026-11-04
- **Status**: Beslutad
- **Kontext**: Synaps uses AGENTS.md + DECISIONS.md + HISTORY.md. Saldo uses AGENTS.md + BESLUT.md. How many process docs do we need?
- **Beslut**: Two files: `CONVENTIONS.md` (workflow, rules, token tracking, definition of done) and `DECISIONS.md` (architectural decisions). No separate HISTORY.md — git log + CHANGELOG.md cover session history.
- **Konsekvenser**: Less file sprawl, easier to maintain. Every session still gets logged in CHANGELOG.md `[Unreleased]`.
