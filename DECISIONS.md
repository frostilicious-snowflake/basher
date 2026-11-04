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

## DC-012 — Default dark theme + first-run input hygiene

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: First run triage (task 003): the interface rendered white-on-white (every unmapped terminal color collapsed to `White`, fg *and* bg), the multi-second splash could be killed by the first typed keystroke, one failed launch permanently disabled it (`mark_seen()` written regardless of outcome), and keystrokes queued during the splash/exit screen leaked into the parent shell as type-ahead after restore — the reported "command bonker after exit".
- **Decision**: (1) Basher paints a **default dark theme everywhere** — `src/theme.rs`, Tokyo Night-inspired (`#1a1b26` bg / `#c0caf5` fg, full themed 16-color ramp); `Terminal` default colors map `NamedColor::Foreground`/`Background` and all dim/bright variants explicitly to the theme; a fixed white fallback is outlawed by unit tests. (2) **Input hygiene** — the splash opens with a 300 ms grace window that ignores all input, only real key events skip, and the seen-marker is written only when the splash actually completed; keystrokes typed while the splash is up are **buffered and forwarded into Basher's own PTY shell** when it starts (neither eaten nor leaked); before **every** terminal restore (quit, error, shell-exited screen) Basher drains pending crossterm events and flushes the kernel tty queue `libc::tcflush(TCIFLUSH)`, so no queued keystroke is ever executed by the parent shell.
- **Alternatives**: (A) Light theme — fails on the dev terminal profile and most users default to dark; rejected. (B) Mark the splash seen on any successful *process* start, skip animation as a config option — keeps the bug where a skip during startup disables the splash before the user ever saw it; rejected. (C) Leave exit-screen input queued and forward it to the parent shell on purpose (real terminals do accumulate type-ahead) — the type-ahead would run *unsolicited* in the user's shell, which is the reported bug; rejected for Basher's controlled-restore contexts (splash, exit screen, quit).
- **Consequences**: Everything Basher paints is legible by default on any terminal profile; first-run behavior is idempotent (the splash always plays once, then the user can type over it without losing text); nothing typed toward Basher escapes into the shell it was started from. Adds a unix-only direct dependency on `libc` (for `tcflush`); restore paths are leak-free by construction and covered by the PTY harness.

## DC-013 — PTY liveness via a dedicated exit channel; stderr to log; full env passthrough

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Second-run triage (task 004) at the owner's real 80x24 size: intermittent missing MOTD lines + missing prompt + "nothing happens when I press any button" (no key echo), garbled text after a failed command, and dark-on-dark typed text in the parent shell after exit. Instrumented traces proved the shell-exit check — `self.pty.receiver.try_recv()` matched on `Disconnected`, run every loop iteration — **consumed** any output chunk that arrived during a poll window before the drain loop fed it to the VT state machine: the first chunk of each burst (banner, prompt, key echo) was lost, timing- and size-dependently. Separately, the AI seam's `eprintln!` on the main thread interleaved byte-for-byte with ratatui frames, and Basher's SGR state survived into the parent shell. A latent defect: portable-pty 0.9 clears the child environment (only `SHELL` + explicitly set vars survive).
- **Decision**: (1) **Liveness is data-plane-free.** The PTY reader thread sends a one-shot `()` sentinel on a dedicated `mpsc` channel when it reaches EOF; `Pty::exited()` reads only that channel (`Ok(()) | Disconnected => true`), so no liveness check can ever consume shell output. A regression unit test asserts the exit check is side-effect-free with respect to the output channel. (2) **Main-thread stderr never touches the TUI screen.** A unix `dup2` guard in `main.rs` redirects fd 2 to `~/.local/state/basher/basher.log` for the app's lifetime and restores it on drop; best-effort (any failure leaves stderr untouched, never fatal). (3) **SGR state is reset on every restore path** — `ResetColor` + `SetAttribute(Attribute::Reset)` before `LeaveAlternateScreen` in the app (quit/error/shell-exited) and the splash — so the parent shell keeps its own colors. (4) **The shell child inherits the full parent environment** (`std::env::vars()` re-added after portable-pty's `env_clear`), with `TERM=xterm-256color` set last so it always wins.
- **Alternatives**: (A) Poll the output channel for `Disconnected` with a non-consuming check — std `mpsc` has no peek; any receiver is a consumer. Rejected. (B) `waitpid`/process-status polling for liveness — portable-pty's `Child` has no non-blocking status; would need a third thread. Rejected. (C) Silence the seam's `eprintln!` (no redirection) — treats the symptom; any future main-thread stderr (library warnings, debug prints) would garble the screen again. Rejected. (D) Keep portable-pty's minimal child env — the embedded shell is crippled (`cd ~`, user tools, locale all break); rejected.
- **Consequences**: Shell output is loss-free by construction (only the drain loop ever receives from the output channel); diagnostics are inspectable post-hoc in `basher.log`; the embedded shell behaves like a real login shell; exit is visually clean on any parent terminal. Cost: one extra mpsc channel, one file per run (append-only), and an env iteration at spawn — all negligible.
