# Basher

A modern, AI-powered terminal that looks and feels like bash — but with superpowers when you need them.

## Overview

Basher is a TUI (Terminal User Interface) application designed to be a drop-in replacement for your shell. It replicates the familiar `user@device:~/path $` prompt and behaves exactly like a real terminal for known commands. When input isn't recognized as a valid command, it's handed to an LLM agent that can execute tools, search the web, and explain itself — with your approval for anything risky.

```
$ what is the current load average on this machine
  > Reasoning…
  > ran: uptime · load average shown  ✓
  The current system load averages are: 1 min: 0.52,
  5 min: 0.38, 15 min: 0.41 — a light load.
```

The transcript streams **inline, right above your prompt** — no chat window, no
alt-screen. When the turn ends it is committed to your scrollback like any other
terminal output, and a fresh prompt appears below it.

## Architecture

Basher uses a **shell-first** approach — every input is attempted against the
underlying shell first. With AI enabled, an unrecognized command
(`command not found`) goes straight to the assistant — no per-typo question.
A submitted line with an unterminated quote is genuinely ambiguous (the shell
would swallow the Enter into a `PS2` continuation), so that case keeps the
explicit `talk to the assistant? [y/N]` choice. With AI off, both paths are
plain shell errors. And when you want full AI control, **AI-mode**
(`Ctrl+Space`) sends every line to the agent instead.

- `ls -la` → runs natively, instant response
- `git status` → runs natively, full git output
- `what's the weather in Reykjavik?` → not a command → the assistant answers
- `what's the current folder` → unterminated quote → *ask the assistant?*
- `Ctrl+Space` → AI-mode: everything goes to the agent, which runs real
  commands through its tools

### Core components

- **Terminal emulation**: Basher is a real terminal — it spawns your `$SHELL -i -l`
  in a PTY (`portable-pty`), feeds the bytes into an `alacritty_terminal` state
  machine, and renders the live cell grid with `ratatui`. Full-screen apps
  (`less`, `htop`, `vim`) work, including mouse-forwarding to apps that request it
  — and while an app owns the alternate screen it also owns the keyboard
  (DC-047; one reserved `Ctrl+Alt+B` escape, which opens an AI side panel beside
  the app — DC-048).
- **AI agent loop**: native tool-calling with streamed reasoning, tool steps,
  and markdown answers; approval gates; sticky conversations.
- **Open Terminal sidecar**: a Basher-managed service (pinned version, private
  `uv` tool environment, random API key on a local port, torn down on exit)
  providing the shell/filesystem tools.
- **Session store**: every conversation is saved under `~/.config/basher/sessions/`.

### Tools

| Tool | Description |
|------|-------------|
| **Open Terminal** | `run_command`, `read_file`, `write_file`, `list_dir`, `search` — the Basher-managed sidecar, installed and pinned automatically. The agent's cwd is re-synced to your prompt's cwd every turn |
| **web_search** | SearXNG metasearch — optional, guided setup in the settings |
| **load_skill** | Returns a skill's full recipe (see Skills below) |
| **undo** | List and restore journaled destructive operations (see Undo below) |
| **spawn_subagent** | Offloads a self-contained sub-task to a fresh-context agent run |

## Features

### Shell experience

- **🎨 Bash-like TUI** — your real shell (`$SHELL -i -l`) in a real terminal: native
  rendering, scrollback (10k lines, mouse wheel + `Ctrl+Alt+↑/↓`), full-screen apps.
  When a full-screen app is up, every key is the app's — `Ctrl+X` exits nano,
  `Ctrl+Q` is the app's own, and only `Ctrl+Alt+B` comes back to Basher, opening
  an AI side panel beside the app (see [Full-screen apps](#full-screen-apps)).
- **⚡ Ghost-text** — type natural language at the real prompt and Basher suggests a
  shell command as a dim ghost suffix (`Tab`/`→` accepts, any other key dismisses).
  Accepted pairs are **remembered locally**: similar phrases get an instant
  `· remembered` suggestion with no model call.
- **📜 Fuzzy history** — `Ctrl+R` opens a fuzzy picker over everything you and the
  AI have run (journal-backed), with scope cycling (`Tab`: global → this directory →
  this session). `Enter` inserts editable, `Alt+Enter` runs immediately.
- **🔍 Explain last output** — `Ctrl+X` (or `:explain`) sends the last ~40 lines of
  on-screen output plus your cwd to the AI. No more copy-pasting errors.
- **↻ Session resume** — `:resume` lists past conversations (time, cwd, title, turns)
  and restores one — messages, read-only state, and the sidecar cwd.
- **📤 Export** — `:export` writes the current session as clean, shareable Markdown;
  `:export clip` copies it via OSC 52.

### Safety and trust

- **🛡️ Graduated approvals** — destructive commands ask
  `allow? [y/N/d/a]`: **d**escribe (a small model call explains what the command
  does), **a**lways-allow (session trust prefix, auto-runs future matching commands
  with an `⚙ auto-approved` tag). Dangerous tokens render red; the hard-deny list
  always re-prompts. `:trust` lists and clears session rules.
- **😴 AFK mode** — `:afk` shows an explicit amber banner: read-only commands
  auto-run (`⚙ auto:`), writes still need `y`. An audited autonomy window —
  never opt-out magic.
- **⊥ Read-only mode** — `:ro` blocks all mutating tool calls; an `RO` badge shows
  in the topbar.
- **⎄ Terminal undo** — every destructive command (`rm`, `mv`, editors, redirects)
  is journaled with its pre-change content snapshotted under
  `~/.config/basher/journal/` + `snapshots/`. `:undo` lists, previews, and restores
  — restores of externally-modified files warn first (`⚠ edited outside basher`).
  Undo is itself undoable.
- **Context compaction** — at ~70% context usage the conversation folds older
  turns into a summary (auto, between turns; visible collapsible line;
  `Ctrl+K` to steer manually). Full history stays on disk. `:compress [focus]`
  does it on demand and keeps only the last exchange verbatim.

### AI-mode and conversations

- **🤖 AI-mode** (`Ctrl+Space`) — Basher owns the prompt row (`(AI active)`), every
  line goes to the agent (real commands run through its tools, results stream as
  transcript steps), the conversation never expires, and the shell lines you ran
  between turns are injected as context. `Esc`/`Ctrl+Space` returns to the shell.
- **🧠 Line routing** — the first word decides: a command (or a path, or a
  shell built-in) runs in the shell; anything else goes **straight to the
  assistant**, with no `command not found` in between. A command-shaped
  sentence (`vi höll på att gå igenom kodbasen här`) or an unterminated quote
  **asks** first: `y` to the assistant, `n`/Enter to the shell.
- **📐 Answers rendered as Markdown** — headings keep their markers and level
  colours, lists are numbered/nested (with `[ ]`/`[x]` task boxes), code blocks
  are labelled and barred with their indentation intact, tables align, quotes and
  rules render, and prose reflows instead of breaking where the model wrapped.
- **💰 Visible context meter** — the bottom status strip shows mode, context usage
  (amber >70%, red >90%), token totals, and cwd. The ring renders there only, and
  only when a context size is configured.
- **💾 Sticky conversations** — the conversation survives turns *and* real shell
  commands for the app's lifetime (DC-033): a shell detour never kills the AI
  context, and every turn re-sends the last shell lines as context. `:new`
  starts a fresh conversation (the old one is saved to
  `~/.config/basher/sessions/`, so `:resume` finds it).
- **🧩 AI side panel in full-screen apps** — while `nano`/`vim`/`less`/`htop`
  own the screen, `Ctrl+Alt+B` (or the topbar's `Panel(Ctrl+Alt+B)`) splits the
  terminal: the app keeps a real, resized PTY on the left, and Basher's
  conversation sits on the right. Each message attaches a **snapshot of the
  visible app screen** (not the byte stream), so you can ask "what is this
  error?" about the TUI in front of you. `Esc` hands the keyboard back to the
  app without closing the panel (the app receives every key again);
  `Ctrl+Alt+B` closes it and restores the app's full width. Off by default,
  app-mode only — the normal shell keeps its inline transcript (DC-019/DC-048).

### Configuration and services

- **⚙️ Settings panel** — `:settings` (or click **Settings** in the topbar) opens a
  single-page panel (AI / Tools / Behavior) with mouse + keyboard parity and
  explicit Save (hot-reload) / Cancel. First launch keeps the step-by-step wizard.
- **🧭 Command palette** — `F1`, `:help`, or clicking **Commands(F1)** in the topbar
  opens every command and key binding in one filterable overlay: type to
  narrow, Enter to run.
- **🖱️ Interactive topbar** — `Commands(F1)  Settings(S)  AI(A)  RO(R)` clickable
  segments with hover feedback, plus `Alt+S`/`Alt+A`/`Alt+R` hotkeys. Uniform
  full-width bar; on a narrow terminal the segments drop from the right, leaving
  `Commands(F1)` last. The bar always belongs to Basher, so it stays clickable
  (the way into the palette) while `nano`/`vim`/`htop` own the grid.
- **🧠 Skills** — `~/.config/basher/skills/*.toml` recipes (name, description,
  prompt, tool allowlist) made available **to the AI**: the agent sees a compact
  index and pulls the full recipe with `load_skill`. `:skills` lists them for
  humans. Seeded with `explain`, `commit`, `summarize`.
- **📄 Page fetching** — `fetch_url` reads a page and hands the AI clean Markdown:
  Basher's own fetcher (trafilatura in a private environment, ≈20 MB, no
  browser) or a **crawl4ai** server you run, which also renders JavaScript.
  Set it up in the wizard's Tools step or in `:settings`.
- **🐍 Managed services** — the Open Terminal sidecar installs, pins, and tears
  itself down, and **web search** works the same way: either **connect** to a
  SearXNG you already run (address + port, tested like the LLM endpoint, with the
  403 JSON-API fix spelled out) or let Basher **install and manage one** — a single
  path, no docker, no root: a pinned upstream source tree, a private `uv` Python,
  and the upstream `granian` server on a dynamically allocated port (≈450 MB on
  disk including uv, its managed Python and its shared package cache — ≈165 MB of
  that is the instance itself; starts and stops with Basher). Its settings are
  tuned for the agent rather than for a human browser: JSON output, a curated
  engine set, a 2.5 s per-engine timeout, and no metrics, autocomplete or
  favicon lookups. Web search is
  **optional** and skippable from
  every phase (`s`, wizard and `:settings`); a connection that fails its test is
  never saved — `Enter` then means "continue without web search".

## Full-screen apps

`nano`, `vim`, `less`, `htop` and friends take over the alternate screen
(`ESC[?1049h`). Basher detects that live from its terminal state machine, and
while it is true **the app owns the keyboard**:

- every key is forwarded verbatim — `Ctrl+X` is nano's exit, `Ctrl+Q` is the
  app's (`less` uses it), `F1` is the app's help, and Alt/Meta keys arrive as
  `ESC`-prefixed sequences. Basher does not start an AI turn, run a
  `:`-command, suggest ghost text, or record the app's keystrokes as shell
  history;
- paste goes straight to the app;
- the one exception is **`Ctrl+Alt+B`**, which opens (and focuses) Basher's
  **AI side panel** beside the app. The topbar shows a clickable
  `Panel(Ctrl+Alt+B)` item for the whole time the app owns the screen, so the
  mouse alone is enough; the topbar itself stays clickable (DC-022/DC-047).

### The AI side panel

The panel is **off by default** and app-mode only: it never opens by itself, and
the shell path keeps the inline transcript (DC-019). When opened:

```
┌──────────────────────────────┬──────────────────────┐
│ nano / vim / htop            │  AI · app mode       │
│ (a real, resized PTY)        │  screen: 12 lines    │
│                              │  > what is this?     │
│                              │  It looks like …     │
│                              ├──────────────────────┤
│                              │ > _                  │
└──────────────────────────────┴──────────────────────┘
```

- The app is told it is narrower (a real `SIGWINCH`); the panel is one column of
  terminal background away on the right (~38% wide, at least 32 and at most 60
  columns, with the app keeping at least 40). Below 80 columns the panel refuses
  to open with a notice — the full-width app keeps working.
- Each message attaches a **snapshot of the visible screen** (one line per
  viewport row, wide characters intact, capped at ~40 lines) and clearly labels
  it untrusted. The screen is read only when you submit, never continuously.
- `Esc` returns the keyboard to the app and leaves the panel visible; the app
  receives every key again. `Ctrl+Alt+B` (or the topbar item) closes the panel
  and gives the app its full width back. `Enter` sends, `F1` opens the command
  palette, `PageUp`/`PageDown` scroll the conversation.
- The AI is **advise-only** toward the app: it never types into nano/vim. Its
  sidecar tools keep the normal approval gates.
- Closing the app collapses the panel (a turn still running finishes with the
  panel up, then the shell returns at full width). Nothing is ever written into
  the app's PTY.

Exit the app and every Basher key returns immediately. `Ctrl+Q` resumes
meaning "quit Basher" only at the shell prompt or in a Basher surface.

## Keyboard reference

| Key | Action |
|-----|--------|
| `Ctrl+Space` | Toggle AI-mode |
| `Tab` / `→` (on ghost) | Accept the ghost suggestion |
| `Ctrl+R` / `Alt+Enter` | Fuzzy history picker / insert + run |
| `Ctrl+X` | Explain the last output |
| `Ctrl+K` | Compact the conversation now (steering prompt) |
| `F1` | Command palette: every command and key binding, filterable (same as clicking `Commands(F1)` in the topbar) |
| `Tab` (in a turn) | Expand/collapse reasoning |
| `Esc` | Stop a running turn / dismiss pickers (in the side panel: return focus to the app) |
| `Alt+S` / `Alt+A` / `Alt+R` | Settings / AI toggle / read-only |
| `:ro` `:undo` `:resume` `:export` `:memory` `:skills` `:trust` `:journal` `:afk` `:new` `:compress` `:help` | Built-in commands (they work in AI mode too; `F1` lists them all) |
| `Ctrl+Q` | Quit Basher (at the shell prompt; inside a full-screen app it is the app's key) |
| `Ctrl+Alt+B` | While a full-screen app owns the screen: open/close the AI side panel (also clickable as `Panel(Ctrl+Alt+B)` in the topbar) — the one key the app never receives |
| `PageUp` / `PageDown` (panel) | Scroll the side panel's conversation |

## Configuration

Basher uses a JSON configuration file stored in `~/.config/basher/config.json`.
On first launch the file does not exist, Basher starts with built-in defaults,
and the onboarding wizard writes the file when you finish (or skip).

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
    "open_terminal": { "enabled": true, "base_url": null },
    "searxng": { "enabled": false, "base_url": "http://localhost:8888" },
    "journal": { "enabled": true, "retention_days": 14, "verify_external": true }
  },
  "ui": { "theme": "dark", "splash": "first_launch" }
}
```

- `llm.mode` — `openai_compatible` (any OpenAI-compatible endpoint), `native`, or
  `disabled` (no AI).
- `llm.context_size` — token budget for the context ring; `0` = unset (no ring, no
  compaction).
- `tools.journal` — the terminal-undo journal (see Safety above).
- `ui.splash` — `first_launch`, `always`, or `never`; `--splash` always forces it.
- `tools.fetch` — page fetching: `enabled`, `managed` (Basher's own trafilatura
  environment), `base_url` (a crawl4ai server, preferred when set and also used
  for JavaScript pages) and `api_key` (its bearer token, if it needs one).
- `ui.theme` — `tokyo-night` (default), `gruvbox-dark`, `nord`, or
  `solarized-light`. Picked in the wizard's appearance step (live preview) or in
  `:settings`; `dark`/`light` are accepted as aliases for the first and last.
- `ui.text_width` — the maximum visible width of the AI's text (default `100`
  columns); `0` uses the whole terminal width. Long answers wrap here instead of
  running the full width of a wide terminal.

Data layout under `~/.config/basher/`:

```
config.json            settings
sessions/              saved AI conversations
skills/                AI-available recipes (TOML)
plugins/               reserved (no plugin system yet)
journal/commands.jsonl command audit (human + AI)
journal/memory.jsonl   ghost-text memory (phrase → command)
snapshots/             content-addressed pre-change backups
```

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

### First Launch

On first launch (no config file yet), Basher runs an onboarding wizard with
five steps:

1. Welcome
2. LLM — mode, endpoint, API key, model, context size
3. Tools — Open Terminal (installed and started here automatically, live
   progress shown) and web search (connect to a running instance, install a
   private one, or skip)
4. Preferences — theme and splash behaviour
5. Review — confirm, which saves `~/.config/basher/config.json`

Every screen works the same way: **Enter continues** (it commits the
field you are on), `←`/`→` change a value, `↑`/`↓` move between rows, and `Esc`
goes back one step. Each screen ends with an explicit `▸ Continue` row, and
text fields are drawn in brackets — type into them directly.

Pressing **Skip** on the Welcome screen finishes with AI disabled (all other
settings keep their defaults) and saves the config, so the wizard does not run
again. Aborting (Esc / Ctrl+C / Ctrl+Q) saves nothing, and the next launch
re-runs the wizard.

You can reopen the wizard any time with `./basher.sh --wizard`, or — after
setup — use the single-page settings panel via `:settings` (hot-reloads on
Save).

## Distributing to another machine

Basher ships as a **single self-contained binary** — no Rust toolchain, no
system packages, no build step on the target (DC-034):

```bash
./scripts/dist.sh            # dist/basher (glibc build — recent distros)
./scripts/dist.sh --static   # dist/basher (static musl build — any x86_64 Linux)
```

Copy `dist/basher` to the other machine (check the printed sha256), `chmod +x`
it, and run it. On first launch the onboarding wizard runs locally (API key,
tools, theme). The Open Terminal sidecar installs its pinned `uv` under
`~/.local/share/basher/` on first use — that one step needs network + curl;
without it Basher runs fully, the Open Terminal tool is simply unavailable.
All state (config, sessions, journal, skills) lives per-machine in
`~/.config/basher/`.

## When the interface feels slow

Basher ships its own stopwatch. Run it with tracing on:

```bash
BASHER_TRACE=1 ./basher.sh
```

Everything it measures goes to `~/.local/state/basher/trace-<timestamp>.log`
(never `/tmp`): the startup phases (config, splash, wizard, journal, hand-off
to the shell), every frame that took more than 25 ms, every event-loop pass
over 50 ms, each AI turn's end (answer size, tool steps, finish reason), and
the **whole process tree's memory** every five seconds — Basher, the shell it
drives and every service it started.

Reproduce the slowness for a minute or two, quit, and send that file (plus
`uname -a`, and whether `$HOME` is on a network mount). One line is enough for
most cases:

- big `frame (draw)` or `iteration` times → the main loop is starved (look for
  an install running: `rss` jumping by hundreds of MB is the signature);
- `rss` climbing without end → a runaway sidecar;
- a long `startup (to the app loop)` → the machine's disk or `$HOME` is slow;
- long `turn end` gaps → the model endpoint, not Basher.

## Roadmap

- [x] TUI shell-like interface, shell-first execution, AI choice flows
- [x] Onboarding wizard + single-page settings panel (hot-reload)
- [x] Open Terminal sidecar + web search (connect or a managed SearXNG sidecar)
- [x] AI-mode with sticky conversations, ghost-text memory, compaction
- [x] Skills, journal + snapshots, `:undo`, fuzzy history, `:resume`, `:export`
- [x] Trust prefixes + AFK mode, status strip, interactive topbar, mouse support
- [ ] Crawl4AI integration (external/optional)
- [ ] MCP tool server protocol support
- [ ] Shell integration for human exit codes (journal + explain)
- [ ] macOS and Windows support (portable core in place; see DC-025)
- [ ] Multi-provider LLM support

## License

MIT
