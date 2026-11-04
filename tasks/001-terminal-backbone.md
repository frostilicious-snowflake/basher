# 001 — Terminal backbone (PTY terminal emulator + HUD + splash)

- **Type**: feature
- **Phase**: Phase 1
- **Origin**: Owner request (2026-11-04) — "the backbone, the TUI, without the bells and whistles"; it must feel exactly like the underlying command line.
- **Supersedes**: `plans/initial-architecture-and-tasks.md` Part 3 cards **001** (scaffolding), **003** (prompt), **004** (shell dispatcher), **005** (scrollback) — consolidated here.

## Description

Build the working core of Basher: a full-screen ratatui TUI that **is** a real terminal. It spawns the user's shell as an interactive login shell inside a PTY, renders the live terminal grid, forwards input, and layers Basher's chrome (animated splash, top-right HUD) and the AI-fallback seam on top. No LLM, no config file, and no tools in this card — those are later phases.

The acceptance bar: for everyday use it must be **indistinguishable from a real terminal**. `ls`, `sudo ls` (live password prompt), `vim`, `htop`, tab-completion, and history all behave exactly as in bash, using the user's real `~/.bashrc`.

## Architecture

Guided by **DC-010** (PTY-based terminal emulation), DC-002 (ratatui TUI), DC-003 (shell-first, refined), DC-004 (Rust + ratatui + crossterm).

Core loop (event-driven, low CPU when idle):

```
        ┌──────────────────────────────────────────────┐
        │  app::run()  (main event loop)               │
        │                                              │
  crossterm events ─▶ keys   ─▶ PTY writer ─▶ bash    │
  (poll ~16ms)         resize ─▶ resize(Term + PTY)   │
        │                                              │
        │  drain mpsc  ◀── PTY reader thread          │
        │        │                                     │
        │  feed alacritty_terminal::Term  (dirty flag) │
        │        │                                     │
        │  if dirty (or 1s HUD tick): render grid+HUD  │
        └──────────────────────────────────────────────┘
```

Module layout under `src/`:

```
main.rs          # entry: parse CLI, show splash if due, then app::run()
cli.rs           # clap: --splash (future: --shell, --no-ai)
app.rs           # orchestrator: owns Term + PTY + HUD state; the event loop
terminal/
  mod.rs
  pty.rs         # spawn `bash -il` in a PTY (portable-pty); reader thread -> mpsc; writer; resize; kill
  state.rs       # wrap alacritty_terminal::Term; feed bytes; expose grid + scrollback
  render.rs      # draw the Term cell grid (ch, fg, bg, modifiers) into a ratatui area
input/
  mod.rs         # crossterm Event -> PTY bytes (keys) or app commands (quit, scroll)
hud/
  mod.rs         # compose the top HUD row
  clock.rs       # HH:MM:SS (chrono::Local), 1s cadence
  ram.rs         # Basher VmRSS from /proc/self/status (Linux), 1s cadence
  badges.rs      # version badge + placeholder badges
splash/
  mod.rs         # animated intro: particles + "basher" typewriter; skippable; ~16ms frame
ai/
  seam.rs        # detect shell `command not found` (exit 127) -> stub hook (no LLM yet)
```

Key technical points:

- **Shell spawn**: `$SHELL` (default `/bin/bash`) with `-i -l`. This reads `/etc/profile`, `~/.bash_profile`/`~/.profile`, **and** `~/.bashrc` — so aliases, functions, prompt, and colors all come along automatically. Flags become overridable later via config (DC-006).
- **Rendering**: event-driven. `crossterm::event::poll(16ms)`; redraw only when the Term is dirty or a 1s HUD tick has elapsed. No 60fps busy loop.
- **Resize**: on a crossterm Resize → `ratatui` terminal `resize` **and** `pty.resize(rows, cols)` (sends SIGWINCH to the shell).
- **Scrollback**: `alacritty_terminal` grid scrollback buffer, capped (propose 10k lines); scroll via mouse wheel + `Ctrl+Alt+↑/↓` (tuned to avoid clashing with shell bindings).
- **Quit**: `Ctrl+Q` quits Basher (avoids clashing with the shell's `Ctrl+C`/`Ctrl+D`). `exit`/`Ctrl+D` ends the shell → Basher shows "shell exited — press any key to quit", then cleans up (kills the PTY child, restores the terminal).

## Requirements

1. `cargo run --release` opens a full-screen TUI that is a live bash session.
2. `ls` shows the current directory, matching the real terminal byte-for-byte (including `LS_COLORS`).
3. `sudo ls` shows a **live password prompt**, then output — proof the TTY works.
4. Interactive TUI programs (`vim`, `htop`, `less`, `top`) render and accept input correctly.
5. Tab-completion and arrow-key history work (provided by bash + `.bashrc`).
6. The prompt is the user's real `user@device:path$` from their `~/.bashrc`.
7. Resizing the window reflows the shell (SIGWINCH to the PTY).
8. Scrollback: scroll up through earlier output; capped buffer.
9. Top-right HUD row: `basher v0.1.0` badge · live RAM usage · live clock (`HH:MM:SS`, ticks 1/s).
10. First launch: animated splash (flying ASCII particles + "basher" typed on), skippable by any key, then the shell. `--splash` replays it. Marker file `~/.config/basher/.seen-splash` prevents re-showing.
11. Clean shutdown: PTY child killed, terminal restored (raw mode off, cursor shown).
12. No `.unwrap()`/`.expect()` in production paths (CONVENTIONS.md). `cargo clippy` clean.
13. AI seam: `command not found` detection is wired to a stub hook (`ai::seam::on_command_not_found`) that logs/no-ops — **no LLM call** in this card.

## Implementation plan

Each step is independently verifiable.

1. **Scaffold**: `cargo` project (package name `basher`); `Cargo.toml` deps: `ratatui`, `crossterm`, `portable-pty`, `alacritty_terminal`, `vte`, `serde`(+derive), `serde_json`, `thiserror`, `clap`(derive), `dirs`, `chrono`. `cargo build` green.
2. **Render loop**: minimal ratatui full-screen app, static frame, quits on `q`. Verify the loop + clean teardown.
3. **PTY spawn**: `terminal::pty` spawns `bash -il` in a PTY; a background thread reads the master into an `mpsc::Sender<Vec<u8>>`. Verify bash's prompt bytes arrive (log the byte length).
4. **State**: `terminal::state` feeds those bytes into `alacritty_terminal::Term`. Verify the grid contains the prompt string.
5. **Render grid**: `terminal::render` draws the Term's cells (char, fg, bg, modifiers) into the ratatui area. Verify the real prompt is visible on screen.
6. **Input**: `input` forwards crossterm key events to the PTY writer. Verify typing `ls<enter>` shows the directory.
7. **Resize**: wire Resize → ratatui `resize` + `pty.resize`. Verify mid-command reflow.
8. **Interactivity smoke test**: `sudo whoami`, `vim`, `htop`, and tab-completion all work. (manual)
9. **Scrollback**: enable + cap the alacritty scrollback; add scroll keys. Verify scrolling up.
10. **HUD**: top row with version badge, clock (1s), RAM (1s, `VmRSS` from `/proc/self/status`). Verify live ticks.
11. **Splash**: particles + typewriter, skippable, first-launch marker + `--splash`. Verify.
12. **AI seam**: `ai::seam` detects `command not found` in the ANSI-stripped PTY stream → calls the stub hook. Verify by typing a nonsense command.
13. **Shutdown + safety**: kill the PTY child on quit, restore the terminal; remove all `.unwrap()`/`.expect()`; `cargo clippy` clean.

## Open questions

- **Shell flags**: `bash -il` (interactive + login) is the default — confirm. Make overridable via config later.
- **Scrollback cap**: propose 10,000 lines; tune for memory.
- **HUD placement**: dedicated 1-row top bar (chosen) vs corner overlay. The top bar keeps the terminal grid unobstructed.
- **Splash palette + duration**: propose ~3.5s, a Basher accent color (green/teal). Confirm the vibe.
- **Scroll keys**: pick bindings that don't clash with common shell/`vim` sequences (propose mouse wheel + `Ctrl+Alt+↑/↓`).
- **Quit key**: `Ctrl+Q` to quit Basher (chosen). Confirm.

## Definition of done

- [ ] Code written and run (smoke test verified: `ls`, `sudo ls`, `vim`, `htop`, resize, scrollback, HUD, splash)
- [ ] All affected tests pass (add unit tests for `ram` parsing and `seam` detection)
- [ ] CONVENTIONS.md rules respected (no unwrap, event-driven loop, proper error types)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR DC-010 written (done) — and any new decision added
- [ ] Task card moved to `tasks/done/`

## References

- `DECISIONS.md` — DC-002, DC-003 (refined), DC-004, **DC-010**
- `README.md` — Architecture, Tools
- `plans/initial-architecture-and-tasks.md` — Part 3 (superseded cards 001/003/004/005), Part 4 (dependencies)
