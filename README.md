# Basher

A modern, AI-powered terminal that looks and feels like bash — but with superpowers when you need them.

Basher is a standalone TUI that spawns your login shell in a real PTY, renders the live terminal grid, and layers an AI agent on top. A command runs in the shell; a question goes to the assistant; anything risky asks first. It is a terminal first, not a chat window with a shell bolted on.

```
$ what is the current load average on this machine
  > Reasoning…
  > ran: uptime · load average shown  ✓
  The current system load averages are: 1 min: 0.52,
  5 min: 0.38, 15 min: 0.41 — a light load.
```

In normal shell mode the transcript streams **inline, right above your prompt**, then commits to your scrollback like any other terminal output. A full-screen app (`nano`, `vim`, `less`, `htop`) owns its screen and every key; Basher offers an optional AI side panel beside it instead of painting over it — see [Features and surfaces](docs/features.md#full-screen-apps).

## What you get

- **A real terminal** — your login shell in a PTY, native rendering, 10k-line scrollback, mouse support, full-screen apps, and the shell's own aliases, functions and completion.
- **Routing before the shell** — the first word decides: a command goes to the shell, prose goes to the assistant, and an ambiguous line asks (DC-044). No `command not found` round trip.
- **An agent with tools** — native tool-calling, streamed reasoning, approvals, undo, web search, page fetching, notes, skills, and a managed Open Terminal sidecar.
- **Safety you can see** — read-only mode, graduated approvals, session trust, AFK mode, and `:go` behind a confirmation with a hard-deny floor. Every destructive command is journaled with a snapshot.
- **A side panel everywhere** — open it over a full-screen app or at the shell prompt, and a running turn parks there when a modal opens.
- **Local model, no API key** — `llm.mode: native` downloads the official llama.cpp build for your GPU and picks the model and context from the detected memory.
- **Your settings, one place** — the first-run wizard and `:settings` share the same behaviour engines; configuration parity is a hard rule (DC-050).
- **One self-contained binary** — no toolchain or system packages on the target machine; `scripts/dist.sh` and `scripts/dist.ps1` build it.

## Documentation

| Page | What's inside |
|---|---|
| [Architecture](docs/architecture.md) | The terminal core, line routing, the agent loop, and the tools |
| [Features and surfaces](docs/features.md) | The full feature tour: shell, safety, AI-mode, the side panel |
| [Configuration](docs/configuration.md) | The JSON config, every field, and the on-disk data layout |
| [Keyboard reference](docs/keyboard.md) | Every chord and built-in `:` command |
| [Building and distributing](docs/building.md) | Prerequisites, build, Windows alpha, first launch, distribution |
| [Troubleshooting](docs/troubleshooting.md) | `BASHER_TRACE` and how to read a slow-interface trace |
| [Roadmap](ROADMAP.md) | What is done and what is next |
| [UX overview](docs/ux-overview.md) | The whole-interface map and surface conventions |
| [i18n glossary](docs/i18n-glossary.md) | Translation terms and conventions |

## Quick start

```bash
git clone <repo-url>
cd basher
./basher.sh
```

`basher.sh` resolves the toolchain, builds if the binary is stale, and starts Basher. On first launch the onboarding wizard writes `~/.config/basher/config.json`; `./basher.sh --wizard` reopens it later, and `:settings` is the permanent control surface.

For the build prerequisites, the Windows alpha path, and shipping a binary to another machine, see [Building and distributing](docs/building.md).

## Project docs

- [`AGENTS.md`](AGENTS.md) — the AI-agent entry point: reading contract, invariants, file map.
- [`CONVENTIONS.md`](CONVENTIONS.md) — workflow, hard rules, definition of done, token tracking.
- [`DECISIONS.md`](DECISIONS.md) — the current architecture and binding decisions at a glance.
- [`DECISIONS-ARCHIVE.md`](DECISIONS-ARCHIVE.md) — the full ADR history, by DC number.
- [`CHANGELOG.md`](CHANGELOG.md) — user-facing changes and session summaries.
- [`tasks/`](tasks/) and [`plans/`](plans/) — active work items and feature plans; completed ones move to [`tasks/done/`](tasks/done/) and [`plans/done/`](plans/done/).
- [`BUG_REPORTS.md`](BUG_REPORTS.md) — the optional bug inbox.

## License

MIT
