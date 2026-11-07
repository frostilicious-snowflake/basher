# 031 — Driverless Basher must shut down, not spin (terminal-loss liveness)

- **Type**: bugfix (owner-reported 2026-11-07: three leaked instances from PTY
  driver runs at ~100% CPU, 479–773 CPU-minutes each, no terminal attached)
- **Origin**: reproduced with a pty driver that starts Basher, waits for the
  prompt, then closes the master and exits *without* killing Basher.

## Root cause (verified)

Basher's outer stdin is the pty slave. When the driver closes the master, the
slave sits at permanent EOF: it stays readable while `read(2)` returns `Ok(0)`
(or `EIO`). crossterm 0.29's Unix event source (`event/source/unix/mio.rs`)
only breaks its inner read loop on `WouldBlock`/`Interrupted`, so
`event::poll` — timeout or not — never returns and the process spins at 100%
CPU forever (upstream crossterm#793; fix crossterm#1067 is unreleased). The
inner shell Basher spawned is unaffected (its own pty), so the orphan lives on.

Not test-specific: any Basher outliving its controlling terminal hits it.

## Design (DC-031)

1. New seam `src/terminal/liveness.rs`, mirroring crossterm's fd choice
   (stdin when a tty, else `/dev/tty`).
2. A `tty-guard` thread blocks in `poll(2)` with `events: 0` (only
   `POLLHUP`/`POLLERR`/`POLLNVAL` wake it). On hang-up it replaces fd 0 with
   an empty non-blocking pipe (write end kept open) and queues one `Esc`:
   crossterm's next read gets `WouldBlock` (or a real event releasing a
   timeout-less read) instead of endless EOF.
3. Every event loop (app main loop, shell-exited box, splash, wizard,
   settings modal) checks `lost()` and takes the normal teardown: turn
   stopped, PTY child killed, sidecar stopped, terminal restored (cursor,
   SGR, mouse capture, alternate screen, termios), stdin flushed. A
   vanished-terminal draw/source error is a clean exit too (status 0).
4. `install()` once in `main` (idempotent); `lost()` is also a direct
   non-blocking `poll(2)` check for the pre-guard window.

## Requirements

1. A driverless Basher exits on its own within seconds, status 0, no spin.
2. SIGINT/SIGTERM/panic teardown guarantees from task 010 stay intact.
3. No regression in normal input, resize, mouse, splash or the modals.
4. E2E regression script + test-hygiene guard on every pty driver.

## Verification

- `python3 scripts/smoke_terminal_loss.py`: master closed → exit 0 in
  ~0.10 s, 0.0% idle CPU; master kept open → stays alive and idle. Before
  the fix the same driver left the process spinning (still running at 5 s,
  ps %CPU ≈ 63 average and climbing to a full core).
- Full `cargo test` (932 pass), `clippy --all-targets`, `fmt --check` green.
- All `scripts/smoke_*.py` drivers now reap their child in a `try/finally`.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR: DC-031
- [x] Task card moved to `tasks/done/`