# Basher — Working Conventions

> This file contains *how we work*. Decision history and rationale live in `DECISIONS.md`. The CHANGELOG tracks user-facing changes. At conflict, this file wins for process questions; DECISIONS.md wins for architectural decisions; `AGENTS.md` is the map.

## Reading Order (Always, Every Session)

1. `AGENTS.md` — repo entry point (what lives where, portability, token tracking).
2. `CONVENTIONS.md` (this file).
3. `DECISIONS.md` — binding decisions. Never run against a decision without writing a new ADR that supersedes it.
4. `README.md` — project vision and architecture overview.
5. Relevant plan in `plans/` or task card in `tasks/` for what you're about to build.

## Workflow Per Session

1. **Scope**: read the files above. Pick the next open task from `tasks/` (mirrors README roadmap). One goal per session unless tasks are independent.
2. **Plan**: the task card's implementation plan serves as your guide; supplement with which files are affected and which decisions might need an ADR.
3. **Code**: small commits, consistent style, English everywhere (code, comments, commit messages, UI strings).
4. **Verify**: run the app or test the change. Code that hasn't run doesn't count as done.
5. **Log**:
   - New architectural decision or change to an old one? → `DECISIONS.md` (DC-xxx ADR).
   - Always? → append a session summary below in `CHANGELOG.md` under `[Unreleased]`.
6. **Tokens**: run `python3 scripts/tokens.py` at the end of each session or after each git commit. The script reads opencode's storage and updates `data/tokens.json` (total tokens, per model, local vs. cloud).

## Sprints (a card series that shares one plan)

A **sprint** is how a connected *series* of cards — a plan with a queue, like the
card-142 extraction set (`plans/readability-audit.md`, cards 143–152) — lands
without one large conflict at the end. One branch holds the whole series; `main`
stays releasable, and unrelated work may continue on it.

1. **Open the branch** and publish it at once: `git checkout -b sprint/<slug>`
   (lowercase-hyphen, named for the plan — `sprint/app-extraction`), then
   `git push -u origin sprint/<slug>`. A sprint branch is never a local-only
   experiment.
2. **One card at a time.** For each card: implement it, verify it (`cargo test`,
   `cargo fmt --check`, the `scripts/smoke_*.py` harnesses for the touched
   surfaces), commit, **push the branch**, move the card to `tasks/done/`.
3. **Sync both ways between cards — after every card, not at the end.** Then:
   `git fetch origin`, fast-forward local `main` (`git checkout main && git
   merge --ff-only origin/main`) in case other work has landed, and **merge
   `main` into the sprint branch** (`git checkout sprint/<slug> && git merge
   main`), pushing afterwards. Syncing per card keeps each conflict small and
   next to the card that caused it.
4. **Finish the series.** When every card is in and green, do the **final push**,
   then **freeze the branch** — no further commits while the owner tests it.
5. **The owner verifies across the platforms.** The owner compiles the branch and
   tests it by hand on Windows, macOS and Linux (tier 1 + tier 2, `AGENTS.md` §
   Portability Rules). This is a sprint's last gate: while there is no CI it is
   the only check that reaches the non-Linux tiers, so it may not be skipped.
6. **Land it on the owner's go-ahead.** `git checkout main`, `git merge --no-ff
   sprint/<slug>` (so the series is visible as one merge), commit anything the
   merge itself needs, `git push`, then **delete the branch forever** — locally
   (`git branch -d sprint/<slug>`) and on the remote (`git push origin --delete
   sprint/<slug>`).
7. **Record the sprint in its plan.** The `plans/<name>.md` doc that queued it
   carries the branch name, the card order and a checkbox per card; the plan is
   the sprint board, updated as each card lands.

**Nothing is suspended by a sprint.** One version bump per change (`AGENTS.md` §
Versioning — the branch's individual bumps land together in the final merge), the
CHANGELOG `[Unreleased]` summary per change, the card → `tasks/done/` move, and
the clean-working-tree DoD item all still hold for every commit on the branch.

**A parked sprint costs nothing.** If a card blocks or the series must pause,
leave the branch pushed, record why in the card, and return to `main` for other
work; resume when the blocker clears. That is the point of holding a series on a
branch.

## Hard Rules

- **Large work is scoped**: work affecting multiple files or a roadmap item is documented as a task card in `tasks/`; completed cards move to `tasks/done/`.
- **One LLM client path**: all AI calls go through a single abstraction (OpenAI-compatible `/chat/completions`). No direct HTTP calls to LLM providers from app code.
- **Route before the shell**: the line router decides first — a command goes to the real shell, prose goes straight to the assistant, and only a command-shaped sentence or an unterminated quote asks. The real shell is still the executor for commands and the `command not found` (127) seam remains as a safety net (DC-044). This supersedes the original "always try the shell first" framing (DC-003).
- **Configuration parity**: anything the onboarding wizard can set up must be editable from `:settings` afterwards. The wizard is the guided first-run path; the panel is the permanent surface. A new configurable option is not done until it has a `:settings` row/action, unless it is deliberately file-only and documented as such. See DC-050.
- **No secrets in git**: API keys, endpoints stored in config (`~/.config/basher/config.json`) or environment. `.env` is gitignored; `.env.example` is the template.
- **Failures are data**: if something went wrong, log it in the session summary with the exact error and how it was resolved. This is raw material for understanding what works and what doesn't.
- **Rust safety**: no `.unwrap()` or `.expect()` in production code paths. Use `?`, `Result`, and proper error types. Panics are only acceptable in unrecoverable initialization (e.g., config file unreadable).

## Definition of Done (Per Task)

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass; `cargo fmt --check` clean
- [ ] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [ ] `CONVENTIONS.md` rules respected (no unwrap, single LLM client, etc.)
- [ ] New config options are reachable from `:settings` (configuration parity, DC-050)
- [ ] Crate version bumped (`AGENTS.md` § Versioning — a bugfix bumps `z`, a
      feature bumps `y` and resets `z`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`
- [ ] **Working tree clean** — `git status --short` prints nothing when the
      session ends (the ignored runtime dirs `data/`, `dist/`, `target/`,
      `entry/`, `__pycache__/` do not count). A ticked checkbox on an already
      shipped card, a stray scratch file, a half-staged edit — commit it or
      delete it now; never leave it for the next session to trip over.

## File Layout

```
basher/
├── AGENTS.md              # AI agent entry point (what lives where)
├── README.md              # Project vision and architecture
├── CONVENTIONS.md         # This file — working rules
├── DECISIONS.md           # Binding architectural decisions (DC-xxx)
├── CHANGELOG.md           # User-facing changes + session summaries
├── tasks/                 # Active task cards
│   ├── TEMPLATE.md        # Template for new task cards
│   └── done/              # Completed cards
├── plans/                 # Feature plans for larger work items
├── scripts/               # tokens.py + smoke_*.py E2E harnesses
├── dist/                  # Built self-contained binaries (gitignored)
├── data/                  # Generated/runtime data, tokens.json (gitignored)
└── src/                   # Rust source code
    ├── main.rs            # Entry point
    └── ...
```

Config, sessions, skills, notes, the journal and snapshots live under
`~/.config/basher/` — the README's Configuration section is the full layout.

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
  "from": "2026-11-04",
  "total": {
    "tokens": 125000,
    "local": 80000,
    "cloud": 45000,
    "calls": 15
  },
  "per_model": { ... },
  "per_day": { ... }
}
```

### Local Provider Classification

Providers treated as **local** (not counted as cloud cost): `ollama`, `lmstudio`, `llamacpp`, `vllm`, `localai`. All others are treated as **cloud** (billable).

## Commit Style

- Small commits, one logical change per commit.
- English commit messages.
- Imperative mood: "route the line before the shell", not "routed ...".
- Prefix with module if relevant: `[tui] add prompt rendering`, `[config] parse JSON config`.
