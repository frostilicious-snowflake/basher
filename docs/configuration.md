# Configuration

The JSON config, every field, and the on-disk data layout. Everything here is also editable in `:settings` after setup; configuration parity is a hard rule (DC-050).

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
- `tools.journal` — the terminal-undo journal (see [Safety and trust](features.md#safety-and-trust)). `retention_bytes` and `max_snapshot_bytes` are byte caps.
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
