# 143 — Extract the App terminal lifecycle into `app/terminal.rs`

- **Type**: refactor (pure move)
- **Phase**: cross-cutting — maintainability
- **Origin**: card 142 audit (`plans/readability-audit.md`, queue #1). No
  behaviour change, no user-visible effect.
- **Status**: Done (0.23.2) — `src/app/terminal.rs`.

## Description

`src/app.rs` is 18 423 lines (13 410 production). Move the OS-level terminal
lifecycle — raw-mode capture/restore, alternate-screen teardown sequences, the
abnormal-exit and console-control guards, and the signal handlers — out of
`app.rs` into a dedicated **`src/app/terminal.rs`** submodule. This is the
lowest-risk pull in the audit: pure free functions and statics, **no `App`
reference, no app-local type**, only `libc`, `std` and `crossterm`.

`src/app.rs` is a module file; Rust 2018+ resolves a sibling directory
`src/app/` for its submodules, so **no `app.rs` → `app/mod.rs` rename is
needed** (do not do one — it would churn every path).

## Architecture

Seam: the *App's* terminal lifecycle, not the PTY seam. `src/terminal/` (DC-025)
stays the pure portability seam (shell spawn, cwd, render); this block is the
terminal *state machine* the event loop drives around the PTY. Keeping it under
`src/app/` preserves DC-025's boundary (see 142, open question 5).

Symbols to move (line ranges in `src/app.rs`, post-142):

| Symbol | Lines | Notes |
|---|---|---|
| `drain_pending_events` | 196–205 | crossterm event drain |
| `flush_stdin` | 210–226 | |
| `ORIGINAL_TERMIOS` | 231 | `static` |
| `capture_terminal_state` (unix) + no-op (non-unix) | 235–243, 249 | `#[cfg]` pair |
| `RESTORE_SEQUENCES` | 255 | `const` |
| `restore_terminal` | 270–306 | |
| `write_stdout_bytes` | 315–332 | |
| `install_abnormal_exit_guard` | 341–378 | |
| `install_console_ctrl_handler` + `console_ctrl_handler` | 389–397, 402–423 | windows |
| `terminate_process` | 427–437 | |
| `install_signal_handler` | 442–449 | |
| `sigint_handler` / `sigterm_handler` / `sighup_handler` / `sigquit_handler` | 456–495 | |

**Not in scope**: `truncated_marker` (174) and `GhostKeyAction` (180) — neither
is terminal lifecycle. `truncated_marker` heads to `app/turn_render.rs` (card
149); `GhostKeyAction` follows `app/input.rs` (card 151).

## Requirements

1. Every moved item becomes `pub(crate)`; `app.rs` gains `mod terminal;` and
   `pub(crate) use terminal::*;` so the existing call sites in `run_inner`, the
   guards and `restore_terminal` resolve unchanged.
2. Preserve **every** `#[cfg(unix)]` / `#[cfg(not(unix))]` / `#[cfg(windows)]`
   gate exactly (both `capture_terminal_state` variants, the console handler).
3. No signature change; no logic change.

## Implementation plan

1. `git mv`-free: create `src/app/terminal.rs`, move the symbols verbatim,
   `pub(crate)` each, add the module doc.
2. In `app.rs`: delete the moved items, add `mod terminal;` +
   `pub(crate) use terminal::*;`, fix the imports the block needs (`libc`,
   `crossterm`, `std::sync::OnceLock`) — move the now-unused ones into
   `terminal.rs`, leave the rest in `app.rs`.
3. `cargo build` + `cargo test` (targeted at `app::tests`, none reference the
   block — verified) + `cargo fmt --check`.

## Why behaviour-preserving

The block is a set of free functions and `static`s with no `App` and no
app-local types in any signature; nothing but `libc`/`crossterm`/`std` crosses
the seam. Moving it is a lexical relocation.

## Risk

**Lowest of the queue.** OS-only, `App`-free, and **no inline test references
any of these symbols** (verified against `mod tests`, line 13412+) — so the test
module needs no change beyond the `super::*` re-export.

## Visibility / test fallout

- All items private `fn`/`static`/`const` → `pub(crate)`.
- `app.rs`: `pub(crate) use app::terminal::*;`. Tests are unaffected.
- No external (`pub`) items move; `main.rs` and the smoke seams are untouched.

## Open questions

- None. (Home and scope decided in the audit; see 142 open questions 5.)

## Definition of done

- [x] Code written and run; `cargo test` green, `cargo fmt --check` clean
- [x] No behaviour change (no test edits beyond re-export)
- [x] Crate version bumped (`z` — internal refactor; nothing user-visible)
- [x] CHANGELOG `[Unreleased]` session summary
- [x] Task card moved to `tasks/done/`

## Implementation notes (landed 0.23.2)

- `mod terminal` collides with `use crossterm::terminal::{self, …}` in `app.rs`
  (E0255), so the card's "call sites resolve unchanged" could not hold: `self`
  was dropped from that import and its two remaining uses
  (`crossterm::terminal::enable_raw_mode` / `disable_raw_mode`) are fully
  qualified.
- `crossterm::event::{self, …}` likewise lost `self` — only the moved block used it.
- `use crossterm::terminal;` inside the new module is `#[cfg(windows)]`; only
  `restore_terminal`'s windows arm needs it.
- The moved block is token-identical to the old one (checked independently
  against `HEAD:src/app.rs`); the only difference is rustfmt wrapping
  `console_ctrl_handler`'s signature onto three lines.

## References

- `plans/readability-audit.md` §2, §3
- `DECISIONS.md` DC-025 (platform tiers), DC-106 (proposal)
- `tasks/142-readability-modularity-audit.md`
