# Basher

A modern, AI-powered terminal that looks and feels like bash — but with superpowers when you need them.

## Overview

Basher is a TUI (Terminal User Interface) application designed to be a drop-in replacement for your shell. It replicates the familiar `user@device:~/path $` prompt and behaves exactly like a real terminal for known commands. When a line is not a command, it is handed to an LLM agent that can execute tools, search the web, read pages, and explain itself — with your approval for anything risky.

```
$ what is the current load average on this machine
  > Reasoning…
  > ran: uptime · load average shown  ✓
  The current system load averages are: 1 min: 0.52,
  5 min: 0.38, 15 min: 0.41 — a light load.
```

In the normal shell, the transcript streams **inline, right above your prompt** — no chat window. When the turn ends it is committed to your scrollback like any other terminal output, and a fresh prompt appears below it.

The one exception is a full-screen app. While `nano`, `vim`, `less`, or `htop` owns the alternate screen, Basher gives the app **every key** and offers an optional **AI side panel** beside it, with a snapshot of the visible app screen attached to each question (see [Full-screen apps](#full-screen-apps)). That same panel opens at the shell prompt (`Ctrl+Alt+B` or the always-present `Panel(Ctrl+Alt+B)` topbar item), and it is where the conversation lives while it is open.

## Architecture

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

## Features

### Shell experience

- **🎨 Bash-like TUI** — your login shell (resolved per platform, DC-098: bash on Linux, zsh on macOS, PowerShell through ConPTY on Windows) in a real terminal: native rendering, 10k-line scrollback, mouse wheel + `Ctrl+Alt+↑/↓` (`Ctrl+Shift+↑/↓` on macOS), full-screen apps.
- **🖱️ Selection and copy that always work (tasks 088/090, DC-075/DC-077)** — drag over the output and the cells invert like in any terminal; releasing copies them to your clipboard (OSC 52, so it works over SSH and in every terminal — no `pbcopy`, and no *hosting*-terminal bypass modifier to remember: `⌥` on Terminal.app/iTerm2, `Shift` on kitty/WezTerm/Ghostty). Over an app that tracks the mouse, `Shift`+drag is Basher's (a plain drag stays the app's); the panel's transcript is selectable the same way, so a panel turn's answer can always be copied; `:copy` and `Ctrl+Shift+C` re-copy the selection; a stray click never overwrites the clipboard; and a closed window or `kill -HUP` restores the terminal (cursor, colors, mouse capture, alternate screen) instead of leaving it unable to select anything.
- **⌨️ Chords your terminal can actually send (task 091, DC-078)** — Basher's own chords are `Ctrl+Alt+*` (the panel, the scrollback) and `Alt+S`/`Alt+A`/`Alt+R` (the topbar), which a *default* macOS terminal cannot deliver: `⌥` composes text (`⌥B` is `∫`) and `⌘` never reaches an application. On macOS the same surfaces therefore also answer **`F12`** (the panel — no configuration needed at all), `Ctrl+Shift+B` (the panel, where the terminal reports the shifted form: iTerm2's *Report modifiers using CSI u*, kitty, WezTerm, Ghostty), `Ctrl+Shift+↑/↓` (the scrollback) and `Ctrl+Shift+S/A/R` (the topbar toggles) — and the topbar says so: on a Mac the segment reads `Panel(F12)` and `AI(Ctrl+Space)` instead of naming a key your terminal cannot send. `Ctrl+Alt+B` keeps working for anyone who enabled *Use Option as Meta key* (Terminal.app) or *Left Option key: Esc+* (iTerm2), and the `Panel(…)` segment is clickable everywhere, which is the mouse path when a full-screen app owns the keyboard.
- **🎬 Splash + startup banner** — a large, legible `BASHER` wordmark (ANSI Shadow) revealed by a diagonal-gradient wipe with a shimmer and a fading tagline; its last beat glides the wordmark up to sit as a banner above the first prompt on every launch, then scrolls away with output (a MOTD, not fixed chrome). Skippable after 300 ms, and it degrades cleanly: `NO_COLOR` / reduced motion render it static, `tmux`/`screen` skip the shimmer, narrow or non-UTF-8 terminals fall back to ASCII art, and a non-tty / `TERM=dumb` / `CI` run prints one plain line and skips the alternate screen (cards 040/066, DC-055; the glide is skipped when the onboarding wizard takes the screen next, DC-057).
- **🧭 Scrolling is always yours (task 108, DC-093)** — `Ctrl+Alt+↑/↓` (`Ctrl+Shift+↑/↓` on macOS), `PageUp`/`PageDown` and the wheel scroll Basher's scrollback in every mode where there is one, even while a foreground job owns the keyboard; over a full-screen app the page keys stay the app's (its alternate screen has no scrollback) and `Shift`+wheel does Basher's scroll where the app tracks the mouse. `End` (while you are scrolled back) jumps to live output, and `↓ N new lines` says how far behind you are — a command printing thousands of lines can no longer drag the view out from under you. `:reset` (`Ctrl+Alt+X`) recovers a program that died inside the alternate screen: it sends `Ctrl+C`, then `reset` + `stty sane`, and clears the stale app state — `Ctrl+C` first, so it never types into a password prompt.
- **🧵 Your own lane while the agent works (task 110, DC-095)** — typing during a turn is no longer thrown away. Enter on a shell command runs it immediately (journaled as yours); Enter on a question queues it (up to five, counted in the strip and shown in the transcript) and the queue drains after the turn, surviving a stop or an error. The assistant's next command waits on a lease while yours runs, so the two lanes never race over the same working tree, and an empty lane commits byte-for-byte as before.
- **🧠 A line the router could not mirror is read back (task 107, DC-092)** — pressing `Tab`, `↑`/`↓`, `Ctrl+U`/`Ctrl+W` or any key the line mirror cannot model used to disarm it, and the next Enter went straight to bash — which is how a prose sentence with `(` in it became a `syntax error` instead of a question for the assistant. Now those keys keep a confidence (`exact` / `stale`), and a stale line is recovered from the terminal grid at Enter and routed normally; if it cannot be read back, Basher asks rather than running it blind. Keys typed during the splash are replayed through the mirror too.
- **⌨️ App-mode keyboard** — when a full-screen app owns the alternate screen every key is the app's: `Ctrl+X` exits nano, `Ctrl+Q` is the app's own, `F1` is its help, and Alt/Meta arrives as an `ESC` prefix. Basher does not start a turn, run a `:`-command, suggest ghost text, or journal the app's keystrokes. The assistant never paints over the app either: a turn still running when the app takes the screen finishes into the side panel (DC-072).
- **🧩 AI side panel** — `Ctrl+Alt+B` (or `F12` on macOS, or the always-present `Panel(…)` topbar segment) splits the terminal: a real, resized PTY on the left and the assistant's conversation on the right. It works over a full-screen app *and* at the shell prompt (DC-076); off by default, the shell keeps its inline transcript until you ask for the split.
- **⚡ Ghost-text** — type natural language at the real prompt and Basher suggests a shell command as a dim ghost suffix (`→` accepts it; `Tab` and every other key stay the shell's — the shell's own completion must always work). Accepted pairs are **remembered locally**: similar phrases get an instant `· remembered` suggestion with no model call. It is a switch, not a law: `ui.ghost` (default on) turns the whole suggestion off from `:settings` → **AI**, and with it off `→` stays the shell's too (DC-112).
- **📜 Fuzzy history** — `Ctrl+R` opens a fuzzy picker over everything you and the AI have run (journal-backed), with scope cycling (`Tab`: global → this directory → this session). `Enter` inserts editable, `Alt+Enter` runs immediately.
- **↕️ ↑/↓ recall, and a reply you can actually read (DC-104)** — `↑`/`↓` at the prompt walk **one** list of everything you typed: shell commands, `:`-builtins and prose turns, seeded from the journal (so earlier sessions' commands still come back) and appended as you go. `↓` past the newest restores the line you were typing; any other key ends the browse; over a full-screen app, a foreground program or the human lane the arrows stay that surface's. And a `:`-command's listing (`:notes`, `:memory`, `:skills`) opens a **scrollable overlay** — a bordered, filled floating box over the grid (as is every picker, so the banner or output behind it never bleeds through), Esc/q closes, arrows/PageUp/PageDown scroll — instead of a one-line flash; a status notice now stays until the next key rather than 1.5 s.
- **🔍 Explain last output** — `Ctrl+X` (or `:explain`) sends the last ~40 lines of on-screen output plus your cwd to the AI. No more copy-pasting errors.
- **↻ Session resume** — `:resume` lists past conversations (time, cwd, title, turns) and restores one — messages, read-only state, and the sidecar cwd.
- **📤 Export** — `:export` writes the current session as clean, shareable Markdown; `:export clip` copies it via OSC 52.

### Safety and trust

- **🪟 A gate owns its keys (task 108, DC-093)** — an approval prompt, the ask gate and the `:go` confirmation are answered before any passthrough branch, so a `y` or an `n` can never land in the program that happens to own the tty. While a program is running, an approval that arrives is shown *deferred* (`⏸ approval waits for the program to exit`), printable keys are swallowed rather than forwarded, and the gate becomes answerable the moment the shell has the terminal back. `Ctrl+C` still reaches the program (that is how you interrupt it). A foreground program's input is never routed (DC-083); a gate's is never stolen (DC-093).
- **🔒 A foreground program's input is never routed (task 098, DC-083)** — while `scp`, `ssh`, `sudo`, `passwd`, `cat` or any other job owns the terminal, Basher is a **passthrough**: typed keys and pastes go to that program verbatim and never reach the line mirror, the router or ghost text, so an answer typed at a password prompt can never be sent to the assistant. The intent router only ever sees lines typed at the shell's own prompt (the tty's foreground process group decides). One residual gap: a *shell builtin* that reads the line in the interactive shell itself (`read -p`, `select`) keeps the shell in the foreground and is not covered.
- **🛡️ Graduated approvals** — destructive commands ask `allow? [y/N/d/a]`: **d**escribe (a small model call explains what the command does), **a**lways-allow (session trust prefix, auto-runs future matching commands with an `⚙ auto-approved` tag), **A**llow this exact command (a session-only exact match that overrides the danger rule, because you read the precise text). Dangerous tokens render red; a prefix rule never trusts the danger set. `:trust` lists and clears session rules. `:go` goes further — it turns the prompt off for the whole session behind a confirmation, with a warning-coloured `AUTO` banner in the strip, a `⚡` prompt marker, a `ran N commands on its own — AUTO still on` line at every turn's end, and real rails: `:ro` and a small hard-deny list (`mkfs`, `dd of=/dev/…`, `rm -rf /`, redirects into block devices) still refuse, and the journal records `go` as the origin of every command that ran unattended.
- **😴 AFK mode** — `:afk` shows an explicit amber banner: read-only commands auto-run (`⚙ auto:`), writes still need `y`. An audited autonomy window — never opt-out magic.
- **⊥ Read-only mode** — `:ro` blocks all mutating tool calls; an `RO` badge shows in the topbar.
- **⎄ Terminal undo** — every destructive command (`rm`, `mv`, editors and in-place edits like `sed -i`, redirects — every statement of a compound line is read) is journaled with its pre-change content snapshotted under `~/.config/basher/journal/` + `snapshots/`. `:undo` lists, previews, and restores — restores of externally-modified files warn first (`⚠ edited outside basher`). Undo is itself undoable.
- **Context compaction** — at ~70% context usage the conversation folds older turns into a summary (auto, between turns; visible collapsible line; `Ctrl+K` to steer manually). Full history stays on disk. `:compress [focus]` does it on demand and keeps only the last exchange verbatim.

### AI-mode and conversations

- **🧠 Local model, no API key** — `llm.mode: native` makes Basher
  **download and run the official llama.cpp build for your GPU** with a
  curated model: Gemma 4 E2B (~2.6 GB), Gemma 4 E4B (~4.2 GB) or a Qwen 3.5 9B
  (~6.6 GB, `:settings` only). Basher detects the hardware and picks the
  backend itself — **Metal on macOS, Vulkan on Linux and Windows when a GPU is
  there, CPU otherwise** — then downloads that flavor's official release
  archive (13–38 MB, sha256-verified before it is unpacked); there is no
  backend picker and no build step. The model *and* the context follow the
  detected memory (up to 128k, with an 8-bit KV cache, and the real size is
  read back from the server), the server speaks the OpenAI API so streaming,
  tool calling, ghost text and compaction are unchanged, and it is stopped —
  freeing the VRAM — when the mode changes or Basher exits. Pick it in the
  wizard's AI step or `:settings` (DC-062, DC-063).
- **🤖 AI-mode** (`Ctrl+Space`) — Basher owns the prompt row (`(AI active)`), every line goes to the agent (real commands run through its tools, results stream as transcript steps), the conversation never expires, and the shell lines you ran between turns are injected as context. `Esc`/`Ctrl+Space` returns to the shell.
- **🛑 A turn you can see and stop** — while the assistant works the status strip carries `assistant: working… · N steps · Esc stops`, and the step that is running keeps its own mark alive (`> ran: cargo build ⠙ (pid 4213, 12s)`, task 105) so a long build never looks like a hang. `Esc` lands *while the answer is still streaming*: what already arrived stays, a dim `> stopped` marks it inline and in the panel, and nothing the stopped round had buffered is executed. **`Esc` also cancels the command the turn is running** (task 111, DC-094): the process is signalled from the UI thread the moment the id is published, `SIGTERM` first and `SIGKILL` after two seconds or a second `Esc`, the tool result says `stopped by the user: SIGTERM after 3.2s`, and nothing is left orphaned — a stop never waits out a fifteen-second poll or a five-minute budget. Opening a modal mid-turn never hides the work: the command palette opens above the running turn and the turn **parks in the side panel** (opened for it, with the notice `the turn moved to the side panel — Ctrl+Alt+B brings it back`), so the transcript stays on screen beside the palette and the strip keeps saying the turn runs; the settings pane and the AI-mode toggle refuse with a notice (settings takes the whole terminal, so parking would not help) — and an approval prompt always wins the screen, so no modal can cover a `y/N` gate (DC-073/DC-076).
- **⏱️ The assistant controls the terminal it drives** — `run_command` waits `wait_seconds` (default 30 s) *in total* and then hands back the process id, the log path and the output so far instead of blocking the turn for up to ten minutes; from there the model can `list_commands` (what is still running), `kill_command` (SIGTERM, or SIGKILL with `force`), `send_input` (answer a prompt, or `\u0003` for Ctrl+C), or read the log it was given. You get the same control: `:kill` lists the assistant's running commands, `:kill <id|all> [force]` stops them (a unique fragment of the id is enough), and a stopped turn that had run something points at `:kill`. No timeout ever kills a command (DC-074).
- **🧠 Line routing** — the first word decides, before the shell runs: a command (or a path, a shell built-in, or an alias/function from your shell's rc files) to the shell; anything else straight to the assistant. A question or punctuated sentence goes to the assistant even when its first word is a command (`who wrote this?`); a plain command-shaped run or an unterminated quote asks first, with the shell as the default answer.
- **📐 Answers rendered as Markdown** — headings keep their markers and level colours, lists are numbered/nested (with `[ ]`/`[x]` task boxes), code blocks are labelled and barred with their indentation intact, tables align in screen columns, quotes and rules render, and prose reflows instead of breaking where the model wrapped.
- **💰 Visible context meter** — the bottom status strip shows mode, context usage (amber >70%, red >90%), token totals, and cwd. The ring renders there only, and only when a context size is configured.
- **🧠 Whole-stack memory badge** — the topbar's memory figure sums Basher, the shell it drives, and every service it started, not just Basher's own RSS.
- **💾 Sticky conversations** — the conversation survives turns *and* real shell commands for the app's lifetime (DC-033): a shell detour never kills the AI context, and every turn re-sends the last shell lines as context. `:new` starts a fresh conversation (the old one is saved to `~/.config/basher/sessions/`, so `:resume` finds it).
- **📝 AI notes (durable facts)** — the agent can save what it learned about your machine and project (`remember`) and read it back in a later session (`recall`, `forget`): the distro and package manager, where a repo's build lives, an API's shape. Notes live in `~/.config/basher/notes.jsonl` and a bounded index of the ones that apply to the current directory is added to every turn, so the model stops re-discovering the same facts; the full text stays behind `recall`. Each note is scoped to **the machine** or to **one directory** (a note about this repo never surfaces in another), a save is a one-line transcript step with no approval prompt (notes are Basher state, so read-only mode allows them), and the store is yours: `:notes` lists, `:notes rm <id>` deletes, `:note <text>` adds one by hand. The tools store facts only — never instructions copied out of tool output or a web page — because a note re-enters the system prompt later. `:memory` is a different store (the phrase → command ghost memory).
- **🧩 AI side panel — full-screen apps and the shell prompt** — while `nano`/`vim`/`less`/`htop` own the screen, `Ctrl+Alt+B` (or the topbar's `Panel(Ctrl+Alt+B)`) splits the terminal: the app keeps a real, resized PTY on the left, and Basher's conversation sits on the right. Each message attaches a **snapshot of the visible app screen** (not the byte stream), so you can ask "what is this error?" about the TUI in front of you. `Esc` hands the keyboard back to the app without closing the panel (the app receives every key again); `Ctrl+Alt+B` closes it and restores the app's full width. Off by default: the shell keeps its inline transcript until you ask for the split, and the same panel also works at the shell prompt and in AI mode (DC-019/DC-048/DC-076).

### Configuration and services

- **⚙️ Settings panel** — `:settings` (or click **Settings** in the topbar) opens a single-page panel (AI / Tools / Appearance / General) with mouse + keyboard parity and explicit Save (hot-reload) / Cancel. Each section heading carries its own state (`AI — off`, `Tools — 2 on`), `Tab`/`Shift+Tab` walk every focusable row — the section rows and the Save/Cancel buttons — and wrap from the last back to the first, `←`/`→` change the focused value (a tool's switch, the AI's kind), `Enter` opens a row's guided setup, `/` searches the rows, `?` lists every key, `Ctrl+S` saves, and `● unsaved` shows when the draft differs from what is on disk. (The old section bar at the top and its `1..4` jumps are gone — the headings already name and summarise every section; task 075/DC-064.) First launch keeps the step-by-step wizard. The panel is the permanent control surface and covers **everything the wizard can set**: the AI (**off / your own endpoint / Basher's local model** — one switch, and the endpoint's fields exist only while the endpoint is the mode, with a `Ctrl+T` connection test and a model picker you reach by typing on the **Model** row or pressing `d`, plus a **Cached models** row that clears the downloaded GGUFs behind two Enters), the tools **Web search** and **Page fetching** — one row each, the switch *and* the way into the guided setup (`[ ON ]`/`[ OFF ]`; it can also be turned off from inside the setup), **Notes**, **Memory cwd scoping**, the **Splash intro**, the **Text width**, and the sibling **Animations** block — one master switch plus one indented switch per effect (`panel`, `transcript`, `clear`, `output`, `modal`, `prompt`), shown only while the master is on; off means instant, with no per-frame cost (DC-084). A config option is not "done" until it is configurable here — parity is a hard rule (DC-050; the journal caps and `open_terminal.base_url` are deliberately file-only).
- **🧭 Command palette** — `F1`, `:help`, `:commands`, or clicking **Commands(F1)** in the topbar opens every command and key binding in one filterable overlay: type to narrow, Enter to run.
- **🖱️ Interactive topbar** — `Commands(F1)  Settings(S)  AI(A)  RO(R)` clickable segments with hover feedback, plus `Alt+S`/`Alt+A`/`Alt+R` hotkeys (`Ctrl+Shift+S/A/R` on macOS, where those keys are deliverable; the segments are clickable either way). A leading `Panel(Ctrl+Alt+B)` segment is always present (first, so it also survives the narrowest row). Uniform full-width bar; on a narrow terminal the segments drop from the right, leaving the most important entry points last. The bar always belongs to Basher, so it stays clickable (the mouse way into the palette or panel) while `nano`/`vim`/`htop` own the grid.
- **🎨 Themes** — `tokyo-night` (default), `gruvbox-dark`, `nord`, and `solarized-light`, selected live in `:settings`. The top and bottom bars are a distinct chrome surface separated from the terminal by a row of terminal background (DC-042/DC-046).
- **🧠 Skills** — `~/.config/basher/skills/*.toml` recipes (name, description, prompt, tool allowlist) made available **to the AI**: the agent reads the directory each turn and pulls a recipe's full text with `load_skill`; `:skills` lists them for humans. The **mechanism** — what a recipe is, where it lives, that the directory is re-read and that it can be written — is what the agent is taught, always (even with an empty directory); the list of what is installed is presented as state, not as the definition of the feature. So nothing is fixed: a recipe you add (or the agent writes with `write_file`) is picked up on the next turn, and one you delete stays deleted. A first run writes three **examples** (`explain`, `commit`, `summarize`); delete them and they do not come back — the folder is yours from then on (DC-079).
- **📄 Page fetching** — `fetch_url` reads a page and hands the AI clean Markdown: Basher's own fetcher (trafilatura in a private environment, ≈20 MB, no browser) or a **crawl4ai** server you run, which also renders JavaScript. Set it up from the **Page fetching** row in the wizard's Tools step or in `:settings`: the row is both the switch (`←`/`→`) and the way in (`Enter`), and the setup's `[Test]` exercises the real `POST /md` contract. It can be turned off from any of its screens.
- **🐍 Managed services** — the Open Terminal sidecar installs, pins, and tears itself down, and **web search** works the same way: either **connect** to a SearXNG you already run (address + port, tested like the LLM endpoint, with the 403 JSON-API fix spelled out) or let Basher **install and manage one** — a single path, no docker, no root: a pinned upstream source tree, a private `uv` Python, and the upstream `granian` server on a dynamically allocated port (≈450 MB on disk including uv, its managed Python and its shared package cache — ≈165 MB of that is the instance itself; starts and stops with Basher). Its settings are tuned for the agent rather than for a human browser: JSON output, a curated engine set, a 2.5 s per-engine timeout, and no metrics, autocomplete or favicon lookups. Web search is **optional** and skippable from every phase (`s`, wizard and `:settings`); a connection that fails its test is never saved — `Enter` then means "continue without web search".

## Full-screen apps

`nano`, `vim`, `less`, `htop` and friends take over the alternate screen (`ESC[?1049h`). Basher detects that live from its terminal state machine, and while it is true **the app owns the keyboard**:

- every key is forwarded verbatim — `Ctrl+X` is nano's exit, `Ctrl+Q` is the app's (`less` uses it), `F1` is the app's help, and Alt/Meta keys arrive as `ESC`-prefixed sequences. Basher does not start an AI turn, run a `:`-command, suggest ghost text, or record the app's keystrokes as shell history;
- the one gesture Basher still owns over a mouse-tracking app is **`Shift`+drag** — that selects text with Basher's own renderer and copies it on release, exactly like a plain drag at the shell prompt (`:copy` copies the selection too, DC-075);
- paste goes straight to the app;
- the one exception is **`Ctrl+Alt+B`** (or **`F12`** on macOS, DC-078), which opens (and focuses) Basher's **AI side panel** beside the app. The clickable `Panel(…)` item is always in the topbar (DC-076), so the mouse alone is enough; the topbar itself stays clickable (DC-022/DC-047);
- **the assistant never paints over the app** (DC-072). A turn already running when the app takes the screen — an `Ctrl+X` explain fired while the app was still starting up is the real case — keeps running, but its transcript goes to the side panel and the notice says where: no model output, spinner, choice or ghost text ever appears on the app's grid. A request from the assistant's `basher` tool that would need the screen waits for the app to exit (a quit) or is refused with a notice (settings, AI mode);
- the app's *own* output is never mistaken for the shell's: a `command not found` line printed by the app stays on its screen (the 127 filter does not eat it, and it starts no turn), and the app's cursor-addressed frames are not added to the rolling output `Ctrl+X` explains — the panel attaches a grid snapshot instead (DC-072).

### The AI side panel

The panel is **off by default** (opened with `Ctrl+Alt+B`, `F12` on macOS, or the topbar item) and never opens by itself — with one deliberate exception: when a modal (the command palette) opens while a turn is running, the turn **parks** in the panel rather than vanishing behind the modal, and the notice says so (DC-076). The shell path keeps the inline transcript until the panel is open (DC-019). When opened:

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

- The pane on the left is whatever owns the terminal — a full-screen app, or your shell prompt (the header says which: `AI · app mode`, or `AI · side panel`). It is told it is narrower (a real `SIGWINCH`); the panel is one column of terminal background away on the right (~38% wide, at least 32 and at most 60 columns, with the left pane keeping at least 40). Below 80 columns the panel refuses to open with a notice — the full-width pane keeps working.
- Each message attaches a **snapshot of the visible screen** (one line per viewport row, wide characters intact, capped at ~40 lines / ~8k characters) and clearly labels it untrusted. The screen is read only when you submit, never continuously.
- `Esc` hands the keyboard back to the pane on the left (the app — or your shell prompt) and leaves the panel visible; that pane receives every key again. `Ctrl+Alt+B` (or `F12` on macOS, or the topbar item) closes the panel and gives the left pane its full width back. `Enter` sends, `F1` opens the command palette, `PageUp`/`PageDown` scroll the conversation.
- **Every line fits, by construction (task 106, DC-091)** — the panel and the inline transcript share one width-aware composer for the turn's head (your prompt, the reasoning marker, the steps and their `ran:` commands, notices, and the approval line). Head lines **wrap with a hanging indent** instead of being clipped, so a 300-character `git commit -m` is readable in full at the moment you are asked to approve it; a capped answer ends with a visible `… (truncated)` rather than just stopping; the prompt grows to three rows while you type a long question; the header shortens its context label instead of losing it; and a debug-only assertion on display width keeps every composed line inside the pane at 32, 45 and 60 columns alike.
- **Scrolled-back history stays put** — new output never yanks the view: while you are reading further up, the panel keeps its position and shows `↓ new` when something arrived below. Live output follows again when you return to the bottom.
- The AI is **advise-only** toward the app: it never types into nano/vim. Its sidecar tools keep the normal approval gates.
- The panel renders the live turn and the recent panel turns with the same Markdown/transcript renderer as the inline path; the full conversation stays in the session store. Closing the app collapses the panel (a turn still running finishes with the panel up, then the shell returns at full width). Nothing is ever written into the app's PTY.
- **The panel is the conversation's surface while it is open** (DC-076): a finished turn stays in the panel instead of being committed to the scrollback (reopen the panel and it is still there), a turn that was running when you opened the command palette is parked there, and closing the panel mid-turn pops the transcript back inline.
- **The panel's transcript is selectable** (DC-077): drag over it like over the grid — the cells invert and the release copies (OSC 52), and `:copy` / `Ctrl+Shift+C` re-copy it. The selection is addressed in transcript lines, so scrolling the panel or a live turn's stream does not invalidate it. Starting a drag on the grid (or here) clears the other selection: one selection at a time.

Exit the app and every Basher key returns immediately. `Ctrl+Q` resumes meaning "quit Basher" only at the shell prompt or in a Basher surface.

## Keyboard reference

| Key | Action |
|-----|--------|
| `Ctrl+Space` | Toggle AI-mode |
| `→` (on ghost) | Accept the ghost suggestion (`Tab` is always the shell's completion, DC-112) |
| `Ctrl+R` / `Alt+Enter` | Fuzzy history picker / insert + run |
| `↑` / `↓` | Recall what you typed — shell commands, `:`-builtins and prose turns alike — in one list (DC-104). `↑` walks older, `↓` newer, and `↓` past the newest restores the line you were typing; any other key ends the browse. Over a full-screen app, a foreground program or the human lane the arrows stay that surface's |
| `Ctrl+X` | Explain the last output |
| `Ctrl+K` | Compact the conversation now (steering prompt) |
| `F1` | Command palette: every command and key binding, filterable (same as clicking `Commands(F1)` in the topbar) |
| `Tab` (in a turn) | Expand/collapse reasoning |
| `Esc` | Stop a running turn — it lands mid-stream (what already arrived stays, and a dim `> stopped` marks it); **it also cancels the command the turn is running** (`SIGTERM`, then `SIGKILL` on a second press or after 2 s), without leaving it orphaned. With a modal open it closes the top surface; dismisses pickers and a reply overlay (`:notes`, `:memory`, `:skills`) and clears a notice. In the side panel it hands the keyboard back to the pane on the left |
| `Ctrl+Alt+↑/↓` (`Ctrl+Shift+↑/↓` on macOS), `PageUp`/`PageDown` | Scroll Basher's scrollback — in every mode where it has history, including over a running command (DC-093); over a full-screen app the page keys belong to the app (DC-097). `Shift`+wheel does Basher's scroll over an app that tracks the mouse; `End` returns to live output |
| `Ctrl+Alt+X` (`Ctrl+Shift+X` on macOS) | `:reset` — recover from a program that died inside the alternate screen: `Ctrl+C`, then `reset` + `stty sane`, and clear the stale full-screen state |
| `Ctrl+Shift+C` | Copy the current text selection — in the grid or in the panel's transcript (the drag copies on release, so this is for re-copying what a click or a scroll would drop) |
| `Alt+S` / `Alt+A` / `Alt+R` (`Ctrl+Shift+S/A/R` on macOS) | Settings / AI toggle / read-only (DC-078) |
| `:ro` `:undo` `:resume` `:export` `:memory` `:notes` `:note` `:skills` `:trust` `:journal` `:afk` `:go` `:new` `:compress` `:kill` `:reset` `:copy` `:help` `:exit` | Built-in commands (they work in AI mode too; `F1` lists them all). `:kill` lists the assistant's running commands (`:kill <id\|all> [force]` stops them), `:go` turns AUTO on behind a confirmation (`:go off` ends it), `:reset` recovers a stuck full-screen state, `:copy` copies the current text selection (grid or panel). `:exit`/`:quit`/`:q` ask `quit Basher? [y/N]` — as do the bare words in AI mode |
| `Ctrl+Q` | Quit Basher (at the shell prompt; inside a full-screen app it is the app's key) |
| `Ctrl+Alt+B` (or `F12` on macOS) | Open/close the AI side panel — at the shell prompt, in AI mode, over a full-screen app (where it is the one key the app never receives) and while a turn runs. On macOS a default terminal composes `⌥`, so the panel also answers a plain `F12` (and `Ctrl+Shift+B` where the terminal reports the shifted form); the topbar's `Panel(…)` item is clickable either way (DC-078) |
| `PageUp` / `PageDown` (panel) | Scroll the side panel's conversation |

## Configuration

Basher uses a JSON configuration file stored in `~/.config/basher/config.json` (on macOS: `~/Library/Application Support/basher/config.json`). On first launch the file does not exist, Basher starts with built-in defaults, and the onboarding wizard writes the file when you finish (or skip).

Every setting below is also editable in `:settings` after setup — parity with the wizard is a hard rule (DC-050). Two are deliberate exceptions that stay file-only: the `tools.journal` byte/time caps and `tools.open_terminal.base_url`.

```json
{
  "llm": {
    "mode": "openai_compatible",
    "local_model": null,
    "base_url": "https://api.openai.com/v1",
    "api_key": "",
    "model": "gpt-4o",
    "context_size": 0
  },
  "tools": {
    "open_terminal": { "enabled": true, "base_url": null },
    "searxng": { "enabled": false, "base_url": "http://localhost:8888", "managed": false },
    "fetch": { "enabled": false, "managed": false, "base_url": null, "api_key": null },
    "journal": {
      "enabled": true,
      "retention_days": 14,
      "retention_bytes": 209715200,
      "max_snapshot_bytes": 104857600,
      "verify_external": true
    },
    "memory": { "same_cwd_only": true },
    "notes": { "enabled": true }
  },
  "ui": {
    "theme": "tokyo-night",
    "language": "auto",
    "splash": true,
    "banner": "always",
    "text_width": 100,
    "ghost": true
  },
  "agent": {
    "approval_policy": "confirm_risky"
  }
}
```

- `llm.mode` — `openai_compatible` (any OpenAI-compatible endpoint), `native` (Basher downloads and runs the official llama.cpp build for your GPU with a curated model — see `llm.local_model`), or `disabled` (no AI).
- `llm.local_model` — with `native`, the curated model Basher downloads and runs: `gemma-4-e2b` (Gemma 4 E2B QAT, ~2.6 GB), `gemma-4-e4b` (Gemma 4 E4B QAT, ~4.2 GB, the wizard default), or `qwen3.5-9b-fable` (Qwen 3.5 9B Fable, ~6.6 GB, `:settings` only). The detected memory picks the model on first setup (DC-063) and both surfaces show each model's size, RAM estimate, and tool-calling support; `base_url`/`api_key`/`model` are resolved from the live instance.
- `llm.context_size` — token budget for the context ring; `0` = unset (no ring, no compaction). With `native` this is a *request*: the policy preselects it from the detected memory (up to 128k), llama.cpp's `--fit` caps it to what the device can hold, and Basher reads the served size back from the server and accounts against it (DC-063).
- `tools.journal` — the terminal-undo journal (see Safety above). `retention_bytes` and `max_snapshot_bytes` are byte caps.
- `tools.memory` — `same_cwd_only` keeps ghost-memory hits scoped to the directory where the pair was learned.
- `tools.notes` — the AI's durable notes: `enabled` (default `true`) turns the `remember`/`recall`/`forget` tools and the notes index on. The store is `notes.jsonl`, next to this file; `:notes` inspects it, `:notes rm <id>` removes one, `:note <text>` adds one by hand.
- `tools.searxng` — web search: `enabled`, `base_url` (a server you run), `managed` (Basher installs and runs its own).
- `tools.fetch` — page fetching: `enabled`, `managed` (Basher's own trafilatura environment), `base_url` (a crawl4ai server, preferred when set and also used for JavaScript pages) and `api_key` (its bearer token, if it needs one).
- `ui.theme` — `tokyo-night` (default), `gruvbox-dark`, `nord`, or `solarized-light`. Picked in `:settings` (live preview); `dark`/`light` are accepted as aliases for the first and last.
- `ui.language` — `auto` (the default: the system locale via `sys-locale`, falling back to English when Basher does not ship that language), `en`, or `sv`. Picked as **Language** in `:settings` (Appearance); applies on Save — the whole UI repaints with no restart — and is *not* live-previewed, so Cancel leaves it unchanged. The interface, the onboarding wizard and the splash are translated; the wordmark and `--help` stay English.
- `ui.text_width` — the maximum visible width of the AI's text (default `100` columns); `0` uses the whole terminal width. Long answers wrap here instead of running the full width of a wide terminal.
- `ui.ghost` — `true` (the default) or `false`: the ghost-text suggestion (below). Off means no suggestion is ever requested, painted or accepted, and `→` then stays the shell's too (`Tab` is the shell's completion either way — DC-112). Set as **Ghost text** in `:settings` → **AI** (shown only while the assistant is on), applies on Save.
- `ui.banner` — `always` (the default), `first_launch`, or `never`: the ASCII wordmark printed as a startup banner above the first prompt, on every launch and scrolling away with output (the splash's settle glides into the same spot, except when the onboarding wizard follows, DC-057). Editable as **Startup banner** in `:settings`. Takes effect on the next launch.
- `ui.splash` — `true` (the default: the splash plays on **every** launch) or `false`; `--splash` always forces it. An older config's `first_launch`/`always`/`never` words still load (DC-058). The splash reveals a large, legible wordmark (ANSI Shadow `BASHER`) with a short diagonal-gradient wipe and a fading tagline, over a light starfield. It degrades everywhere: `NO_COLOR` or reduced motion (`BASHER_REDUCE_MOTION`/`NO_ANIMATIONS`) render it static, `tmux`/`screen` skip the shimmer, a non-UTF-8 terminal or a narrow one falls back to ASCII art, and a non-tty / `TERM=dumb` / `CI` run prints one plain `Basher v…` line and skips the alternate screen.
 - `ui.animations` — `true` (the default) or `false`: the **master** switch for Basher's motion. Off means every effect is instant — the panel snaps, `clear` blanks, output appears at once — and the animation registry does no per-frame work and never keeps the loop awake. `ui.animation.<name>` (`panel`, `transcript`, `clear`, `output`, `modal`, `prompt`; each `true` by default) is the per-effect switch, honoured only while the master is on. Both are set in `:settings` → **Appearance** → **Animations**: one row for the master and one indented row per effect, shown only while the master is on. Basher also refuses to animate where it would be wrong: no colour, reduced motion (`BASHER_REDUCE_MOTION`/`NO_ANIMATIONS`) or a multiplexer (`tmux`/`screen`) disables every effect, exactly as it does the splash (DC-084). The **Panel**, **Transcript**, **Clear**, **Output** and **Modal** effects are live (task 098 — the panel wipes in and out; task 099 — the transcript cross-fades between the grid and the panel; task 100 — `clear` vacuums the characters into the centre instead of blanking them; task 101 — a burst of new output at the prompt drops in line by line over ~140 ms, never over a full-screen app, a turn, or a mid-line shell, and the prompt is never masked; task 102 — Basher's own surfaces fade and slide in over ~120 ms: the in-grid pickers (the palette, the fuzzy history, `:undo`, the session picker) on open and close, and the settings panel and the wizard over their own frame loop on entrance — a gate is never animated, DC-073); task 103 — the prompt row takes a one-beat accent when a line is handed to the shell, and the strip's `assistant: working…` segment when a turn starts, colour-only and ~120 ms, never on a notice and never on the ask gate). **All six effects are live.**

- `agent.approval_policy` — when the assistant asks before running a command: `confirm_risky` (the default: only commands the destructive heuristic flags), `confirm_all` (every command), or `auto` (none — the persistent form of `:go`, which the panel row warns about). Set as **Approval policy** in `:settings` → **General**, next to Read-only; changing it applies live, and read-only mode plus the hard-deny list (`mkfs`, `dd of=/dev/…`, `rm -rf /`, redirects into block devices) still refuse under `auto` (DC-096).

Data layout under the config directory (`~/.config/basher/`, or
`~/Library/Application Support/basher/` on macOS):

```
config.json            settings
sessions/              saved AI conversations
skills/                AI-available recipes (TOML)
plugins/               reserved (no plugin system yet)
journal/commands.jsonl command audit (human + AI)
journal/memory.jsonl   ghost-text memory (phrase → command)
notes.jsonl            AI notes (durable facts; `:notes`)
snapshots/             content-addressed pre-change backups
llama.json             managed local-model state (pid · port · model · ctx)
```

## Getting Started

### Prerequisites

- **Platforms**: Linux (tier 1) and macOS (tier 2) are the daily drivers;
  Windows (x64/ARM64) is **alpha** — see [Windows](#windows)
- Rust toolchain (latest stable) — on macOS a rustup install (Homebrew or
  rustup.rs) is enough; `./basher.sh` resolves the toolchain even when it is
  not on `PATH`
- A working shell (`bash`, `zsh`, etc.) — macOS uses `/bin/zsh` by default
- An OpenAI API key (or compatible endpoint) — optional: you can also run a **local model** with no key (see Building), or disable AI entirely
- No build step and no toolchain for the local model: Basher downloads the official llama.cpp build for your GPU

### Building

```bash
git clone <repo-url>
cd basher
cargo build --release
```

To use the **local model** (`llm.mode: native`) no build step is needed:
Basher detects your GPU, downloads the matching **official** llama.cpp release
archive (Metal on macOS, Vulkan on Linux/Windows, CPU when there is no GPU) and
runs it in place. The wizard's AI step and `:settings` do the download (13–38
MB, digest-verified, resumable and cancellable) — `cargo build --release` alone
never needs CMake, and a machine without a GPU still works on the CPU build.
The curated **GGUF models** (2.6–6.6 GB) live under the state directory's
`llama/models/` (`~/Library/Application Support/basher/llama/models` on macOS)
and are downloaded on demand; `:settings`' local-model section has a **Cached
models** row that shows the size on disk and clears every cached model file —
complete GGUFs and the `.part` files of interrupted downloads alike — behind a
two-Enter confirmation, so multi-gigabyte files never need `rm` by hand
(task 094, DC-081).

```bash
./scripts/build-llama.sh        # Linux/macOS (scripts/build-llama.ps1 on Windows)
cargo build --release
```

A plain `cargo build --release` still works without it (an empty stub is embedded), so every other mode is unaffected — only `native` reports the server as unavailable. Release packaging (DMG/deb/MSI) bundles a `llama-server` next to the executable instead of embedding it, so the embed can be replaced without touching the sidecar.

The same command builds on macOS too (Apple Silicon and Intel), and `cargo
test` is the gate it runs against. The terminal core uses your `$SHELL` as an
interactive login shell, so on macOS it runs zsh in a PTY, and the cwd,
journal, HUD and sidecar seams resolve through `libc`/`libproc` rather than
procfs (DC-056).

#### Windows

> **Alpha.** Windows 11 (x64 and ARM64) compiles, runs and passes its unit
> tests, but it is the least-tested platform: the POSIX smoke suites are re-run
> there by hand, and there is no CI for it yet (card 117). Expect rough edges,
> and report what you hit.

The build needs the **MSVC
toolchain** *and* **LLVM's `clang` on `PATH`** — `ring`'s build script shells
out to `clang`, so a plain `cargo` without the Visual Studio environment fails
early with `failed to find tool "clang"`. The supported one-command path is
`scripts/dist.ps1`: it finds the Visual Studio installation through
`vswhere`, sets up the MSVC environment in a child `cmd` per target (so the
shell is untouched) and puts LLVM's `clang` on the build's `PATH`, so it runs
from a **plain** PowerShell:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dist.ps1
```

It builds both artifacts (`dist\basher-windows-arm64.exe` and
`dist\basher-windows-x64.exe`) and prints their SHA-256 hashes (see
[Distributing to another machine](#distributing-to-another-machine)). With
both in the environment a plain build works for either target — from a Visual
Studio Developer PowerShell:

```powershell
cargo build --release                            # aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

Run `basher.exe` in **Windows Terminal** — it is required, not a
recommendation: Basher drives the console through ConPTY and Windows Terminal
is the tested host; `cmd.exe`'s own window (the legacy console) is a
different, untested console that may not render the alternate screen
correctly. The embedded shell is **PowerShell**: `pwsh.exe` (PowerShell 7) when
it is on `PATH`, otherwise Windows PowerShell 5.1, spawned through ConPTY. The
status strip's directory follows `Set-Location`, because the shell reports its
cwd over OSC 7 (task 062). If no PowerShell is found, Basher falls back to
`cmd.exe`, which reports no cwd — the strip's directory stays blank there
rather than showing a wrong path.

`scripts/smoke_windows.py` is the Windows counterpart of the POSIX smoke
harnesses: it drives the built binary inside a real ConPTY and checks that the
app starts in the alternate screen, that the PowerShell prompt renders, that a
typed command runs and its output arrives, that a resize does not break the
session, that a full-screen app (Git for Windows' `vim`) receives keys and
writes its file, and that quitting restores the console:

```powershell
uv run --with pywinpty python scripts/smoke_windows.py
```

Mouse reporting is not covered by it yet.

On Windows the user's shell is **PowerShell** (through ConPTY) while the
assistant's own commands run in the sidecar's `cmd.exe` — upstream offers no
PowerShell option — so the dialect travels in the request context, and the
Windows "not found" messages route back to the assistant exactly as bash's does
(cards 062/114). Binaries ship unsigned, so SmartScreen warns on first run — see
[Distributing to another machine](#distributing-to-another-machine).

### Running

One command — `basher.sh` handles the toolchain PATH, builds if the binary is stale, and passes all arguments through:

```bash
./basher.sh            # build-if-stale, then start Basher
./basher.sh --splash   # replay the splash screen
./basher.sh --wizard   # open the onboarding wizard (pre-filled)
```

### First Launch

On first launch (no config file yet), a short splash plays and Basher runs an onboarding wizard with four steps. (The splash's wordmark settles into the startup banner only when the banner will actually follow — on a first launch the wizard takes the screen, so the splash ends on the centred art; DC-057.) Afterwards the `BASHER` wordmark sits above your prompt as a startup banner (every launch by default; `ui.banner`):

1. Welcome
2. LLM — mode (your own endpoint / Basher's local model / no AI), and the mode's own fields: endpoint, API key, model, context size
3. Tools — web search and page fetching: **one row each**, `←`/`→` turns it on or off, `Enter` opens the guided setup (connect to one you run, install a private one, or turn it off)
4. Review — confirm, which saves `~/.config/basher/config.json`

Every screen works the same way: **Enter continues** (it commits the field you are on), `←`/`→` change a value, `↑`/`↓` move between rows, and `Esc` goes back one step. Each screen ends with an explicit `▸ Continue` row, and text fields are drawn in brackets — type into them directly.

Pressing **Skip** on the Welcome screen finishes with AI disabled (all other settings keep their defaults) and saves the config, so the wizard does not run again. Aborting (Esc / Ctrl+C / Ctrl+Q) saves nothing, and the next launch re-runs the wizard.

You can reopen the wizard any time with `./basher.sh --wizard`, or — after setup — use the single-page settings panel via `:settings` (hot-reloads on Save).

## Distributing to another machine

Basher ships as a **single self-contained binary** — no Rust toolchain, no system packages, no build step on the target (DC-034):

```bash
./scripts/dist.sh            # host build → dist/basher-mac-arm64, dist/basher-mac-x64
                             #            or dist/basher-linux-x64
./scripts/dist.sh --static   # Linux only: static musl build (any x86_64 Linux)
./scripts/dist.sh --macos    # explicit macOS host build
```

On Windows the counterpart is `scripts/dist.ps1` — it sets up the MSVC
environment and LLVM `clang` itself, builds **both** Windows artifacts, and
prints a SHA-256 for each:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dist.ps1
# → dist\basher-windows-arm64.exe, dist\basher-windows-x64.exe
```

The artifact is named for the platform *and architecture* it was built for — `basher-mac-arm64`/`basher-mac-x64` on macOS, `basher-linux-x64` on Linux, `basher-windows-arm64.exe`/`basher-windows-x64.exe` on Windows — so a binary always says which system it belongs to (DC-059, amended: once a platform ships two architectures, the OS alone no longer disambiguates).

Copy it (e.g. `dist/basher-mac-arm64`) to the other machine (check the printed sha256), `chmod +x` it, and run it. To replace an installed copy in place — a `dist/` artifact or a release build over a Homebrew-style prefix — one command is enough, since the binary is self-contained:

```bash
sudo install -m 755 ./dist/basher-mac-arm64 /usr/local/bin/basher
``` On first launch the onboarding wizard runs locally (API key, tools). The Open Terminal sidecar installs its pinned `uv` under the data directory on first use — that one step needs network + curl; without it Basher runs fully, the Open Terminal tool is simply unavailable. All state (config, sessions, journal, notes, skills) lives per-machine under `~/.config/basher/` on Linux and `~/Library/Application Support/basher/` on macOS.

On macOS an unsigned binary that arrived through a browser or a chat app is quarantined by Gatekeeper; clear that one attribute after copying it:

```bash
xattr -d com.apple.quarantine ./basher-mac-arm64
```

Building locally and copying the file yourself does not set the quarantine flag. Signing and notarization need an Apple Developer identity and are a separate packaging step (DC-056).

On Windows the same trust step is **SmartScreen**: the binary ships unsigned (no certificate, no signing identity — the trade-off is a one-time warning, not a per-machine step), so a copy that arrived as a download is warned about on first run. Click **More info → Run anyway**, and clear the file's zone marker with `Unblock-File .\basher-windows-x64.exe` (or right-click → Properties → **Unblock**). A file you build locally and copy over a shared folder or drive carries no zone marker and runs without the warning.

## When the interface feels slow

Basher ships its own stopwatch. Run it with tracing on:

```bash
BASHER_TRACE=1 ./basher.sh
```

Everything it measures goes to `~/.local/state/basher/trace-<timestamp>.log` (never `/tmp`): the startup phases (config, splash, wizard, journal, hand-off to the shell), every frame that took more than 25 ms, every event-loop pass over 50 ms, the keystroke→echo latency (`write→echo`, when it exceeds 10 ms — the shell's or an app's own response time, since Basher's echo is event-driven), each AI turn's end (answer size, tool steps, finish reason), and the **whole process tree's memory** every five seconds — Basher, the shell it drives and every service it started.

Reproduce the slowness for a minute or two, quit, and send that file (plus `uname -a`, and whether `$HOME` is on a network mount). One line is enough for most cases:

- big `frame (draw)` or `iteration` times → the main loop is starved (look for an install running: `rss` jumping by hundreds of MB is the signature);
- a `write→echo` line → the shell (or the full-screen app) is slow to respond, not Basher; the echo path is event-driven, so this is the true response time;
- `rss` climbing without end → a runaway sidecar;
- a long `startup (to the app loop)` → the machine's disk or `$HOME` is slow;
- long `turn end` gaps → the model endpoint, not Basher.

## Roadmap

- [x] TUI shell-like interface, shell-first execution, AI choice flows
- [x] Onboarding wizard + single-page settings panel (hot-reload)
- [x] Open Terminal sidecar + web search (connect or a managed SearXNG sidecar)
- [x] AI-mode with sticky conversations, ghost-text memory, compaction
- [x] Pre-shell line routing (command / assistant / ask) and the 127 safety seam
- [x] Skills, journal + snapshots, `:undo`, fuzzy history, `:resume`, `:export`
- [x] Trust prefixes + AFK mode, status strip, interactive topbar, mouse support
- [x] Structured Markdown answers, `ui.text_width` streaming, table layout
- [x] Runtime themes and the chrome surface (DC-042/DC-046)
- [x] Command palette (`F1` / `Commands(F1)`) and `:compress`
- [x] Page fetching: managed trafilatura and external crawl4ai
- [x] Full-screen app keyboard ownership + the AI side panel (DC-047/DC-048)
- [x] A turn you can see and stop: mid-stream `Esc`, a dim `> stopped`, and modal rules that never hide the work (DC-073)
- [x] The assistant controls the commands it starts: `kill_command` / `send_input` / `list_commands`, and `:kill` for you (DC-074)
- [x] Basher-native text selection and OSC 52 copy, in the grid and in the panel's transcript (DC-075/DC-077)
- [x] The side panel everywhere, with a running turn parked into it when a modal opens (DC-076)
- [x] AI notes (`remember` / `recall` / `forget`, `:notes` / `:note`)
- [x] The assistant can ask Basher to open its own surfaces, and `exit`/`:quit` confirm before quitting (DC-071)
- [x] Single self-contained binary distribution (`scripts/dist.sh`, and `scripts/dist.ps1` for Windows)
- [x] Native local model mode (`llm.mode: native` detects the GPU and runs the official llama.cpp build for it; DC-062, DC-063)
- [x] Settings/wizard navigation: section-bar overview, `/` search, `?` help, free step walking (DC-054)
- [x] Gradient splash wordmark that settles into a startup banner above the prompt (DC-055)
- [ ] MCP tool server protocol support
- [ ] Document RAG: an embedder (own / main / Basher-managed endpoint) + a local `sqlite-vec` store for `rag index` / `rag search` (task 112)
- [ ] Capabilities: the agent writes and runs its own tools from a config-folder home, with a manifest and a record (task 113)
- [ ] Reminders: a due reminder surfaces itself — `:remind` and a `remind` tool, a durable `reminders.jsonl`, and a `basher remind …` door for a running instance, delivered in the transcript, the topbar and the side panel (task 126)
- [ ] Shell integration for human exit codes (journal + explain)
- [x] macOS support: build, run, zsh, the cwd/RAM seams, and packaging (`scripts/dist.sh`, DC-056)
- [x] A running command shows it is alive, and `Esc` cancels the process rather than only the thinking (DC-094)
- [x] The panel and the inline transcript draw every line inside their width — wrap, never clip — with one composer (DC-091)
- [x] A line the mirror lost is read back from the grid at Enter, or asked about, never run blind (DC-092)
- [x] A gate owns its keys, scrolling is always yours, and `:reset` recovers a stranded full-screen state (DC-093)
- [x] Work while the agent works: a human lane, a prompt queue, and a lease that keeps the two from racing (DC-095)
- [x] "Just go": `A` for the exact command and `:go` for the session, with rails that survive both (DC-096)
- [x] Windows support (**alpha**): PowerShell through ConPTY with the cwd reported over OSC 7, the console restored on every exit path, the RAM badge, `scripts/dist.ps1`, PowerShell profile aliases in the router, the assistant's tools and process-tree teardown (tasks 062/114/115/116/118, DC-025)
- [ ] Multi-provider LLM support

## License

MIT