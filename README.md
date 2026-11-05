# Basher

A modern, AI-powered terminal that looks and feels like bash — but with superpowers when you need them.

## Overview

Basher is a TUI (Terminal User Interface) application designed to be a drop-in replacement for your shell. It replicates the familiar `user@device:$PATH` prompt and behaves exactly like a real terminal for known commands. When input isn't recognized as a valid command, it's seamlessly passed to an LLM that can execute tools, search the web, fetch content, and do so much more.

```
$ what is the current load average on this machine
┌──────────────────────────────────────────────┐
│ 🤖 Basher AI                               │
├──────────────────────────────────────────────┤
│ The current system load averages are:       │
│   1 minute:  0.52                          │
│   5 minutes: 0.38                          │
│   15 minutes: 0.41                          │
│                                           │
│ These values indicate a light load on the   │
│ system.                                   │
└──────────────────────────────────────────────┘
```

## Architecture

Basher uses a **shell-first** approach — every input is attempted against the underlying shell first. If the command exits with an error or isn't recognized, it falls back to the AI agent. This means:

- `ls -la` → runs natively, instant response
- `git status` → runs natively, full git output
- `what's the weather in Reykjavik?` → routed to the LLM with tools

### Core Components

```
┌──────────────────────────────────────────────┐
│              Basher TUI (Rust)               │
│  ┌────────────┐   ┌──────────────────────┐  │
│  │ Prompt     │   │ AI Response View     │  │
│  │ Renderer   │   │ (markdown/ansi)      │  │
│  └────────────┘   └──────────────────────┘  │
│  ┌────────────────────────────────────────┐ │
│  │ Input Pipeline: Shell → LLM Fallback   │ │
│  └────────────────────────────────────────┘ │
└──────────┬──────────────────────────────────┘
           │
    ┌──────┴───────┐     ┌──────────────┐     ┌──────────────────┐
    │ Shell        │     │   LLM API    │     │ MCP Tools        │
    │ (local)      │     │  (OpenAI     │     │                  │
    └──────────────┘     │   endpoints)  │     │ • Open Terminal  │
                         └──────┬───────┘     │ • SearXNG        │
                                │             │ • Crawl4AI       │
                    ┌───────────┴───────┐      │ • Basher (self)  │
                    │   AI Agent Loop   │◀─────┤                  │
                    │   reasoning +     │      └──────────────────┘
                    │   tool execution│               │
                    └─────────────────┘          ┌────┴────┐
                                                 │ Open    │
                                                 │ Terminal│
                                                 │ (shell  │
                                                 │ exec)   │
                                                 └─────────┘
```

### Tools

Basher uses an MCP-style tool system. The LLM agent has access to:

| Tool | Description |
|------|-------------|
| **Open Terminal** | Shell + filesystem tools (`run_command`, `read_file`, `write_file`, `list_dir`, `search`) — a Basher-managed bare-metal sidecar, installed and pinned automatically |
| **SearXNG** | Web search (`web_search`), optional, only when enabled |
| **spawn_subagent** | Offloads a self-contained sub-task to a fresh-context agent run and returns a summary |

## AI agent

When you type something the shell does not recognize (exit 127), Basher hands
it to the AI agent, which works in a live **trace panel**: a `thinking…`
block, one block per tool step (command + duration + ✓/✗), and the streaming
answer. `Tab` collapses the trace to one line, `Esc` stops the run. A
conversation is **sticky** — further unrecognized inputs continue it, and the
first real command you run ends it and clears the context.

Safety: `:ro` toggles **read-only mode** (inspect only, mutating calls are
blocked; an `RO` badge appears in the HUD), and heuristically destructive
commands ask `allow? [y/N]` before running. The agent's shell — the
**Open Terminal** service — is installed and managed automatically by Basher
(pinned version, Basher-private `uv`, random API key on a local port,
terminated on exit). Each conversation is saved to
`~/.config/basher/sessions/` for later review.

## Features

- **🎨 Bash-like TUI** — Familiar `user@device:$PATH` prompt with native terminal rendering
- **⚡ Shell-first execution** — Known commands run natively via the local shell, zero latency
- **🤖 AI fallback** — Unrecognized input is handled by an LLM with tool-calling capabilities
- **🔧 MCP-style tools** — Extensible tool system for shell access, web search, content fetching, and more
- **⚙️ Onboarding wizard** — Guided setup for first-time users
- **📝 Settings page** — Full configuration directly in the TUI
- **🛡️ Safety controls** — read-only mode (`:ro`) and destructive-command approval
- **💾 Conversation persistence** — every AI conversation is saved to `~/.config/basher/sessions/`
- **🐍 Basher-managed services** — the Open Terminal sidecar is installed, pinned, and torn down automatically (SearXNG is optional)
- **🌍 Cross-platform** — Linux (first), Windows and macOS planned

## Tech Stack

| Layer | Technology |
|-------|------------|
| Language | Rust |
| TUI Framework | [ratatui](https://github.com/ratatui-org/ratatui) |
| Terminal I/O | crossterm |
| LLM Integration | OpenAI API (other providers planned) |
| Config Format | JSON |
| Shell Execution | Embedded `bash` in a PTY (`portable-pty` + `alacritty_terminal` state machine) |

## Configuration

Basher uses a JSON configuration file stored in `~/.config/basher/config.json`.
On first launch the file does not exist, Basher starts with built-in defaults,
and the onboarding wizard writes the file when you finish (or skip). The
config directory also serves as the base for future features like the skills
subfolder.

```json
{
  "llm": {
    "mode": "openai_compatible",
    "base_url": "https://api.openai.com/v1",
    "api_key": "",
    "model": "gpt-4o",
    "context_size": 0
  },
  "tools": {
    "open_terminal": {
      "enabled": true,
      "base_url": null
    },
    "searxng": {
      "enabled": false,
      "base_url": "http://localhost:8888"
    }
  },
  "ui": {
    "theme": "dark",
    "splash": "first_launch"
  }
}
```

- `llm.mode` — `openai_compatible` (any OpenAI-compatible endpoint), `native`,
  or `disabled` (no AI).
- `ui.splash` — `first_launch`, `always`, or `never`; controls when the
  animated splash plays (`--splash` always forces it).

## Getting Started

### Prerequisites

- Rust toolchain (latest stable)
- A working shell (`bash`, `zsh`, etc.)
- An OpenAI API key (or compatible endpoint) — optional, AI can be disabled

### Building

```bash
git clone <repo-url>
cd basher
cargo build --release
```

### Running

One command — `basher.sh` handles the toolchain PATH, builds if the binary is
stale, and passes all arguments through:

```bash
./basher.sh            # build-if-stale, then start Basher
./basher.sh --splash   # replay the splash screen
./basher.sh --wizard   # open the onboarding wizard (pre-filled)
```

Or run via cargo directly:

```bash
cargo run --release
```

### First Launch

On first launch (no config file yet), Basher runs an onboarding wizard with
five steps:

1. Welcome
2. LLM — mode, endpoint, API key, model, context size
3. Tools — Open Terminal (installed and started here automatically, live
   progress shown) and SearXNG
4. Preferences — theme and splash behaviour
5. Review — confirm, which saves `~/.config/basher/config.json`

Pressing **Skip** on the Welcome screen finishes with AI disabled (all other
settings keep their defaults) and saves the config, so the wizard does not run
again. Aborting (Esc / Ctrl+C / Ctrl+Q) saves nothing, and the next launch
re-runs the wizard.

You can reopen the wizard any time with `./basher.sh --wizard`, or from inside
the shell by typing `:settings` at the prompt — it reopens pre-filled with
your current config, and saving overwrites the config file.

## Roadmap

### Phase 1 — Core
- [x] TUI shell-like interface
- [x] Shell-first command execution
- [x] LLM fallback for unrecognized input
- [x] OpenAI endpoint support
- [x] Onboarding wizard
- [x] Settings page
- [x] JSON config file

### Phase 2 — Tooling
- [x] Open Terminal integration (Basher-managed sidecar)
- [x] SearXNG integration (external/optional)
- [ ] Crawl4AI integration (external/optional)
- [ ] MCP tool server protocol support

### Phase 3 — Polish
- [x] Streaming AI responses in terminal
- [ ] Session history / scrollback
- [ ] Custom themes
- [ ] Keyboard shortcuts and bindings

### Phase 4 — Advanced
- [ ] Skills system (configurable skill definitions)
- [ ] Multi-provider LLM support
- [ ] Windows and macOS support
- [ ] Web-based config management

## License

MIT
