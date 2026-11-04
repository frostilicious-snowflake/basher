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
| **Open Terminal** | Remote shell execution for the AI agent (embeddable via Docker or bare metal, optional external deployment) |
| **SearXNG** | Local web search integration (optional, external or embedded) |
| **Crawl4AI** | Local web fetching and content extraction (optional, external or embedded) |
| **Basher** | Self-management tools — reload config, manage settings, etc. |

## Features

- **🎨 Bash-like TUI** — Familiar `user@device:$PATH` prompt with native terminal rendering
- **⚡ Shell-first execution** — Known commands run natively via the local shell, zero latency
- **🤖 AI fallback** — Unrecognized input is handled by an LLM with tool-calling capabilities
- **🔧 MCP-style tools** — Extensible tool system for shell access, web search, content fetching, and more
- **⚙️ Onboarding wizard** — Guided setup for first-time users
- **📝 Settings page** — Full configuration directly in the TUI
- **🐍 Embeddable services** — Open Terminal, SearXNG, and Crawl4AI can be bundled or used as external services
- **🌍 Cross-platform** — Linux (first), Windows and macOS planned

## Tech Stack

| Layer | Technology |
|-------|------------|
| Language | Rust |
| TUI Framework | [ratatui](https://github.com/ratatui-org/ratatui) |
| Terminal I/O | crossterm |
| LLM Integration | OpenAI API (other providers planned) |
| Config Format | JSON |
| Shell Execution | std::process::Command |

## Configuration

Basher uses a JSON configuration file stored in `~/.config/basher/config.json`. The config directory also serves as the base for future features like the skills subfolder.

```json
{
  "llm": {
    "provider": "openai",
    "api_key": "...",
    "model": "gpt-4o"
  },
  "tools": {
    "open_terminal": {
      "enabled": true,
      "mode": "embedded",
      "host": "http://localhost:8000",
      "api_key": ""
    },
    "searxng": {
      "enabled": false,
      "base_url": "http://localhost:8888"
    },
    "crawl4ai": {
      "enabled": false,
      "base_url": "http://localhost:11619"
    }
  }
}
```

## Getting Started

### Prerequisites

- Rust toolchain (latest stable)
- A working shell (`bash`, `zsh`, etc.)
- An OpenAI API key (or compatible endpoint)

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
```

Or run via cargo directly:

```bash
cargo run --release
```

### First Launch

On first launch, Basher will guide you through an onboarding wizard:

1. Enter your LLM API key
2. Choose your model (default: `gpt-4o`)
3. Configure tool access (Open Terminal is enabled by default)
4. Review and confirm settings

The configuration file is saved automatically. You can always revisit settings with the built-in settings page (`:settings`).

## Roadmap

### Phase 1 — Core
- [ ] TUI shell-like interface
- [ ] Shell-first command execution
- [ ] LLM fallback for unrecognized input
- [ ] OpenAI endpoint support
- [ ] Onboarding wizard
- [ ] Settings page
- [ ] JSON config file

### Phase 2 — Tooling
- [ ] Open Terminal integration (embedded)
- [ ] SearXNG integration (external/optional)
- [ ] Crawl4AI integration (external/optional)
- [ ] MCP tool server protocol support

### Phase 3 — Polish
- [ ] Streaming AI responses in terminal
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
