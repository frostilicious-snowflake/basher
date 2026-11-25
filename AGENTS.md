# Basher — AI Agent Entry Point

> This is the entry point for AI agents working on this project. It lists what
> to read and where key files live, and it is kept current: when it disagrees
> with `CONVENTIONS.md` (process) or `DECISIONS.md` (architecture), those win.

## Reading Order

1. **This file** — the repo entry point
2. `CONVENTIONS.md` — workflow, hard rules, definition of done
3. `DECISIONS.md` — binding decisions (DC-xxx)
4. `README.md` — project vision and architecture
5. Relevant plan in `plans/` or task card in `tasks/`

## What Lives Where

| File / Directory | Purpose |
|---|---|
| `AGENTS.md` | This entry point — reading order, file map, portability, versioning, tokens |
| `README.md` | Project vision, architecture, features, full configuration reference |
| `CONVENTIONS.md` | Workflow, hard rules, sprints (a card series on one branch), token tracking, definition of done |
| `DECISIONS.md` | Binding architectural decisions with steelman reasoning |
| `CHANGELOG.md` | User-facing changes + session summaries (`[Unreleased]`) |
| `tasks/NNN-*.md` | Active task cards (sequential numbering) |
| `tasks/done/` | Completed task cards |
| `tasks/TEMPLATE.md` | Template for new task cards |
| `BUG_REPORTS.md` | Bug inbox — capture first, triage into `tasks/`, delete the row |
| `plans/` | Feature plans for larger work items |
| `scripts/tokens.py` | Token counter — reads opencode's storage, writes `data/tokens.json` |
| `scripts/smoke_*.py` | PTY E2E harnesses (stub LLM, isolated config); run the ones you touch. `smoke_windows.py` is the ConPTY counterpart (`uv run --with pywinpty python scripts/smoke_windows.py`) |
| `scripts/dist.sh`, `scripts/dist.ps1` | Distribution builds: `dist.sh` on Linux/macOS, `dist.ps1` on Windows (plain PowerShell — it sets up MSVC + clang itself). Artifacts are `basher-<os>-<arch>` (DC-059) |
| `src/` | Rust source code |
| `dist/` | Built self-contained binaries (gitignored) |
| `data/` | Generated/runtime data, `tokens.json` (gitignored) |

## Portability Rules

Basher targets Linux as tier 1, and macOS and Windows as tier 2 (both must compile and pass their unit tests; Windows runs PowerShell through ConPTY, with the cwd reported over OSC 7 and a `cmd.exe` fallback whose `cwd()` is `None`) — see `DECISIONS.md` DC-025 for the full decision.

- **Portable core, named seams**: all OS-specific code lives in an explicit seam — `src/terminal/pty.rs` (shell spawn profile, cwd query), `src/config` (paths via the `dirs` crate; use `config::config_dir()` rather than calling `dirs::config_dir()` directly), `src/hud` (metrics), `src/clipboard.rs` (the copy path: the OSC 52 escape plus the platform pasteboard, `pbcopy` on macOS — DC-075/DC-109), `src/sidecar/guard.rs` (sidecar process-group spawn, the parent-death guard, and the descendant/orphan teardown — DC-110). Never inline `/proc` reads, `~/.config` paths, or POSIX shell assumptions elsewhere.
- **Shell-agnostic output parsing**: seams that read shell output must match substrings that hold across shells (bash and zsh at minimum), not exact bash strings. Per-shell quirks stay inside the seam.
- **A chord must be one the target's *default* terminal can send**: macOS composes `Option` into text (`⌥B` is `∫`), never forwards `Cmd`, and without the extended keyboard protocol collapses `Ctrl+Shift+letter` into the plain control byte. Chords and their user-facing text live in `src/input`'s `Chord` policy (DC-078); never hardcode a chord in a label, a notice or a catalogue; platform-agnostic text is the default and platform-specific text is the exception.
- **zsh matters**: macOS defaults to zsh; changes to PTY spawn, cwd tracking, prompt capture, or quote/echo handling must at least not assume bash-only behavior. Add zsh to the E2E matrix when touching these.
- When a change adds a new OS dependency (syscall, path convention, shell behavior), put it behind the existing seam or create one, and note the portability impact in the commit message.

## Versioning

> **Bump the crate version after every change — never leave it untouched.** The
> version is `x.y.z`, and *which digit moves* is the whole rule:
>
> - **A bugfix bumps `z`** — `0.2.3` → `0.2.4` (a fix, a typo fix, a hardening
>   pass; nothing new to learn).
> - **A feature bumps `y` and resets `z` to 0** — `0.2.4` → `0.3.0` (a new
>   capability, a new surface, a new setting, a new tool).
> - **A breaking change of the config or CLI surface bumps `x` and resets the
>   rest to 0** — `0.3.0` → `1.0.0` (an old config or command line would stop
>   working).
>
> When a change is both (a fix that arrives with a new capability), bump the
> higher digit once — one commit gets one bump, not two. The version lives in
> `Cargo.toml` (and `Cargo.lock`) only: the HUD, the splash, the CLI and the
> `basher/…` user agent all read it from `CARGO_PKG_VERSION`, so one edit is the
> whole bump.

Record the bump in `CHANGELOG.md` (`### Changed`, first bullet: "**Basher
x.y.z.**" with one sentence on why) and state the new version in the session
summary. `dist/` artifacts and an installed copy are rebuilt/refreshed by hand
after the bump; the release binary is what the smoke harnesses run.

## Decision Rule

When in doubt about process: read `CONVENTIONS.md` first.
When in doubt about architecture: check `DECISIONS.md`. If no decision exists yet, make one and write it as a DC-xxx entry.
Adding a configurable option? It must land in the settings panel too — configuration parity is a hard rule (`CONVENTIONS.md`); see DC-050.

## Bug Intake

> A report from the owner is an observation, not a work item yet. It goes into
> `BUG_REPORTS.md` the moment it is heard — before any investigation — and it
> leaves the file the moment it becomes a card, a fix, or a dismissal.

- "X doesn't work" → append a row with the next free `BR-NNN`, then triage.
  Do not diagnose first; capture is cheap, a lost observation is not.
- Triage: reproduce, then either card it (`tasks/NNN-*.md`, cite `BR-NNN` in
  the card's **Origin**), fix it in one line, or dismiss it with a reason —
  and **delete the row in the same commit**.
- Rows never outlive their card: a row pointing at a card is a duplicate
  waiting to drift. The file is an inbox; git history is the ledger.
- Keep it under about ten rows. More than that means triage is behind.

## Token Tracking

> **Run `python3 scripts/tokens.py` at the end of each session or after each git commit.** This is non-optional — it tracks cost awareness and model usage. The script reads opencode's SQLite storage and updates `data/tokens.json`. It is idempotent (overwrites on each run).

## Decision Rule

When in doubt about process: read `CONVENTIONS.md` first.
When in doubt about architecture: check `DECISIONS.md`. If no decision exists yet, make one and write it as a DC-xxx entry.
