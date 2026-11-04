# Basher — AI Agent Entry Point

> **Gäller från 2026-11-04.** This is the entry point for AI agents working on this project. It lists what to read and where key files live. For full process rules, see `CONVENTIONS.md`. For architectural decisions, see `DECISIONS.md`.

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

## Token Tracking

> **Run `python3 scripts/tokens.py` at the end of each session or after each git commit.** This is non-optional — it tracks cost awareness and model usage. The script reads opencode's SQLite storage and updates `data/tokens.json`. It is idempotent (overwrites on each run).

## Decision Rule

When in doubt about process: read `CONVENTIONS.md` first.
When in doubt about architecture: check `DECISIONS.md`. If no decision exists yet, make one and write it as a DC-xxx entry.
