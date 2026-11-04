# DECISIONS.md — Architectural Decisions (ADR)

> Format: date / status / context / decision / alternatives / consequences. Binding. Never override a decision in code without writing a new ADR.

---

## DC-001 — Project name is Basher

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: The project needs a name. The directory is `basher`.
- **Decision**: Basher. Lowercase in code/paths, capitalized in branding (`Basher`).
- **Consequences**: UI copy uses "Basher". Binary name: `basher`.

## DC-002 — TUI-first for Linux, cross-platform target

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Should this be a shell replacement or a standalone TUI? Cross-platform eventually, Linux first.
- **Decision**: Standalone TUI application (like `htop` or `nvim`) using ratatui. Looks and feels like bash with the familiar `user@device:$PATH` prompt. Not a shell replacement that runs inside an existing terminal emulator.
- **Alternatives**: Shell replacement (`exec bash -l` style) — simpler but less control over rendering and AI integration.
- **Consequences**: ratatui + crossterm stack. User launches `basher` to get the experience. Can be set as default shell later if desired.

## DC-003 — Shell-first command execution

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: How to distinguish real commands from AI queries?
- **Decision**: Always try the local shell first. If the command exits successfully, show the output. If it fails (command not found, non-zero exit), fall back to the LLM. Simple, fast for known commands, zero latency path for everyday use.
- **Alternatives**: Lexer-based detection, user confirmation prompt.
- **Consequences**: Fast path is instant. Unrecognized input becomes an AI conversation. Destructive command safety is a user-configurable concern (system prompt + approval flow), not part of core detection. **Refined by DC-010**: "shell-first" is implemented as a real PTY terminal (not a per-command runner), and the AI-fallback trigger is the shell's `command not found` (exit 127) specifically — not any non-zero exit.

## DC-004 — Tech stack: Rust + ratatui + crossterm

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Language and TUI framework choice.
- **Decision**: Rust with ratatui for rendering, crossterm for terminal I/O. OpenAI-compatible API for LLM integration (other providers planned later). JSON config file at `~/.config/basher/config.json`.
- **Alternatives**: Go + bubbletea, Python with textual, Node with ink.
- **Consequences**: Compile times, learning curve for Rust newcomers. But: performance, safety, no runtime dependencies, excellent TUI ecosystem.

## DC-005 — MCP-style tool system for AI agent

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: How should the LLM interact with external capabilities?
- **Decision**: MCP-style tool system. The LLM agent has access to tools including Open Terminal (shell execution), SearXNG (web search), Crawl4AI (web fetch), and Basher self-management. Tools can be embedded services or external/optional.
- **Consequences**: Clean extensibility. Each tool is a separate concern. Users enable/disable tools in config.

## DC-006 — Configuration: JSON, not TOML or YAML

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Config file format and location.
- **Decision**: JSON config at `~/.config/basher/config.json`. The config directory also serves as the base for future features (skills subfolder, etc.). Simple, universally parseable, no external dependencies.
- **Alternatives**: TOML (saldo uses it), YAML, environment variables only.
- **Consequences**: No comments in JSON (known limitation). But simplicity wins for a config file that users may edit manually.

## DC-007 — 100% English for all development work

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Saldo mixes Swedish and English; synaps uses Swedish for UI but English for code. Basher will be used internationally.
- **Decision**: All development work is in English: code, comments, commit messages, documentation, task cards, conventions, decisions. No Swedish.
- **Consequences**: No dual-language maintenance burden. Easier to onboard contributors.

## DC-008 — Token tracking via scripts/tokens.py

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Need cost awareness and debugging data for AI usage. Inspired by synaps' token counter approach.
- **Decision**: `scripts/tokens.py` reads opencode's SQLite database, aggregates tokens per session/model/provider, classifies local vs. cloud, and writes `data/tokens.json`. Run at the end of every session.
- **Alternatives**: No tracking, manual logging, external analytics.
- **Consequences**: Zero overhead (read-only DB query). Provides transparency into AI costs and model usage patterns. Script is idempotent.

## DC-009 — Two documentation files, not three

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Synaps uses AGENTS.md + DECISIONS.md + HISTORY.md. Saldo uses AGENTS.md + BESLUT.md. How many process docs do we need?
- **Decision**: Two files: `CONVENTIONS.md` (workflow, rules, token tracking, definition of done) and `DECISIONS.md` (architectural decisions). No separate HISTORY.md — git log + CHANGELOG.md cover session history.
- **Consequences**: Less file sprawl, easier to maintain. Every session still gets logged in CHANGELOG.md `[Unreleased]`.

## DC-010 — PTY-based terminal emulation (real terminal, not a command runner)

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: The core UX goal is that Basher feels *exactly* like the underlying command line. `ls`, `sudo ls` (with a live password prompt), `vim`, `htop`, interactive TUI apps, tab-completion, and history must all behave as they do in a real terminal. The original plan (task 004) proposed spawning `bash -c "command"` per command and capturing stdout/stderr. That provides no TTY: `sudo` cannot prompt for a password, interactive programs cannot render, and there is no readline/history/completion. It cannot meet the requirement.
- **Decision**: Basher is a **real terminal emulator**, not a command runner. It spawns the user's shell as an **interactive login shell** (`bash -il`) inside a **PTY** (via `portable-pty`), forwards keystrokes into the PTY, feeds the PTY's byte stream into `alacritty_terminal::Term` (the VT100/xterm state machine), and renders the resulting cell grid with ratatui. The shell draws its own `user@device:path$` prompt and reads the user's real `~/.bashrc` (aliases, functions, colors) automatically. Basher layers its chrome (animated splash, top-right HUD) and its AI overlay on top without interfering with the shell.
- **Alternatives**: (A) `bash -c` per-command runner (plan task 004) — fast to build, but no TTY; breaks all interactivity and `sudo`. Rejected. (B) `wezterm-term` as the state machine — viable, but less mature than Alacritty's. Chose `alacritty_terminal`. (C) Embed an external terminal (`tmux`/`xterm`) — loses control over rendering and the overlay. Rejected.
- **Consequences**: The app is a terminal emulator at its core — more work than a command runner, but the hard part (VT parsing, PTY) is provided by mature crates. The AI fallback becomes a *rescue* triggered by the shell's `command not found` (exit 127) signature, not an interceptor (refines DC-003). **Supersedes** the plan's task 004 (`bash -c` dispatch). Adds dependencies: `portable-pty`, `alacritty_terminal`, `vte`. Rendering must be event-driven (redraw on output/keystroke/1s tick), not a fixed-FPS loop.

## DC-011 — Basher built-in `:`-commands

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Basher needs its own commands (e.g. `:settings` to re-open the onboarding wizard) that must not be forwarded to the shell — the shell would report "command not found" and the AI-fallback seam would fire.
- **Decision**: Input lines beginning with `:` are intercepted by Basher as **built-in commands** *before* being forwarded to the PTY shell, and are excluded from the AI-fallback seam. The first built-in command is `:settings` (re-open the onboarding wizard, pre-filled from the existing config). The set of built-in commands is extensible.
- **Alternatives**: Forward to the shell and catch the failure (flickers, wrongly triggers the AI seam); a dedicated keybinding (less discoverable than a typed command).
- **Consequences**: A small pre-dispatch check in the input path. Built-in `:`-commands are Basher's own extension surface and never reach the shell.
