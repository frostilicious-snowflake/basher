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

## DC-014 — Open Terminal as a Basher-managed bare-metal sidecar

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: The AI needs a shell to act in. Open Terminal (`open-webui/open-terminal`, MIT) is a self-hosted REST API giving an agent a shell + filesystem; it can run sandboxed (Docker) or bare-metal (host access).
- **Decision**: Basher runs Open Terminal **bare-metal** on the host (the AI acts on the user's real files — "your terminal"). Basher **owns its full lifecycle**: on first run it installs `uv` into a Basher-private location (non-negotiable; never the system PATH) and uses it to run a **pinned** `open-terminal` version via `uvx open-terminal@<pin>`; it allocates a **free port** (bind port 0), binds to `127.0.0.1`, generates a random API key, health-checks `GET /health`, stores runtime state (`~/.config/basher/open-terminal.json`), and tears the process down on exit. uv also manages the Python runtime, so no system Python dependency is assumed.
- **Alternatives**: Docker sandbox (isolates the AI from the user's real files — defeats Basher's "your terminal" identity); a system-wide `uv`/Python dependency (fragile, pollutes the user's environment); a fixed port 8000 (collides when busy). All rejected.
- **Consequences**: Reproducible, self-contained, zero user setup; the AI works on real files. Because the AI has the user's permissions, **read-only mode + destructive-command approval (DC-017) are mandatory**. A pinned version + health-check keep it robust; a private `uv` avoids polluting the system.

## DC-015 — Server-side native tool-calling agent loop

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Basher must feel as smooth as Open WebUI + Open Terminal.
- **Decision**: Basher is the **control layer** running a **server-side, multi-round, native tool-calling loop**: model → `tool_call` → Basher executes (via Open Terminal / tools) → result appended → model → … → final answer, **streaming structured events** (reasoning / tool_call / tool_result / content). Native function calling is required (no prompt-based fallback). The loop's natural terminator is the model returning a final answer; a **high, configurable ceiling** only guards against runaway loops. `run_command` waits inline briefly, then continues in the **background** with Basher polling `/process/{id}` — so there is **no hard command-duration limit**. A `spawn_subagent` tool offloads a self-contained sub-task to a fresh-context run of the same model + tools, returning a summary.
- **Alternatives**: A fixed low iteration cap (restricts real multi-step work — rejected); a per-command hard timeout (kills long builds/servers — rejected in favor of background + poll); prompt-based tool calling (unreliable — rejected).
- **Consequences**: Matches the proven Open WebUI UX; streaming + structured events power the collapsible reasoning trace. Requires a tool-capable model; Basher implements the orchestration and a robust event stream.

## DC-016 — Sticky AI conversation

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: How AI turns and shell turns interleave, and when the AI's context lives/dies.
- **Decision**: **Shell-first, always.** Each input is offered to the real shell first. A **real command** → shell turn, and it **exits AI mode and clears the AI context**. A **`command-not-found`** → AI turn that **continues** the current AI conversation (same context) or **starts** one. The AI conversation is therefore sticky: it persists across non-command inputs and ends the instant the user runs a real command.
- **Alternatives**: A dedicated AI mode with an explicit in/out toggle (more friction, less natural); clearing context every AI turn (loses multi-turn continuity). Both rejected.
- **Consequences**: A natural, intuitive boundary between shell and AI; a real command gives a large, free context release. Conversation text briefly passes through the shell, so the stray "command not found" line is suppressed while in AI mode.

## DC-017 — Read-only mode + destructive-command approval

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: The AI runs with the user's permissions (bare-metal Open Terminal). Safety controls are required.
- **Decision**: A **read-only mode**, toggled mid-conversation and shown in the topbar. When on, the AI may inspect and read but must not modify — enforced two ways (the system prompt *and* Basher blocking mutating tool calls such as `write_file` and heuristically-mutating `run_command`). Separately, a **destructive-command approval** prompt (`allow? [y/N/edit]`) fires before a heuristically-risky command, with a configurable policy: confirm-risky-only (default) / confirm-all / auto-approve.
- **Alternatives**: Relying on the model to be careful (not enforceable — rejected); a static denylist only (brittle — the heuristic + approval prompt are more robust).
- **Consequences**: A clear, visible safety switch plus a confirmation gate for dangerous actions. Requires a heuristic for "mutating/destructive" commands and two-layer enforcement (prompt + runtime block).

## DC-018 — Wizard skip semantics and modal integration

- **Date**: 2026-11-04
- **Status**: Decided
- **Context**: Task 002 left open questions: the exact representation of "Skip" (AI off), skip behavior on re-open, abort behavior on first launch, and how the wizard coexists with a running shell (`:settings`). DC-011 mandated interception of built-in `:`-commands but not the mechanism.
- **Decision**: (1) Skip writes `llm.mode: "disabled"` (a third mode value, not a separate flag) — pure-terminal Basher, no other field changes; on re-open (`--wizard` / `:settings`) Skip is an abort: the existing config is left untouched. (2) Aborting the first-launch wizard exits Basher quietly; the next launch re-runs it (no config file means no defaults-persisted state). (3) The wizard is a modal phase: standalone (own raw-mode + alternate-screen lifecycle, like the splash) before the shell starts on first launch / `--wizard`, and `run_modal` on the app's *own* ratatui terminal for the in-shell `:settings` case — no nested terminal state; the app's next frame repaints over it. (4) `:settings` interception mirrors the shell's readline line from forwarded keys (`input::builtins::LineWatcher`); on Enter with a `:`-prefixed line Basher swallows the Enter and sends readline kill-line (0x15) to erase the half-typed command, then runs the built-in. The mirror only tracks plain printable characters + Backspace and disarms on any other key, so it can miss but never falsely fire.
- **Alternatives**: An `llm.enabled: false` flag — two sources of truth for "is the AI on", rejected. Skip on re-open writing a disabled config — silently disables a configured AI, rejected. Buffered line editing in Basher (forward the line only on Enter) — breaks the shell's per-keystroke echo/readline, rejected. Nested alternate-screen enter/leave for the in-shell wizard — terminal-dependent behavior, rejected.
- **Consequences**: "AI off" is one enum value consumed everywhere (task 005's agent loop checks `llm.mode`); interception is safe by construction (miss ≠ misfire) at the cost of not intercepting after readline-history recall; the wizard never touches the PTY and both entry paths share one event loop (`run_modal`).

## DC-019 — Inline AI transcript (no panel) + 127-line filter + turn-end commit

- **Date**: 2026-11-05
- **Status**: Decided
- **Context**: Task 005's agent loop rendered its activity in a full-screen bordered panel anchored to the bottom of the viewport. The owner rejected this ("no new chat window"): the AI must read as if it is talking to the shell prompt, in the same emulator view. Two problems follow: (1) the shell's `bash: <cmd>: command not found` (exit-127) line is a transient artifact of the seam that would otherwise scroll into the scrollback as noise; (2) when a turn ends the transcript must *persist* in the scrollback, not vanish with the panel.
- **Decision**: Three coupled pieces. (1) **Output filter** (`ai::filter::LineFilter`): sits between the PTY reader and the VT *feed only*. When the AI is enabled it splits the byte stream into lines (on `\n` and `\r`), drops any complete line whose ANSI-stripped text contains `command not found`, and forwards every other byte byte-exact; a trailing partial line is held back (it may still become a needle line) and flushed each drain iteration so prompts/input show immediately; a safety valve flushes a >8 KiB no-newline buffer. The seam detector still receives the **raw** chunk, so detection is unaffected. When the AI is disabled the filter is a pure byte pass-through. (2) **Inline overlay**: the grid is always drawn. While a turn is active, a borderless paragraph of plain lines is rendered starting **one row below the shell's live cursor** (cursor row from `renderable_content().cursor.point` + `point_to_viewport` display-offset math, matching the existing cursor positioning). Content, top to bottom: a dim `> Reasoning…` marker (content hidden) iff any reasoning arrived, one `> {display} {✓|✗|…}` line per tool step (green/red/dim), one dim `· {note}` per notice, the streaming answer, and — while the approval gate is up — a reverse-video `allow? [y/N] <command>` as the final, never-capped line. At most as many lines fit between the anchor and the terminal bottom are shown, showing the **tail** (no scroll machinery). (3) **Turn-end commit**: in `end_turn`, before reclaiming state, the transcript is rebuilt from the turn's state (`transcript_lines`) and injected into the VT as `"\r\n"` + lines joined by `"\r\n"`, so it lands on the rows below bash's fresh prompt and scrolls naturally; then a lone `"\n"` is written to the PTY so bash executes an empty line and prints a **fresh prompt** below the transcript, preserving readline sync. A failed turn appends a persistent `> error: <reason>` line (replacing the old 1.5 s notice flash for turn errors). The `notice` mechanism is retained for unrelated messages.
- **Alternatives**: Keeping the bordered panel — rejected by the owner (a "chat window", not the shell). Filtering the needle at the PTY *input* side — the 127 line is shell **output**, so it must be filtered on the way to the VT, not dropped before the seam sees it. Injecting the transcript with cursor-addressing escape codes — rejected; the validated mechanism uses plain `\r\n` lines at the live cursor, no addressing. Scrolling the overlay — overkill while streaming; the tail suffices.
- **Consequences**: The AI is indistinguishable from a conversation at the prompt; the 127 artifact never reaches the grid when the AI is on; transcripts persist in scrollback with a clean prompt after each turn. The `expanded`/`PanelBlock`/`collapsed_trace_line`/`ai_panel_content` machinery and the Tab key are removed. The agent thread still performs no terminal I/O — all rendering and the commit stay in `app.rs`.

## DC-020 — Explicit choice on 404 / unmatched quotes (amends DC-016)

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: DC-016 made any `command not found` auto-start an AI turn. Normal use showed two problems: (1) the model regularly answers for typos the owner did not intend as AI requests — an unrequested LLM call whose output must then be dismissed; (2) natural-language input containing an **unmatched quote** (e.g. `what's the current folder`) never reaches the seam at all: bash opens a quote context, swallows Enter, and shows the PS2 continuation prompt — the session appears to hang (owner aborted with ^C). See task 007 / owner paste analysis 2026-11-06.
- **Decision**: The shell remains the default executor, but the AI gets input **only by explicit choice**. (1) On a detected 127 line, Basher shows an inline reverse-video choice `command not found: '<cmd>' — talk to the assistant? [y/N]`; yes starts/continues the AI turn; no reveals the suppressed `bash: …: command not found` line in red (exactly the AI-off behavior) and starts nothing. (2) When the submitted line has unbalanced quotes, bash is *not* handed the Enter: Basher intercepts it and shows the same choice flow (`unterminated quote … — talk to the assistant?`); declining releases a normal Enter so today's PS2/abort behavior is preserved. Balanced quotes are never intercepted. Both paths share the "not a valid shell command" decision machinery. This amends DC-016: the auto-AI 404 fallback is replaced by explicit opt-in.
- **Alternatives**: Keeping auto-AI with a wider/narrower trigger heuristic — same false-trigger problem, rejected. Routing unmatched quotes to the AI silently — same problem one level up, rejected. Only fixing quotes without revisiting 404 — leaves the false-trigger issue, rejected.
- **Consequences**: `LineFilter` must hold the 127 line until the decision resolves (it currently drops it silently) and reveal it in red on decline. Basher owns Enter forwarding for quote-suspect lines; the mirror's miss-≠-misfire rules apply (unbalanced-detect must be conservative; balanced quotes pass straight through, e.g. `echo "it's fine"`). Declining a 404 never touches AI conversation state.

## DC-021 — Locked AI-mode: Ctrl+Space toggle, sticky context, Basher-owned prompt

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: Task-007 owner decisions (question tool, 2026-11-06). The owner wants a deterministic way to talk to the terminal without losing context after real shell work; DC-016's expiry (any real command ends the conversation) made the assistant forget between shell steps. Tab is taken by shell tab-completion; PS1 injection for the AI-active marker was rejected (shell-history noise, bash-specific fragility).
- **Decision**: (1) An explicit **AI-mode** toggled at the prompt with **Ctrl+Space** (same key or Esc toggles back; only when a turn is not running). In AI-mode every submitted line goes to the AI; Enter never reaches the PTY. Real commands are executed by the agent through its own tools (owner: "real commands are passed to the shell, but the context is kept"), so the shell response shows up inline as normal transcript steps — one path, no Basher-side NL-vs-command heuristics. (2) While AI-mode is on the **conversation never expires**; at each turn start the shell lines the user ran since the previous AI turn (Basher's own input audit, not bash history files) and the current cwd are injected as context. (3) Basher renders the prompt row itself in AI-mode: a dim-red `(AI active)` prefix before the shell's prompt text plus a Basher line editor (printable + backspace tracking like the DC-018 mirror, cursor owned by Basher). Running turns (also outside AI-mode) show a Basher-drawn `(AI active)` badge in the overlay/topbar.
- **Alternatives**: A Basher-side natural-language/classifier routing each line — fragile duplicate of the model's judgment, rejected. PS1 injection for the marker — rejected (visible in shell history, shell-specific). Keeping DC-016 expiry inside AI-mode — directly contradicts the owner's "context is kept", rejected.
- **Consequences**: AI-mode removes bash from the input path temporarily; toggling back re-enters the live prompt unchanged. The conversation store must survive real shell input — the first waiver of DC-016's strict expiry. Basher gains an owned line editor for one input mode; mis-render risk is confined to AI-mode.

## DC-022 — Mouse-routing priority: topbar > escape hatch > app forwarding

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: Task 009. Basher consumes every captured mouse event for its own purposes (viewport scroll, hover, topbar), so full-screen apps that request mouse tracking (DECSET 1000/1002/1003) receive nothing and scrolling dies inside nano/htop/vim. A real terminal forwards those events to the app in the requested encoding (1006 SGR, 1005 UTF-8, 1015 urxvt, else X10). Basher must do the same — but its own UI (the topbar) and one escape hatch (viewport scroll) must survive over full-screen apps.
- **Decision**: Mouse events route by a fixed priority: (1) **topbar row** (row 0) clicks and hovers always belong to Basher, over any app; (2) **Shift+wheel** always scrolls Basher's own viewport — the escape hatch into scrollback while a mouse-tracking app is up; (3) when the shell app tracks the mouse (any of the click/drag/motion bits in the alacritty `Term` mode), **every other event is encoded and forwarded to the PTY** in the app's requested encoding (SGR with 1006, X10 fallback otherwise — the vendored alacritty_terminal 0.26 tracks 1000/1002/1003/1005/1006 but has no bit for 1015, so urxvt falls back to X10; nano/htop/vim all request 1006); (4) without tracking, today's behavior is unchanged (wheel = viewport scroll, the rest dropped). Coordinates are translated from the terminal-area origin (the HUD row is subtracted) and clamped to the grid. Mouse is ignored during a running turn (existing guard) and the AI-mode editor path is untouched.
- **Alternatives**: Forward everything to the app when it tracks the mouse, including the topbar row — rejected: the segments would stop working over full-screen apps, and there would be no way to reach Basher's scrollback. A modifier-key-only escape (e.g. always Alt+wheel) — rejected: Shift is the convention real terminals and Tmux use for exactly this. Tracking 1015/urxvt manually outside alacritty's mode bitfield — rejected: duplicate state that can drift from the `Term`; X10 is a safe superset fallback.
- **Consequences**: Basher's `Term` mode bitfield becomes the single source of truth for mouse routing; a new app that turns off its mouse modes (e.g. vim leaving insert-mode-mouse) instantly restores Basher's own wheel scrolling with no extra state. Drag motion is forwarded as a left drag (crossterm `Moved` carries no button) — apps that need per-button drag semantics would need crossterm upstream work.

## DC-023 — Skills are AI-available recipes, not user commands

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: Owner asked for a config system with a skills folder (~/.config/basher/skills/) and a plugins placeholder. Research (task 008-era web study) showed config-as-program and plugin labyrinths are the most-cited bloat complaints, while flat, file-based, inspectable state is loved. Owner decision (question tool, 2026-11-06): skills are "just a way to make the AI's life easier" — they must be available to the AI, not user-invoked commands.
- **Decision**: A skill is a small TOML file (name, description, prompt, tool allowlist) in ~/.config/basher/skills/. At turn start basher injects a compact skill index into the system prompt; the agent gets a `load_skill` tool returning the full prompt text + allowlist when the model decides one applies. The human can inspect via a `:skills` listing but there is **no** direct invocation path. `plugins/` is a reserved, empty, README-only folder — a plugin system is deliberately deferred. Git integration is likewise out of scope: basher is a powered-up terminal, not a coding harness; git appears only opportunistically inside features (e.g. /undo reverts via git when a repo exists).
- **Alternatives**: Direct `:skill-name` invocation — rejected by owner; the single interface is "you talk, it acts". A plugin runtime — rejected as speculative bloat; reserve the folder and design later against a real need.
- **Consequences**: Skill files are user-editable data, never code; invalid files degrade to a notice. The system prompt gains one bounded section (the index). No new trust surface: skills can only narrow an existing tool allowlist, never widen it.

## DC-024 — Terminal undo: append-only journal + content-addressed snapshots

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: Owner idea: "an undo feature FOR the terminal" — rm/mv/editor/redirect destruction performed inside basher (by the human OR the AI) should be tracked and backed up under ~/.config/basher, so a bad `nano` edit can be rolled back later. Research confirmed no shipped tool checkpoints shell-state changes; Claude Code's /rewind explicitly cannot revert bash-touched files. Basher owns the line before the shell sees it (Enter-forwarding point, already intercepted for DC-020 quote checks) and knows the cwd (/proc readlink), so journaling + pre-change snapshots are feasible at submit time; AI commands snapshot at run_command.
- **Decision**: (1) An append-only `journal/commands.jsonl` records every executed line (human at the prompt, AI via run_command) with ts/session/cwd/author and which paths were tracked. Torn last lines are tolerated; the in-memory index rebuilds at startup. (2) A `snapshots/` dir of sha256 content-addressed blobs gives dedup for free and hash-verified restore. (3) v1 coverage: rm/mv/cp/truncate/shred/ln -sf, editors (nano/vim/emacs -nw/joe/micro), and >/>> redirect targets; vars resolve only where trivially safe; pipes/subshells/globs journal as untracked. (4) Limits: per-command size cap (partial flag), privacy excludes (`.env`, `*.pem`, `.ssh/`) snapshot names but redact contents, retention default 14 days / 200 MB pruned at startup. (5) No SQLite for v1 — JSONL + blobs win on simplicity at this scale; the migration path stays open if the fuzzy-history layer later needs it. Undo (task 014) always takes a fresh safety snapshot of current state before restoring, so undo is itself undoable.
- **Alternatives**: SQLite from day one — rejected: single machine, thousands of lines, zero existing need; simplicity wins and migration stays possible. Snapshotting via inotify/fanotify watchers — rejected for v1: kernel-dependent complexity; the forwarding point covers the dominant cases. Git-based snapshots — rejected: requires a repo, and the owner's scenario (config files outside git) wouldn't be covered; git may complement restore when a repo exists.
- **Consequences**: Basher's config dir gains `journal/` and `snapshots/` (0700). The keystroke→shell path must not slow down (<5 ms typical; on error degrade to journal-only). Undo restores are journaled, making undo chains auditable. Coverage is honest and labeled: untracked ops are journaled but not restorable.

## DC-025 — Portability: portable core, named OS seams, tiered support

- **Date**: 2026-11-06
- **Status**: Decided
- **Context**: Owner requires macOS and Windows support down the road ("we can't lose sight of that"). Audit of the codebase (2026-11-06): the foundation is portable by construction — ratatui/crossterm (both backends), portable-pty 0.9 (Unix PTYs **and** Windows ConPTY), alacritty_terminal (pure-Rust VT parser), and the `dirs` crate already resolves config paths per-OS (`~/.config` / `~/Library/Application Support` / `%APPDATA%`). OS-specific code is thin and gated: `#[cfg(unix)]` blocks in main.rs/app.rs/sidecar, `Pty::cwd()` via `/proc/<pid>/cwd` (returns `None` off-Linux by design), and `hud/ram.rs` reading `/proc/self/status` with a graceful fallback. The real porting risk is the **shell assumption**, not the OS: the PTY spawns `$SHELL -i -l` (bash/readline today); macOS defaults to zsh (zle editing, different prompt strings, same "command not found" substring); Windows has no POSIX shell by default (PowerShell/cmd via ConPTY behaves entirely differently). Tooling for E2E (bash + Python PTY drivers) is also POSIX-only, which is acceptable — it is dev-side, not product-side.
- **Decision**: (1) **Portable core, named seams**: all OS-specific behavior must live in a small, explicit seam — `src/terminal/pty.rs` (spawn profile, cwd query), `src/config` (paths via the `dirs` crate), `src/hud` (metrics) — and new code must route through these seams; never inline `/proc` reads, `~/.config` paths, or POSIX shell assumptions elsewhere. (2) **Support tiers**: Linux = tier 1 (tested, the E2E target), macOS = tier 2 (must compile and pass unit tests; zsh exercised when accessible), Windows = tier 3 (ConPTY path reserved in the architecture, work not started). (3) **Shell-agnostic where cheap**: seams that read shell output match substrings that hold across shells (e.g. the command-not-found needle matches both `bash: x: command not found` and `zsh: command not found: x`); per-shell quirks are handled inside the seam, never in app logic. (4) zsh joins the E2E matrix early — macOS users hit it first. (5) The Windows shell profile (PowerShell/cmd spawn + ConPTY verification) is a dedicated future card, not scattered opportunistic edits.
- **Alternatives**: A full OS-abstraction layer from day one — rejected: YAGNI; the seams are already thin and adding indirection now would obscure the code for no current benefit. Treating portability as a later rewrite — rejected by owner; retrofitting scattered `/proc` and path assumptions after they multiply is far costlier than policing a handful of seams.
- **Consequences**: Contributors gate new OS-specific behavior through the named seams; CI stays Linux-only while tiers hold; the distribution design (installer/Homebrew/winget) can assume a portable core plus per-OS shell profiles. The sidecar (Python) is itself cross-platform, so the dependency carries over cleanly.

## DC-026 — Settings: a single-page panel for later opens, wizard kept for first-run

- **Date**: 2026-11-07
- **Status**: Decided
- **Context**: The owner's settings experience was a "total mess" (2026-11-06 complaint): the six-screen wizard flow was hostile for quick tweaks (Ctrl+Q discards everything; changes persist only via Review→Finish), the modal had no mouse support (Event::Mouse fell through to `_ => {}`), and rows were hand-drawn strings at hardcoded coordinates with no layout model — hit-testing and focus could not share geometry. Task 026 fixed the functional layer (hot-reload via `apply_config`, honest per-registry system prompt, multi-port probe, named 403 fix), leaving the UX layer.
- **Decision**: (1) **First-run keeps the six-screen wizard** (onboarding narrative is valuable there); **later opens (`:settings`, the topbar Settings action) render the single-page settings panel** (`src/settings/`): sections AI / Tools / Behavior on one page, rows composed of a pure layout model — one `PanelLayout` drives the renderer, the mouse hit-test, and the key focus walk, so geometry is never duplicated (the task-008 topbar pattern). (2) **Explicit Save/Cancel semantics**: edits land in a draft; Save persists and hot-reloads via `apply_config` (task 026); Cancel discards the draft and leaves the config file byte-identical. (3) **Mouse + keyboard parity** everywhere: every interactive row is clickable with hover highlight (dirty only on hover-target change), and every action has a key equivalent; the modal loop repaints every iteration (buffer diff) instead of tracking manual redraw flags. (4) The SearXNG sub-flow reuses the shared state machine (`setup::searxng`) re-skinned into the panel's visual language — one behavior engine, two skins.
- **Alternatives**: Keeping the wizard for all opens — rejected: the linear flow is the wrong shape for tweaks (the majority of real use). Instant-apply per row (no Save) — rejected: prose-like config changes (URL typing) need an explicit confirm, and Cancel-as-undo is the simplest honest contract. Reusing the wizard renderer with hit-testing bolted on — rejected: two geometry sources drift; the pure layout model is the same pattern the topbar proved.
- **Consequences**: Two settings surfaces to keep consistent (wizard screens for first-run, panel for later) — the shared SearXNG state machine and the shared `apply_config` path bound the drift surface. The panel is the template for future interactive surfaces (approval/undo pickers). The layout model makes mouse support cheap everywhere it is applied.

## DC-027 — NL→command memory: journal-adjacent store, instant ghost tier, notice-based management

- **Date**: 2026-11-07
- **Status**: Decided
- **Context**: The ghost pipeline (task 018) pays a model round-trip (350 ms debounce + request) for every natural-language line — including phrases the user has already translated and accepted. Task 023: remember accepted phrase→command pairs and serve them instantly, with prompt-level management.
- **Decision**: (1) **Home**: `journal/memory.jsonl` in the journal dir — a *separate file* from `commands.jsonl` (different record shape and a different retention story: memory is an index of user-approved pairs, not a command log, so the journal's retention/pruning must never touch it). Append-only JSONL with two record kinds: `remember {phrase, command, cwd?, ts, last_used}` and `delete {phrase, ts}` (a tombstone); on load the last record per normalized phrase wins. (2) **Write path**: ghost acceptance (suffix or Ctrl+U path) calls `memory.remember(phrase, command, cwd)` in the same synchronous window as the acceptance bytes; the file append rides a `basher-memory` background thread (the journal thread pattern) — the keystroke path never blocks. Re-accepting an identical normalized pair refreshes `last_used` in memory only — no duplicate record is ever written. (3) **Lookup tier**: in `pump_ghost`, *before* the debounce and *before* the model — tier 1 normalized exact (lowercase + whitespace collapse), tier 2 fuzzy (task 019's subsequence scorer, +5 same-cwd bonus, accepted only above 3.5 points per non-whitespace query char with an 8-char query floor, so misses never fire falsely). On a hit the remembered command is served as ghost text instantly, tagged dim `· remembered`; it passes through every standard ghost guard (generation, acceptance, dismissal) and counts as an ordinary suggestion. (4) **Management**: `:memory` is a one-line notice listing (ranked by `last_used` desc, age shown); `:memory rm <index-or-phrase>` deletes and appends the tombstone. Notice-based v1 — the simpler form that satisfies list + delete (a deletion key is impossible inside a notice, hence the `rm` argument form); the overlay precedent is reserved for later if listings grow. (5) **Staleness**: `last_used`-based ranking sinks old entries; no auto-expiry in v1. (6) The in-memory index loads at startup, torn-line tolerant like the journal; the file stays small (user-approved pairs only), so lookups add no perceptible typing latency.
- **Alternatives**: Storing memory inside `commands.jsonl` — rejected: different record shape, and command-log pruning would destroy memory. A dedicated overlay list for management — deferred: notice + `rm` argument is strictly simpler for v1. Auto-expiry — deferred: no evidence of staleness cost; ranking + manual `rm` suffices. A Basher-side classifier deciding "this is a known phrase" — rejected: the normalized + fuzzy lookup *is* the classifier, reusing the task-019 scorer.
- **Consequences**: The journal dir hosts a second file owned by the memory module (journal pruning is memory-blind by contract). Ghost acceptance gains one synchronous hash-map update (negligible) plus a background append. The fuzzy tier means a *prefix* of a stored phrase can already trigger the ghost mid-phrase — intended (the instant feel), and thresholded so unrelated typing never fires it. Memory is AI-mode-independent data: it is written and read regardless of model availability, so remembered pairs keep working with the LLM off.

## DC-028 — Trust prefixes: session-scoped allow-list, hard deny, describe

- **Date**: 2026-11-07
- **Status**: Decided
- **Context**: Approval fatigue is the top agentic-terminal friction (task 021). The y/N prompt offers no graduated trust: no way to understand a command before answering, no way to stop being asked about a command family. The E/D/A-style triad (execute/describe/abort-and-trust) is the market's most-cited good pattern. Basher's gate (`ApprovalDecision` channel) already separates the agent thread from the human decision, so trust can live entirely on the UI side without touching agent logic.
- **Decision**: (1) **Session-scoped rules.** `a` on the approval line promotes the command's prefix — leading tokens, stopping at the first option-looking `-` token, max 2 (`docker compose`, `git status`) — to a `TrustRules` allow-list held on the session (`AiSession.trust`, carried on the active turn). Rules are **not persisted** — config persistence is a later concern; a restored conversation starts with an empty list. `:trust` lists, `:trust clear` clears (notice-based, the `:memory` pattern). (2) **UI-side auto-approval.** The agent thread is unchanged: it still emits `ApprovalRequested` and blocks on the gate. The UI checks the rules *before* showing the prompt: a match sends `Allow` down the gate channel immediately and records the command for tagging; a miss shows the prompt. (3) **Hard deny at every layer.** The destructive set (`is_destructive`) can never be auto-approved: `TrustRules::add` refuses to store a destructive prefix (no `rm` rule can exist), `auto_approves` re-checks destructiveness at match time, and `a` on a destructive command refuses with a notice while the prompt stays up. Read-only mode is unaffected and unbypassable: the agent thread refuses mutating commands *before* the gate, so a trust rule can never reach that path (tested). (4) **`d` describe.** A small non-streaming model call — the ghost-call pattern (background thread, generation counter, result channel pumped in the drain loop) — asks the LLM for one short sentence on what the command will do (temp 0, 200 tokens). It renders as a dim `┆ …` line above the prompt; the prompt stays up, no state reset. Stale or late results are dropped by generation; failures are fail-soft (eprintln + no line). (5) **Danger highlighting.** The approval line is now styled spans: destructive tokens (the `is_destructive` set, exposed as `danger_tokens`: the words, `if=`/`of=`, `-R` with chmod/chown, `--force`/`--hard`, git `-f`, `>`/`>>` to system paths) render red inside the reverse-video line; the prompt reads `allow? [y/N/d/a]`. (6) **Auto-approve tag.** A command that ran via the allow-list gets a dim `⚙ auto-approved` suffix on its transcript step (overlay span and committed text).
- **Alternatives**: An agent-side allow-list — rejected: rules are a human trust surface and belong with the human decision; the agent thread stays policy-pure and testable with a scripted gate. Persisting rules to config — deferred: session scope proves the shape before deciding what survives restart (and what hard-deny means for a persisted dangerous prefix). A rule-management overlay — deferred: the notice pattern suffices for a short list. Re-prompting after `d` (resetting the prompt) — rejected: the user has already read the command; keeping the same prompt with the description line above is strictly less confusing.
- **Consequences**: Under the default ConfirmRiskyOnly policy, gated ⟺ destructive ⟺ hard-deny, so the allow-list is currently *inert* for gated commands — it takes effect under ConfirmAll, where safe commands are also gated. A policy picker in the settings panel is a later concern (this card adds none); the wiring is covered by unit tests. The describe call costs one small LLM round-trip per `d` press — user-initiated, zero cost when unused. Gate traffic is unchanged (Allow still flows over the channel), so scripted-gate tests stay valid. Session state grows one field; transcript steps gain an optional tag.
