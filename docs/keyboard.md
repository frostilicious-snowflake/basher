# Keyboard reference

Every Basher chord, plus the built-in `:` commands. Chord availability follows the platform's default terminal (DC-078).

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

## Inside the wizard and `:settings` (DC-114)

Basher's own surfaces — the setup wizard, the `:settings` panel and the SearXNG
/ page-fetch sub-flows — share one grammar; `docs/ux-overview.md` §9 is the
owner of the table.

| Key | Does |
|-----|------|
| `↑` / `↓`, `Tab` / `Shift+Tab` | Move focus between rows (identical; `Tab` is the next row, never "jump to the end") |
| `Home` / `End` | Jump to the first / last row |
| `←` / `→` | Change the focused row's value (a toggle or a cycle); a choice row ignores it |
| `Enter` | Activate the focused row — edit a field, open a picker/sub-flow, choose the highlighted option, or save |
| `Space` | Toggle an on/off row |
| `Esc` | Back / close / cancel (settings: nothing is saved) |
| `Ctrl+S` | Save the settings draft |
| `Ctrl+Q` | Quit Basher from the panel |

A reachability test (endpoint, SearXNG, crawl4ai) is **advisory**: it is a normal
action, its result is shown, and it never blocks a save.
