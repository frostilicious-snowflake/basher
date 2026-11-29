# DECISIONS.md — Current Architecture and Decision Ledger

> This is the **current truth**: the architecture and binding decisions as they
> stand today, grouped by area. The full ADR for every DC number — including the
> reasoning, alternatives and historical amendments — lives in
> [`DECISIONS-ARCHIVE.md`](DECISIONS-ARCHIVE.md). If this file and an ADR
> disagree, the ADR's status wins; if code and this file disagree, this file
> wins until a new ADR changes it.

**Status vocabulary**

| Status | Meaning |
|---|---|
| `Accepted` | Current and binding. |
| `Amended by DC-xxx` | Current, with a later modification. |
| `Superseded by DC-xxx` | No longer current; kept for history. |
| `Deprecated` | Still implemented, but no new work should depend on it. |
| `Proposed` | Not binding yet. |

**Editing rule.** An editorial change (status normalization, moving text,
cross-links) needs no new ADR. A substantive change (a new rule, a reversal, a
new surface) needs a full ADR in `DECISIONS-ARCHIVE.md` with the next DC number,
plus the one-line current state here. Never renumber a DC.

---

## 1. Shape and stack

Basher is a standalone Rust TUI (ratatui + crossterm), not a shell replacement
that runs inside another terminal emulator. It is a **real terminal emulator**:
it spawns the login shell in a PTY (`portable-pty`), feeds the byte stream into
`alacritty_terminal`, and renders the live cell grid. The shell keeps its own
prompt, rc files, aliases, completion and full-screen apps. — DC-001, DC-002,
DC-004, DC-010.

The terminal core has three separate concerns: shell output, terminal liveness,
and diagnostics. Liveness uses a dedicated one-shot channel so a check can never
consume output; stderr goes to `basher.log` so it cannot corrupt the TUI; the
child inherits the full environment; and shell output wakes the event loop
through a self-pipe rather than a poll timeout. — DC-013, DC-031, DC-051.

## 2. Input routing and the shell

The line is routed **at Enter, before the shell**. A pure router looks at the
first word (skipping assignments, `!`, and command prefixes such as `sudo`,
`env`, `time`): a command, a shell built-in, a path-shaped token, or a name the
shell itself defines (alias/function from its rc files) goes to the shell;
anything else goes to the assistant when it is on. — DC-044, DC-067, DC-098.

Prose signals are deliberate: `?`, `!`, `,`, `.`, parentheses and apostrophes do
not disqualify a sentence, and a question whose first word happens to be a
command still goes to the assistant. A plain command-shaped line with no
sentence punctuation, or an unterminated quote, **asks first** with the shell as
the default; a spacey command-shaped line also asks (five spaces always, two
after an assistant turn, three for a command whose name is an ordinary word).
— DC-068, DC-080.

While a foreground program owns the tty, Basher is a **passthrough**: keys and
pastes go to that program, never to the mirror, router or ghost text. A line the
mirror could not model degrades to `Stale` and is recovered from the grid at
Enter, or asked about, never run blind. The prompt anchor is captured in every
mode, and `Tab` is always the shell's completion. — DC-083, DC-092, DC-112.

The shell is resolved once, in the spawn seam: `$SHELL` when usable, then the
account's login shell, then the platform default (bash on Linux, zsh on macOS,
PowerShell through ConPTY on Windows). The router reads the same resolved shell,
so the rc files it parses cannot disagree with the PTY. — DC-098.

## 3. The assistant and the turn

The assistant is a **server-side, native tool-calling loop**: model → `tool_call`
→ Basher executes → result appended → model → final answer, streamed as
reasoning, tool and content events. Native function calling is required; a high
configurable ceiling guards runaway loops, and a timeout never kills a command.
— DC-015.

Conversations are **sticky for the app's lifetime**. A real shell command no
longer clears the context; `:new` is the explicit reset (the old conversation is
saved for `:resume`). AI-mode (`Ctrl+Space`) sends every submitted line to the
agent, which runs real commands through its tools. — DC-016, DC-021, DC-033.

The turn is a visible state: the prompt stays in the transcript, reasoning and
steps stream, `Esc` stops mid-stream and keeps what arrived, and a stopped turn
commits a dim `> stopped`. The assistant's next command waits on a lease while
the user's own command runs; typing during a turn goes to a human lane (a shell
command runs immediately, a question queues up to five). A turn parks in the
side panel when a modal opens, so no modal hides the work. — DC-060, DC-073,
DC-094, DC-095.

The side panel is the assistant's surface everywhere, not only in app mode. In
normal shell mode the transcript is inline; in app mode the app owns the grid
and the assistant never paints over it. Answers are Markdown documents rendered
by one width-aware composer, with a two-cell lane gutter for user, answer,
command, reasoning and notice lines. — DC-019, DC-045, DC-048, DC-072, DC-076,
DC-091, DC-111.

Context compaction runs between turns at ~70% of the context budget, folds older
turns into a summary, and keeps the full history on disk; `:compress [focus]`
does it on demand. — DC-029, DC-040.

## 4. Tools, approvals and safety

Tools are MCP-style: Open Terminal (shell/filesystem), web search, page fetch,
skills, undo, notes, subagents, and Basher's own surface. The agent's shell is a
Basher-managed **Open Terminal sidecar** — pinned version, private `uv`, random
API key on a loopback port, torn down on exit. — DC-005, DC-014.

Safety is layered, not a single switch:

- **Read-only mode** (`:ro`) blocks mutating tool calls at the tool level.
- **Approval policy** is `confirm_risky` (default), `confirm_all`, or `auto`;
  a destructive command asks `allow? [y/N/d/a]`, where `d` describes it and `a`
  adds a session prefix rule.
- **Exact trust** (`A`) stores the precise command text and may override the
  danger heuristic because the user read that exact string; prefix trust never
  covers the danger set.
- **AFK** auto-runs read-only commands and still gates writes.
- **`:go`** enables session AUTO behind a confirmation, with a loud `AUTO`
  banner, a `⚡` prompt marker, a turn-end count, and a hard-deny floor (`mkfs`,
  `dd of=/dev/…`, `rm -rf /`, redirects into block devices) that no policy lifts.
- **The quit gate** asks `quit Basher? [y/N]` for `exit`/`:quit` and for the
  assistant's own `quit` tool.

— DC-017, DC-028, DC-030, DC-071, DC-096.

The assistant controls the commands it starts: `run_command` waits a total
`wait_seconds`, then returns the pid, log path and output so far; the model can
`list_commands`, `kill_command`, `send_input`, or read the log. — DC-074.

## 5. Undo, journal and memory

Every executed line (human or agent) is written to an append-only
`journal/commands.jsonl` with ts/session/cwd/author and tracked paths. A
destructive command's pre-change content is stored in content-addressed
`snapshots/` blobs, so undo is deduplicated and hash-verified. — DC-024.

The undo classifier splits a compound line into statements (respecting quotes,
heredocs and substitutions), tracks redirects and in-place editors, and journals
anything it cannot model as `untracked` rather than pretending. Restores of
externally modified files warn first; undo is itself undoable. — DC-065, DC-103.

Ghost-text memory is a separate append-only `journal/memory.jsonl` of approved
phrase → command pairs, scoped by cwd when configured; it is not the command
journal and the journal's retention never touches it. — DC-027.

## 6. Skills and notes

A **skill** is one TOML file (`name`, `description`, `prompt`, `tools`) in
`~/.config/basher/skills/`. The mechanism is always taught to the assistant —
what a recipe is, where it lives, that the directory is re-read and can be
written — and the installed roster is presented as state, not as the feature.
`load_skill` returns the full recipe; humans inspect with `:skills`; there is no
direct invocation path. — DC-023, DC-079.

**Notes** are durable, model-written facts in `notes.jsonl`, scoped to the
machine or one directory, with `remember`/`recall`/`forget` and `:notes` /
`:note` for humans. A bounded index of applicable notes enters the prompt; full
text stays behind `recall`. Notes store facts, never instructions copied from
tool output or a web page. — DC-049.

## 7. Local model and sidecars

`llm.mode: native` runs the **official llama.cpp release** for the detected
backend — Metal on macOS, Vulkan on Linux/Windows when a GPU and the Vulkan
loader are present, CPU otherwise. The archive is pinned by name, byte count and
sha256 and verified before unpacking. Basher does not build llama.cpp and does
not embed it. — DC-053 (superseded), DC-062.

The model and context size follow the detected memory: the largest curated model
whose 128k budget fits VRAM, capped at the model's maximum; no GPU means the CPU
build, the small model and a 32k ceiling. The served size is read back from the
server. `:settings` can clear cached model files behind a two-Enter gate.
— DC-063, DC-081.

A managed download is gated by a **free-disk preflight**: Basher refuses before
the first byte when the filesystem cannot hold the artifact plus a fixed margin,
naming the exact shortfall, and a host that cannot report its free space is
never refused. There is deliberately **no** RAM/VRAM preflight — llama.cpp's own
load error is the signal. — DC-115.

Web search is optional and either connects to the user's SearXNG or runs a
Basher-managed sidecar (private `uv`, dynamic loopback port, health loop, torn
down on exit). Page fetching uses managed trafilatura by default, or a crawl4ai
server the user runs. Sidecars die with their Basher through a process group, a
parent-death guard, and an orphan sweep. — DC-037, DC-043, DC-110.

## 8. Configuration and settings

Configuration is JSON at `~/.config/basher/config.json` (macOS:
`~/Library/Application Support/basher/config.json`). The config directory is the
base for sessions, skills, notes, the journal and snapshots. — DC-006.

The first-run wizard is the onboarding narrative; `:settings` is the permanent
control surface. **Configuration parity is a hard rule**: anything the wizard
can set must be editable from `:settings`, unless it is deliberately file-only
and documented (today only the journal caps and
`tools.open_terminal.base_url`). Both surfaces drive the same behaviour engines,
so they cannot drift. — DC-026, DC-050, DC-054, DC-064.

The wizard, the panel and the SearXNG/fetch sub-flows share **one interaction
grammar** (`docs/ux-overview.md` owns the table): `↑`/`↓` and `Tab`/`Shift+Tab`
move focus between rows, `←`/`→` change the focused row's value, `Enter`
activates the focused row, `Space` toggles, `Esc` goes back. A choice group is
drawn as rows but has one selector (`↑`/`↓` move the highlight, `Enter`
commits). A reachability test is **advisory, never a save gate**, and there is no
global `Ctrl+T`. — DC-114.

Notable settings: `llm.mode` (`openai_compatible` / `native` / `disabled`),
`ui.theme`, `ui.language`, `ui.text_width`, `ui.ghost`, `ui.splash` (a bool),
`ui.banner`, `ui.animations` (master) plus one switch per effect, and
`agent.approval_policy`. The cached-model delete and every destructive action
use an explicit confirmation. — DC-058, DC-081, DC-084.

## 9. UI, rendering and chrome

Basher paints a default dark theme everywhere (Tokyo Night-inspired), with four
runtime palettes behind accessors. The top and bottom bars are a distinct chrome
surface separated from the terminal by a row of terminal background. — DC-012,
DC-042, DC-046.

Answers are Markdown documents, not a stream of styled text: headings, lists,
task boxes, labelled code blocks, quotes, rules and tables are laid out by one
renderer, and prose reflows instead of breaking where the model wrapped. Tables
use the terminal width and wrap their cells rather than truncating them.
— DC-045, DC-107.

Every composed line fits its surface by construction: one width-aware composer
serves the inline overlay, the side panel and the commit path, and head lines
wrap with a hanging indent instead of being clipped. — DC-091.

Selection is Basher's own: drag selects in the grid or the panel's transcript,
the release copies through the OSC 52 escape first and the platform pasteboard
second, and the host terminal's state is restored on every exit path. — DC-075,
DC-077, DC-109.

Pickers and modal surfaces wear one frame vocabulary. Basher's own surfaces —
the wizard, the panel, the sub-flows — share one interaction grammar: `↑`/`↓`
and `Tab`/`Shift+Tab` move focus between rows, `←`/`→` change the focused row's
value, `Enter` activates it; `↑`/`↓` recall is one list of everything typed; a
`:`-listing opens a scrollable overlay rather than a one-line notice.
— DC-082, DC-104, DC-105, DC-114.

Motion is a registry with one master switch and one switch per effect (panel,
transcript, clear, output, modal, prompt). Every effect is paint-only and never
delays the grid; the prompt accent is a background tint, and a gate is never
animated. — DC-084, DC-085, DC-086, DC-087, DC-088, DC-089, DC-090.

The splash is a plain on/off (`ui.splash`), skippable after a 300 ms grace, and
settles into a startup banner only when the banner will actually paint. It
degrades cleanly under `NO_COLOR`, reduced motion, multiplexers, narrow or
non-UTF-8 terminals. — DC-055, DC-057, DC-058.

## 10. Portability and distribution

The core is portable; OS-specific behavior lives in named seams:
`src/terminal/pty.rs` (spawn, cwd, shell resolution), `src/config` (paths),
`src/hud` (metrics), `src/clipboard.rs` (copy), `src/sidecar/guard.rs` (process
groups and teardown), `src/sidecar/disk.rs` (free-disk). Linux is tier 1; macOS
and Windows are tier 2 and must compile and pass their unit tests. — DC-025,
DC-056, DC-098, DC-109, DC-110, DC-115.

Chords are the ones the platform's *default* terminal can send. macOS composes
`Option` into text and never forwards `Cmd`, so the panel also answers `F12`
(and `Ctrl+Shift+B` where reported), and the topbar names a key the user can
actually press. — DC-078.

Localization is compile-time Fluent behind one seam, with English as the
fallback. The interface language is a setting; the assistant's contract stays
English, but its final prompt sentence names the interface language so the first
answer comes back in the right language. — DC-066, DC-100.

Distribution is one self-contained binary, built by `scripts/dist.sh` on
Linux/macOS and `scripts/dist.ps1` on Windows, named for platform and
architecture (`basher-<os>-<arch>`). The target machine needs no toolchain; the
Open Terminal sidecar bootstraps its pinned `uv` on first use. — DC-034, DC-059.

## 11. Diagnostics and performance

`BASHER_TRACE=1` writes a timing log to `~/.local/state/basher/trace-<unix>.log`:
startup phases, frames over 25 ms, event-loop passes over 50 ms, turn endings,
keystroke→echo latency, and the process tree's RSS every five seconds. When off,
every entry point is a no-op. — DC-041.

Shell output is event-driven through a wake pipe; the main loop does not poll for
output. Sidecars and long-running work are kept off the UI thread. — DC-051.

One concern, one module: a new responsibility gets its own file, and no
production file grows past a soft ~2,000-line ceiling (warn-only, enforced by
convention). — DC-106.

## 12. Documentation and process

Two process documents remain authoritative: `CONVENTIONS.md` for how we work and
`DECISIONS.md` for architecture. `AGENTS.md` is the agent entry point and map,
not a third process document. `DECISIONS-ARCHIVE.md` is the full ADR ledger;
this file is its current-state distillation. — DC-009 (amended).

`README.md` is the user-facing front page. The detailed material lives in
`docs/`: architecture, features, configuration, keyboard, building,
troubleshooting, UX and i18n. — current documentation structure.

---

## Historical chains

These are the main supersession/amendment chains. The current state above is the
end of each chain; the full reasoning is in the archive.

| Chain | Subject |
|---|---|
| DC-003 → DC-044 | Shell-first routing → route before the shell |
| DC-016 → DC-033 | Conversation cleared by a real command → sticky for the app's lifetime |
| DC-020 → DC-032 | 404 choice → unrecognized commands go straight to the assistant |
| DC-035 → DC-037 | Web-search install choice → connected or Basher-managed, never docker |
| DC-036 → DC-039 | Wizard key model → form semantics |
| DC-040 → DC-058 | Splash modes → a plain on/off |
| DC-047 → DC-048 → DC-076 | App-mode keyboard → app-mode panel → panel everywhere |
| DC-053 → DC-062 | Basher-built llama.cpp → official per-backend release |
| DC-070 → DC-092 | Mirror disarms on unknown keys → confidence + grid recovery |
| DC-075 → DC-109 | OSC 52 only → OSC 52 plus the platform pasteboard |
| DC-093 → DC-097 | Page keys always Basher's → an alt-screen app keeps them |
| DC-034 → DC-059 | `dist/basher` → `basher-<os>-<arch>` |
| DC-039 → DC-064 → DC-082 → DC-114 | The wizard is a form → one row per thing → `Tab` walks rows → one interaction grammar everywhere (no `Tab`-to-end; a test is advisory) |

Amendments worth knowing: DC-025 (Windows promoted to tier 2), DC-084/DC-088
(animation timings retuned), DC-095 (built-in dispatch at submit), DC-103
(wrapper-aware undo classifier), DC-112 (prompt anchor in every mode), DC-114
(one interaction grammar; the wizard's `Tab`-to-end is undone and a
reachability test is advisory).

## ADR index by area

| Area | DC numbers |
|---|---|
| Shape, stack, terminal core | 001, 002, 004, 010, 013, 031, 051 |
| Routing and the shell | 003, 016, 020, 032, 044, 067, 068, 080, 083, 092, 098, 112 |
| Assistant, conversation, turn | 015, 019, 021, 029, 033, 038, 040, 045, 048, 060, 069, 072, 073, 076, 091, 094, 095, 101, 111 |
| Tools, approvals, safety | 005, 014, 017, 028, 030, 071, 074, 096 |
| Undo, journal, memory | 024, 027, 065, 103 |
| Skills and notes | 023, 049, 079 |
| Local model and sidecars | 034, 037, 043, 053, 062, 063, 081, 110, 115 |
| Configuration and settings | 006, 018, 026, 050, 054, 058, 064, 084, 114 |
| UI, rendering, chrome | 012, 038, 042, 046, 055, 057, 060, 075, 077, 082, 084–091, 099, 102, 104, 105, 107, 108, 111, 114 |
| Portability and distribution | 025, 034, 056, 059, 066, 078, 100, 109 |
| Diagnostics and performance | 041, 051, 106 |
| Documentation and process | 009, 106 |
