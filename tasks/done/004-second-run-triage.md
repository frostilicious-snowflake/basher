# 004 — Second-run triage: missing MOTD/prompt, dead keys, garbled stderr, dark-on-dark exit

- **Type**: bugfix
- **Phase**: Phase 1 (polish of the terminal backbone)
- **Origin**: Owner bug report (2026-11-04) after the task-003 fixes: "I see the .bashrc stuff but no prompt and nothing happens when I press any button"; "after Ctrl+C … dark text on dark background — I can't see what's typed"; "pressing enter doesn't result in a new line".

## Description

Three defects, all reproduced in tmux at the owner's real 80x24 size before fixing:

1. **Missing MOTD lines + no prompt + dead keys (intermittent, size-dependent)** —
   `App::shell_exited()` checked liveness with
   `self.pty.receiver.try_recv()` and matched on `Disconnected`. `try_recv`
   **consumes** a chunk, and the check ran at the end of every loop iteration
   (~62 Hz). Any output chunk that arrived during a poll window was eaten before
   the drain loop could feed it to the VT state machine. The first chunk of each
   burst (MOTD banner, prompt, echo of the next keystroke) was lost whenever it
   landed in that window — timing-dependent, so intermittent and "better at 100+
   columns". Traced with a temporary instrumentation build: reader `sent[167]`
   (banner) never reached the state machine while `sent[68]` did.
2. **Garbled text after a failed command** — the AI seam's
   `eprintln!("[basher:ai-seam] command not found …")` ran on the main thread
   mid-TUI; stderr went to the real terminal and interleaved byte-for-byte with
   ratatui frames (`bash:ea:acommand notmfound…`).
3. **Dark-on-dark after Ctrl+C / exit** — Basher's SGR color state (dark
   background) persisted into the parent shell after leaving the alternate
   screen, so typed text in the parent was dark-on-dark.

Latent defect found while investigating: portable-pty 0.9's
`CommandBuilder::as_command()` clears the child environment and re-adds only
`SHELL` (+ explicitly set vars), so the shell child ran with `{SHELL, TERM}`
only — no `HOME`/`PATH`/`USER`.

## Architecture

- `src/terminal/pty.rs` — dedicated one-shot **exit-signal channel**
  (`Sender<()>` from the reader thread); `Pty::exited()` reads only that
  channel, so liveness can never consume output. Child environment now passes
  the full parent env through (TERM set after, so it always wins).
- `src/app.rs` — `shell_exited()` delegates to `Pty::exited()`; restore path
  resets SGR state (`ResetColor` + `SetAttribute(Attribute::Reset)`) before
  leaving the alternate screen.
- `src/main.rs` — `StderrLog` guard (unix): `dup2`-redirects fd 2 to
  `~/.local/state/basher/basher.log` for the app's lifetime, restores on drop;
  best-effort, never fatal.
- `src/splash/mod.rs` — same SGR reset on its restore path.

## Requirements

1. At 80x24 the full MOTD (LXC banner + SYSTEM SUMMARY) and the prompt always
   render; every typed character echoes; Enter produces output + a fresh prompt.
2. No main-thread stderr ever reaches the TUI screen; seam diagnostics land in
   `~/.local/state/basher/basher.log`.
3. After quitting (Ctrl+Q or Ctrl+C in-shell), the parent shell has sane colors:
   typed text is visible, and nothing typed toward Basher leaks into it.
4. The shell child inherits the parent environment (HOME, PATH, USER, locale).
5. Regression unit test: the exit check never eats output-channel chunks.
6. `cargo fmt`/`clippy -D warnings` clean; no unwrap/expect in production paths.

## Definition of done

- [x] Code written; all instrumentation removed
- [x] Regression unit test added (`terminal::pty::tests::exit_check_does_not_eat_output`)
- [x] 5/5 tmux runs at 80x24: full MOTD + prompt, echo, Enter output, clean parent
- [x] Splash path re-verified (grace window, skip, type-ahead forwarded to shell)
- [x] `cargo fmt` + `clippy --all-targets -D warnings` + `cargo test --release` (19 tests) + release build clean
- [x] CHANGELOG.md `[Unreleased]` updated + session summary appended
- [x] DECISIONS.md DC-013 written
