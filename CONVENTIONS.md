# Basher — Working Conventions

> **Gäller från 2026-11-04.** This file contains *how we work*. Decision history and rationale live in `DECISIONS.md`. The CHANGELOG tracks user-facing changes. At conflict, this file wins for process questions; DECISIONS.md wins for architectural decisions.

## Reading Order (Always, Every Session)

1. `CONVENTIONS.md` (this file)
2. `DECISIONS.md` — binding decisions. Never run against a decision without writing a new ADR that supersedes it.
3. `README.md` — project vision and architecture overview.
4. Relevant plan in `plans/` for what you're about to build.

## Workflow Per Session

1. **Scope**: read the files above. Pick the next open task from `tasks/` (mirrors README roadmap). One goal per session unless tasks are independent.
2. **Plan**: the task card's implementation plan serves as your guide; supplement with which files are affected and which decisions might need an ADR.
3. **Code**: small commits, consistent style, English everywhere (code, comments, commit messages, UI strings).
4. **Verify**: run the app or test the change. Code that hasn't run doesn't count as done.
5. **Log**:
   - New architectural decision or change to an old one? → `DECISIONS.md` (DC-xxx ADR).
   - Always? → append a session summary below in `CHANGELOG.md` under `[Unreleased]`.
6. **Tokens**: run `python3 scripts/tokens.py` at the end of each session or after each git commit. The script reads opencode's storage and updates `data/tokens.json` (total tokens, per model, local vs. cloud).

## Hard Rules

- **Large work is scoped**: work affecting multiple files or a roadmap item is documented as a task card in `tasks/`; completed cards move to `tasks/done/`.
- **One LLM client path**: all AI calls go through a single abstraction (OpenAI-compatible `/chat/completions`). No direct HTTP calls to LLM providers from app code.
- **Shell-first**: the core UX principle — every input is attempted against the local shell first; only unrecognized commands fall back to the LLM. This is not just a feature, it's the design north star.
- **No secrets in git**: API keys, endpoints stored in config (`~/.config/basher/config.json`) or environment. `.env` is gitignored; `.env.example` is the template.
- **Failures are data**: if something went wrong, log it in the session summary with the exact error and how it was resolved. This is raw material for understanding what works and what doesn't.
- **Rust safety**: no `.unwrap()` or `.expect()` in production code paths. Use `?`, `Result`, and proper error types. Panics are only acceptable in unrecoverable initialization (e.g., config file unreadable).

## Definition of Done (Per Task)

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] `CONVENTIONS.md` rules respected (no unwrap, single LLM client, etc.)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## File Layout

```
basher/
├── README.md              # Project vision and architecture
├── CONVENTIONS.md         # This file — working rules
├── DECISIONS.md           # Binding architectural decisions (DC-xxx)
├── CHANGELOG.md           # User-facing changes + session summaries
├── tasks/                 # Active task cards
│   ├── MALL.md            # Template for new task cards
│   └── done/              # Completed cards
├── plans/                 # Feature plans for larger work items
├── scripts/               # Utility scripts (tokens.py, etc.)
├── data/                  # Generated/runtime data (tokens.json, gitignored)
│                       .gitignore includes tokens.json
└── src/                   # Rust source code
    ├── main.rs            # Entry point
    └── ...
```

## Token Tracking

Basher tracks token usage per session using `scripts/tokens.py`, modeled after the approach in the synaps project. This is important for cost awareness and debugging.

### How It Works

The script reads from opencode's SQLite storage (`~/.local/share/opencode/opencode.db`) and aggregates:
- **Total tokens** (input + output + reasoning + cache reads/writes)
- **Per-model breakdown** (model name, provider, call count)
- **Local vs. cloud classification** (providers like `llamacpp`, `ollama`, `lmstudio` = local; everything else = cloud)
- **Per-day totals**

### Usage

```bash
# Update data/tokens.json with current session data
python3 scripts/tokens.py

# Preview without writing
python3 scripts/tokens.py --dry-run

# Count from a specific date
python3 scripts/tokens.py --from 2026-11-01
```

### When to Run

**Run `scripts/tokens.py` at the end of each session or after each git commit.** The script is idempotent — it overwrites `data/tokens.json` with a fresh aggregation. Never skip this, even for short sessions.

### Output Format

`data/tokens.json` contains:
```json
{
  "project": "basher",
  "path": "/home/user/dev/basher",
  "updated_at": "2026-11-04T12:30:00+01:00",
  "från": "2026-11-04",
  "total": {
    "tokens": 125000,
    "lokalt": 80000,
    "moln": 45000,
    "anrop": 15
  },
  "per_model": { ... },
  "per_dag": { ... }
}
```

### Local Provider Classification

Providers treated as **local** (not counted as cloud cost): `ollama`, `lmstudio`, `llamacpp`, `vllm`, `localai`. All others are treated as **cloud** (billable).

## Commit Style

- Small commits, one logical change per commit.
- English commit messages.
- Imperative mood: "add shell-first command dispatcher", not "added ...".
- Prefix with module if relevant: `[tui] add prompt rendering`, `[config] parse JSON config`.
