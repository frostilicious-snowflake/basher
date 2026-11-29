# Basher — AI Agent Entry Point

> This is the contract for agents working on Basher. It says what to read, what
> never to break, and where each fact lives. At conflict, `CONVENTIONS.md` wins
> for process and `DECISIONS.md` wins for architecture.

## Reading Contract

| When | Read |
|---|---|
| **Always** | This file; `CONVENTIONS.md`; the current state in `DECISIONS.md`; the task card or plan you are working on |
| **As needed** | The ADR for the area you are touching; the `README.md` or `docs/` page for user-facing behaviour; recent entries in `CHANGELOG.md` |
| **Never end-to-end** | `README.md`, `DECISIONS-ARCHIVE.md`, the full `CHANGELOG.md` |

`README.md` is the user-facing front page, not onboarding. `DECISIONS.md` is the
current architecture and the binding decisions at a glance;
`DECISIONS-ARCHIVE.md` holds the full ADR for every DC number, including new
ones. If code and a current decision disagree, the decision wins until a new ADR
changes it.

## What Lives Where

| File / Directory | Purpose |
|---|---|
| `AGENTS.md` | This contract — reading order, invariants, file map |
| `CONVENTIONS.md` | Workflow, hard rules, sprints, definition of done, token tracking |
| `DECISIONS.md` | Current architecture and binding decisions, by area |
| `DECISIONS-ARCHIVE.md` | The full ADR ledger, by DC number — history and rationale |
| `README.md` | User-facing front page: pitch, quick start, documentation map |
| `docs/` | Architecture, features, configuration, keyboard, building, troubleshooting, UX, i18n |
| `CHANGELOG.md` | User-facing changes + session summaries (`[Unreleased]`) |
| `tasks/NNN-*.md` | Active task cards (sequential numbering) |
| `tasks/done/` | Completed task cards |
| `tasks/TEMPLATE.md` | Template for new task cards |
| `BUG_REPORTS.md` | Optional bug inbox — a holding pen for observations not triaged at once; owner-reported bugs go straight to a card |
| `plans/` | Feature plans for larger work items (live) |
| `plans/done/` | Completed/superseded plans (mirror of `tasks/done/`) |
| `scripts/tokens.py` | Token counter — reads opencode's storage, writes `data/tokens.json` |
| `scripts/smoke_*.py` | PTY E2E harnesses (stub LLM, isolated config); run the ones you touch. `smoke_windows.py` is the ConPTY counterpart (`uv run --with pywinpty python scripts/smoke_windows.py`) |
| `scripts/dist.sh`, `scripts/dist.ps1` | Distribution builds: `dist.sh` on Linux/macOS, `dist.ps1` on Windows (plain PowerShell — it sets up MSVC + clang itself). Artifacts are `basher-<os>-<arch>` (DC-059) |
| `src/` | Rust source code |
| `dist/` | Built self-contained binaries (gitignored) |
| `data/` | Generated/runtime data, `tokens.json` (gitignored) |

## Non-Negotiables

- **One LLM client path**: all AI calls go through a single abstraction (OpenAI-compatible `/chat/completions`). No direct HTTP calls to LLM providers from app code.
- **Route before the shell**: the line router decides first — a command goes to the real shell, prose goes to the assistant, and only an ambiguous line asks. The `command not found` (127) seam remains as a safety net (DC-044).
- **Configuration parity**: anything the wizard can set must be editable from `:settings` afterwards, unless it is deliberately file-only and documented as such (DC-050).
- **Portable core, named seams**: OS-specific code lives in an explicit seam — `src/terminal/pty.rs`, `src/config`, `src/hud`, `src/clipboard.rs` (DC-075/DC-109), `src/sidecar/guard.rs` (DC-110). Never inline `/proc` reads, `~/.config` paths, or POSIX shell assumptions elsewhere.
- **No secrets in git**: API keys and endpoints live in config (`~/.config/basher/config.json`) or the environment. `.env` is gitignored; `.env.example` is the template.
- **Failures are data**: log the exact error and how it was resolved in the session summary.
- **Rust safety**: no `.unwrap()` or `.expect()` in production code paths. Use `?`, `Result`, and proper error types. Panics are only acceptable in unrecoverable initialization.
- **Bug intake**: a bug the **owner** reports goes straight to a card (or a one-line fix) — no `BUG_REPORTS.md` row is required first. The inbox is an optional holding pen for observations that are not triaged at once (see below).
- **Token tracking**: run `python3 scripts/tokens.py` at the end of each session or after each commit (details in `CONVENTIONS.md`).

## Portability Rules

Basher targets Linux as tier 1, and macOS and Windows as tier 2 (both must compile and pass their unit tests; Windows runs PowerShell through ConPTY, with the cwd reported over OSC 7 and a `cmd.exe` fallback whose `cwd()` is `None`) — see DC-025, DC-056 and DC-098.

- **Shell-agnostic output parsing**: seams that read shell output must match substrings that hold across shells (bash and zsh at minimum), not exact bash strings. Per-shell quirks stay inside the seam.
- **A chord must be one the target's *default* terminal can send**: macOS composes `Option` into text (`⌥B` is `∫`), never forwards `Cmd`, and without the extended keyboard protocol collapses `Ctrl+Shift+letter` into the plain control byte. Chords and their user-facing text live in `src/input`'s `Chord` policy (DC-078); never hardcode a chord in a label, a notice or a catalogue.
- **zsh matters**: macOS defaults to zsh; changes to PTY spawn, cwd tracking, prompt capture, or quote/echo handling must at least not assume bash-only behavior. Add zsh to the E2E matrix when touching these.
- **New OS dependencies go behind a seam**: a syscall, path convention or shell behavior gets the existing seam or a new one, and the portability impact is noted in the commit message.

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
> `basher/…` user agent all read it from `CARGO_PKG_VERSION`.

Record the bump in `CHANGELOG.md` (`### Changed`, first bullet: "**Basher
x.y.z.**" with one sentence on why) and state the new version in the session
summary. `dist/` artifacts and an installed copy are rebuilt/refreshed by hand
after the bump; the release binary is what the smoke harnesses run.

## Bug Intake

> A bug the owner reports is a work item, not an observation to file: card it
> (or fix it in one line) directly. `BUG_REPORTS.md` is an optional holding pen
> for observations that cannot be triaged at once — a row never outlives its
> card.

- "X doesn't work" → reproduce it, then write the card (`tasks/NNN-*.md`) — no
  `BUG_REPORTS.md` row in between.
- Capture into the inbox only when triage must wait: append the next free
  `BR-NNN`, then triage later. Capture is cheap; a lost observation is not.
- When you clear a row: card it (cite `BR-NNN` in the card's **Origin**), fix
  it in one line, or dismiss it with a reason — and **delete the row in the
  same commit**. A row pointing at a card is a duplicate waiting to drift.
- Keep the file under about ten rows. More than that means triage is behind.

## Token Tracking

Run `python3 scripts/tokens.py` at the end of each session or after each git
commit. It reads opencode's SQLite storage and writes `data/tokens.json`; it is
idempotent. The full schema and provider classification are in
`CONVENTIONS.md` § Token Tracking.

## When in Doubt

- **Process** → `CONVENTIONS.md` first.
- **Architecture** → the current state in `DECISIONS.md`; find the full ADR by
  DC number in `DECISIONS-ARCHIVE.md`.
- **No decision exists** → write the ADR in `DECISIONS-ARCHIVE.md` with the next
  DC number, then add its one-line current state to `DECISIONS.md`.
- **Adding a configurable option** → it must land in the settings panel too
  (DC-050).
