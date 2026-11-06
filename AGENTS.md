# Basher — AI Agent Entry Point

> **Effective 2026-11-04.** This is the entry point for AI agents working on this project. It lists what to read and where key files live. For full process rules, see `CONVENTIONS.md`. For architectural decisions, see `DECISIONS.md`.

## Reading Order

1. **This file** — what exists in the repo
2. `README.md` — project vision and architecture
3. `CONVENTIONS.md` — workflow, hard rules, definition of done
4. `DECISIONS.md` — binding decisions (DC-xxx)
5. Relevant plan in `plans/` or task card in `tasks/`

## What Lives Where

| File / Directory | Purpose |
|---|---|
| `README.md` | Project vision, architecture diagram, tech stack |
| `CONVENTIONS.md` | Workflow, hard rules, token tracking, definition of done |
| `DECISIONS.md` | Binding architectural decisions with steelman reasoning |
| `CHANGELOG.md` | User-facing changes + session summaries (`[Unreleased]`) |
| `tasks/NNN-*.md` | Active task cards (sequential numbering) |
| `tasks/done/` | Completed task cards |
| `tasks/MALL.md` | Template for new task cards |
| `plans/` | Feature plans for larger work items |
| `scripts/tokens.py` | Token counter — reads opencode.db, writes `data/tokens.json` |
| `src/` | Rust source code |

## Portability Rules

Basher targets Linux as tier 1, macOS as tier 2, and Windows as tier 3 (ConPTY path reserved, work not started) — see `DECISIONS.md` DC-025 for the full decision.

- **Portable core, named seams**: all OS-specific code lives in an explicit seam — `src/terminal/pty.rs` (shell spawn profile, cwd query), `src/config` (paths via the `dirs` crate), `src/hud` (metrics). Never inline `/proc` reads, `~/.config` paths, or POSIX shell assumptions elsewhere.
- **Shell-agnostic output parsing**: seams that read shell output must match substrings that hold across shells (bash and zsh at minimum), not exact bash strings. Per-shell quirks stay inside the seam.
- **zsh matters**: macOS defaults to zsh; changes to PTY spawn, cwd tracking, prompt capture, or quote/echo handling must at least not assume bash-only behavior. Add zsh to the E2E matrix when touching these.
- When a change adds a new OS dependency (syscall, path convention, shell behavior), put it behind the existing seam or create one, and note the portability impact in the commit message.

## Token Tracking

> **Run `python3 scripts/tokens.py` at the end of each session or after each git commit.** This is non-optional — it tracks cost awareness and model usage. The script reads opencode's SQLite storage and updates `data/tokens.json`. It is idempotent (overwrites on each run).

## Decision Rule

When in doubt about process: read `CONVENTIONS.md` first.
When in doubt about architecture: check `DECISIONS.md`. If no decision exists yet, make one and write it as a DC-xxx entry.
