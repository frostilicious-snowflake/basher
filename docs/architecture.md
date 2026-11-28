# Architecture

How Basher is put together: the terminal core, line routing, the agent loop, and the tools. The binding, current decisions are in [`DECISIONS.md`](../DECISIONS.md); this page is the readable map.

## Line routing

Basher routes each submitted line **before** the shell sees it (DC-044). The first word decides:

- a command (a PATH executable, a shell built-in, a path-shaped token, or a name your shell defines — an alias or function from `.bashrc`/`.zshrc`, or from your PowerShell profile on Windows) → the real shell;
- anything else → the assistant, immediately, with no `command not found` round trip;
- a question or a punctuated sentence whose first word happens to be a command (`who wrote this?`, `find out what's wrong!`) → the assistant too: `?`, `!`, `,`, `.`, parentheses and apostrophes are prose signals, not command signals (DC-068);
- a plain command-shaped run with no sentence punctuation (`vi höll på att gå igenom kodbasen här`, `sudo systemctl restart nginx`) or an unterminated quote → **ask first**: `y` sends it to the assistant, `n`/Enter keeps it in the shell;
- **spacey prose whose first word is a command** (`du kan läsa README.md åt mig och sammanfatta` — `du` is *you* in Swedish, and the file name disqualifies it from the sentence test) → **ask first** as well: five spaces are prose enough, two are when the previous line went to the assistant, and three for a command whose name is an ordinary word (`du`, `man`, `cat`, `find`, `sort`…). A line with a flag, an absolute path, an operator (`|`, `&`, `>`, `$`, `` ` ``, a glob, `#`) or a quote is a deliberate command and never asks (DC-080).

The shell remains the default executor and the old `command not found` seam remains as a safety net. With AI off, every path is plain shell behavior. When you want full AI control, **AI-mode** (`Ctrl+Space`) sends every line to the agent instead.

- `ls -la` → runs natively, instant response
- `ll` → your own alias from `.bashrc`, run by the real shell
- `git status` → runs natively, full git output
- `what's the weather in Reykjavik?` → not a command → the assistant answers
- `who wrote this?` / `find out what's wrong!` → a question (first word is a command, but the punctuation and shape are prose) → the assistant
- `sudo systemctl restart nginx` → a plain command-shaped run → *ask: shell (Enter) or assistant?*
- `what's the current folder` → unterminated quote → *ask the assistant?*
- `du kan läsa README.md åt mig` → spacey prose that starts with a command → *ask: assistant (y) or shell (Enter)?*
- `Ctrl+Space` → AI-mode: everything goes to the agent, which runs real commands through its tools

### Core components

- **Terminal emulation** — Basher is a real terminal: it spawns your login shell in a PTY (`portable-pty`) — `$SHELL` when it names a usable binary, otherwise the account's own shell, otherwise the platform default (bash on Linux, zsh on macOS, PowerShell through ConPTY on Windows; DC-098) — feeds the bytes into an `alacritty_terminal` state machine, and renders the live cell grid with `ratatui`. Full-screen apps work, including mouse forwarding to apps that request it. When an app requests the alternate screen it also owns the keyboard (DC-047), with one reserved `Ctrl+Alt+B` escape that opens the AI side panel (DC-048) — a panel that now works at the shell prompt too (DC-076) and whose transcript, like the grid, is selectable and copied through OSC 52 (DC-075/DC-077).
- **AI agent loop** — native tool-calling with streamed reasoning, tool steps, and Markdown answers; approval gates; sticky conversations; automatic and on-demand context compaction.
- **Open Terminal sidecar** — a Basher-managed service (pinned version, private `uv` tool environment, random API key on a local port, torn down on exit) providing the shell/filesystem tools. It runs on Windows too (ConPTY through `pywinpty`); on that platform its command runner is `cmd.exe` and there is no PowerShell option, so Basher states the dialect in the request context instead of letting the model guess (card 114).
- **Managed services** — web search and page fetching either connect to something you already run or install and manage their own private environment, with no docker and no root (DC-037/DC-043).
- **Session store** — every conversation is saved under `~/.config/basher/sessions/`; notes, the command journal, snapshots, skills, and settings live beside it.

### Tools

| Tool | Description |
|------|-------------|
| **Open Terminal** | `run_command` (waits `wait_seconds`, then hands back the process id + log path), `kill_command` (stop a running command: SIGTERM, or SIGKILL with `force`), `send_input` (answer a prompt or send Ctrl+C), `list_commands` (what is still running), `read_file`, `write_file`, `list_dir`, `search` — the Basher-managed sidecar, installed and pinned automatically. The agent's cwd is re-synced to your prompt's cwd every turn |
| **web_search** | SearXNG metasearch — optional, guided setup in the wizard or `:settings` |
| **fetch_url** | Reads a web page as clean Markdown through Basher's own browserless fetcher or a crawl4ai server you run |
| **load_skill** | Returns a skill's full recipe (see Skills below) |
| **undo** | List and restore journaled destructive operations (see Undo below) |
| **remember** / **recall** / **forget** | The AI's durable notes about this machine and project (`notes.jsonl`) |
| **spawn_subagent** | Offloads a self-contained sub-task to a fresh-context agent run |
| **basher** | Basher's own surface: `quit` (always asks `quit Basher? [y/N]` first), `settings`, `commands` — the panel and the command list, opened for you when the turn ends |
