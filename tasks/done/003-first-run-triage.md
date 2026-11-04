# 003 — First-run triage: one-command start, dark theme, splash & type-ahead fixes

- **Type**: bugfix
- **Phase**: Phase 1 (polish of the terminal backbone)
- **Origin**: Owner bug report (2026-11-04) after first run: "I need a one-command start. Maybe a script — basher.sh"; "splash does not show up at start but some pretty bonker thing happens after exit"; "interface is all white, so I can't see what I type".

## Description

Three first-run defects triaged and fixed. All were reproduced with PTY harnesses
(pyte VT parser + tmux panes) before fixing.

1. **No one-command start** — nothing wraps `cargo build --release && run`. Owner wants `basher.sh`.
2. **Splash never seen / "bonker" after exit** — two real defects:
   - The splash' skip path consumed **any** event and ran on the first frame, and
     `mark_seen()` ran **unconditionally** — one botched/skipped launch permanently
     disabled the splash (marker file written even on failure/skip).
   - **Type-ahead leak at exit**: keystrokes queued but not consumed (typed during
     the splash or the "shell exited — press any key" screen) stayed in the kernel
     tty queue and were delivered to the **parent shell** after the terminal was
     restored — text/commands/splash-replays exploding in the user's normal shell.
3. **White-on-white interface** — `terminal/render.rs` mapped *all* unnamed colors
   (`NamedColor::Foreground`, `NamedColor::Background`, bright variants) to
   `UiColor::White`: default fg = white **and** default bg = white. Verified: plain
   cells rendered `fg='ffffff' bg='ffffff'` — typing invisible.

## Architecture

- `basher.sh` (new) — PATH for rustup, build-if-stale, exec; args passthrough.
- `src/main.rs` — mark the splash seen **only** when it actually ran.
- `src/splash/mod.rs` — skip grace window + only real key events skip; keys typed
  during the splash are buffered and forwarded into the PTY shell next started;
  dark background.
- `src/theme.rs` (new) — default dark palette (Tokyo Night: `#1a1b26` / `#c0caf5`,
  full 16-color ramp).
- `src/terminal/render.rs` — explicit `Background`/`Foreground` mapping to the dark
  theme; 16-color ramp themed; default paint is dark, never white.
- `src/app.rs` — drain crossterm events + `tcflush(TCIFLUSH)` stdin before every
  terminal restore (quit and shell-exited paths); dark bg on the exit screen.
- `Cargo.toml` — direct `libc` dependency (for `tcflush`).

## Requirements

1. `./basher.sh` starts the app in one command (args passthrough, e.g. `./basher.sh --splash`).
2. First launch shows the splash; typing during the **grace window** (300 ms) cannot
   kill it; only real key events skip; the shell launch record is only written when
   the splash completed.
3. Nothing typed during the splash or the exit screen can execute in the parent
   shell after Basher restores the terminal.
4. Interface paint is dark by default (Tokyo Night); plain text is visible on every
   cell, including the HUD row and the shell-exited screen.
5. `cargo clippy` clean, no unwrap/expect in production paths.

## Definition of done

- [x] Code written and run (drained/flush verified via PTY harness, colors verified via VT parser)
- [x] Dark-theme mapping unit tests added (`terminal/render.rs`)
- [x] CONVENTIONS.md rules respected
- [x] CHANGELOG.md `[Unreleased]` updated + session summary appended
- [x] DECISIONS.md DC-012 written (default dark theme + first-run hygiene)
