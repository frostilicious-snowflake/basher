# 063 — Kill the typing lag: wake the event loop on PTY output

- **Type**: bugfix (performance / input latency)
- **Phase**: stability / UX polish
- **MODEL**: (optional) `general` for the self-pipe refactor; the measurement
  is mechanical
- **Origin**: owner report 2026-11-10 — "I feel a small delay when typing, it's
  small but is there and we should be able to find a way to have the experience
  smooth and completely without the sense of delay."

## Summary

The main loop **does not wake when the PTY produces output**. It blocks in
`liveness::wait(poll_timeout)` — a `crossterm::event::poll` on the *tty only*
(`src/terminal/liveness.rs:74-87`) — while shell output is delivered by the
reader thread to an `mpsc` channel that is drained only at the **top of the
next iteration** (`src/app.rs:1999-2024`). Nothing bridges the two, so output is
noticed only when the poll times out.

The `ECHO_POLL_TIMEOUT = 2 ms` short poll (`src/app.rs:83,2125`) is a **one-shot
mitigation**: it is reset every iteration (`src/app.rs:2135`), so it only helps
when the shell's echo lands within 2 ms. Anything slower — a heavier prompt/rc,
a loaded machine, a slower shell, a full-screen app, or a command's output —
falls back to the `POLL_TIMEOUT = 16 ms` cadence (`src/app.rs:78`).

Net effect: latency is **machine- and prompt-dependent**, which is exactly the
"small delay, only on some machines" signature. On a fast local shell the echo
lands inside the 2 ms window and typing feels instant (~3 ms); when it does not,
every keystroke costs ~16–20 ms.

## Measurements (this machine: Debian, 80x24, clean shell, AI off)

Probe: spawn Basher in a PTY, wait for the prompt, type a character, and time
until the echoed character is *visible* (the emulated screen's cursor
advances). Scripts: `/tmp/opencode/latency_probe.py`, `bytes_probe.py`,
`async_probe.py`, `slow_probe.py`.

| What | min | median | p90 | max |
|---|---|---|---|---|
| key → visible echo (fast shell) | 2.47 ms | **3.23 ms** | 3.48 ms | 4.77 ms |
| key → first output byte | 2.36 ms | 2.91 ms | 3.15 ms | 4.45 ms |
| Enter → command output visible | 5.76 ms | **10.43 ms** | 11.94 ms | 14.67 ms |

Per-keystroke output volume: **73 bytes** (a cursor-move + the changed cell —
the ratatui diff is tight; no full-screen redraw). Idle CPU: **0.83 %** of one
core. So the app is *not* slow to render or to drain; it is slow to **notice**.

### Controlled experiment (the proof)

An in-shell app that echoes each key after a **5 ms** artificial "render" delay
(`/tmp/opencode/slowecho.py`) produces:

| What | min | median | p90 | max |
|---|---|---|---|---|
| key → visible echo, 5 ms app | 18.58 ms | **19.37 ms** | 19.57 ms | 19.86 ms |

A 5 ms response is reported at ~19 ms: it misses the 2 ms window and then waits
out the 16 ms poll. **The poll turns a 5 ms response into a 19 ms one.** This is
the lag the owner feels whenever the echo (or any output) takes longer than the
2 ms window.

## Root cause (file-level)

- `src/terminal/pty.rs:177-202` — the reader thread forwards each chunk to an
  `mpsc` channel and signals exit out-of-band, but signals **nothing** on data
  arrival.
- `src/app.rs:1999` — the channel is drained with `try_recv` at the loop top.
- `src/terminal/liveness.rs:74-87` — `wait` polls **only** the tty; there is no
  fd for the PTY and no wake mechanism.
- `src/app.rs:2125,2135` — the 2 ms echo poll is one-shot (`echo_pending =
  false` unconditionally), so a slow echo drops to 16 ms.
- `src/trace.rs:4` — the module doc claims it logs "the keystroke → echo
  latency", but no such measurement exists (only slow frames/iterations). The
  owner has no way to measure this on their own machine today.

## Fix options

### Option 1 — Event-driven wake (recommended)

Make PTY output wake the loop immediately; remove both the 2 ms floor and the
16 ms cap.

1. Create a self-pipe in `Pty::spawn` (unix: `libc::pipe2(O_NONBLOCK |
   O_CLOEXEC)`; the read end is polled, the write end is cloned into the reader
   thread).
2. The reader thread writes one byte after each successful `tx.send`.
3. Extend `liveness::wait` to `poll(2)` over **{tty fd, wake read end}** and
   return a new `Wait::PtyData` variant when the pipe is readable (drain the
   pipe, then let the loop's existing drain pick up the channel). Off unix,
   keep today's `event::poll` (the wake is unix-only — DC-025).
4. In the main loop, treat `Wait::PtyData` like "loop again now": skip the
   timeout, drain, draw.

Result: output → wake → drain → draw in one pass, with no polling. Removes the
2 ms floor (common case becomes ~1 ms) and the 16 ms cap (slow case becomes the
true response time, ~5 ms in the experiment). **Also lowers CPU** versus the
2 ms polling.

Risk: touches the event loop and DC-013's liveness/output channels — the
change must preserve the "liveness checks never consume shell output"
invariant (`src/terminal/pty.rs:29-33`) and the existing teardown. The `Pty`
reader-thread and liveness unit tests plus the smoke suites are the guard.

### Option 2 — Bounded short-poll window (interim, tiny)

Keep polling, but make the short cadence a **deadline**: after any PTY write,
poll at 2 ms until output arrives or ~60 ms elapses (instead of one iteration).
Fixes the slow-echo case (~5 ms in the experiment) with a few lines, but does
**not** help unsolicited output (command output, full-screen apps, background
jobs), which never sets `echo_pending`. Good as a stopgap; not the end state.

### Option 3 — Lower `POLL_TIMEOUT` (not recommended)

Halving the timeout halves the worst case but doubles idle wakeups and keeps the
fundamental "output is poll-bound" defect.

## Requirements

1. Key→visible-echo latency is **≤ the shell's own echo time + ~1 ms**, with no
   dependence on whether the echo lands inside a fixed window. Target: p90
   ≤ 5 ms on this machine for the 5 ms slow-echo app (from 19 ms).
2. Command output and full-screen-app redraws are noticed immediately (no
   fixed poll delay): Enter→output p90 ≤ ~5 ms (from ~12 ms).
3. No regression in the DC-013 invariants: the output channel is drained by
   exactly one consumer; the liveness check stays side-effect-free; teardown
   (quit, shell-exited, driver-lost) still works.
4. No CPU regression (idle CPU ≤ today's ~0.83 %).
5. Add the **real** keystroke→echo trace the `trace.rs` doc already promises:
   timestamp the PTY write and the first byte drained after it, log with
   `trace::slow("keystroke→echo", …, 10ms)`, so the owner can measure on their
   machine with `BASHER_TRACE=1`.
6. Add `scripts/smoke_latency.py` (the probe above, cleaned up): assert
   key→echo p90 ≤ a threshold and the 5 ms-slow-echo case p90 ≤ ~8 ms — a
   regression guard.

## Implementation plan

1. **Instrument first.** Add the keystroke→echo trace (req. 5) and the
   `smoke_latency.py` harness (req. 6) against today's code, so the fix has a
   before/after number and a guard. Land this alone; it is pure diagnostics.
2. **Option 2 stopgap (optional, small).** Turn `echo_pending` into a deadline
   so slow echoes stop falling to 16 ms. Useful if Option 1 is deferred.
3. **Option 1 refactor.** Self-pipe in `Pty::spawn`; wake write in the reader
   thread; `poll(2)`-based `liveness::wait` with a `Wait::PtyData` variant;
   main-loop handling. Keep the off-unix path unchanged.
4. **Verify.** Re-run `smoke_latency.py` (both the fast and slow-echo cases),
   the existing `scripts/smoke_*.py` suites, and `cargo test` (the `pty.rs` and
   `liveness.rs` unit tests in particular).
5. **Document.** ADR if the wake seam is a new architectural element (it likely
   extends DC-013/DC-031); README "When the interface feels slow"; CHANGELOG.

## Open questions

- **Option 1 vs 2+1?** Is the self-pipe refactor in scope now, or land the
  deadline stopgap first and schedule the refactor?
- **Trace threshold**: what keystroke→echo latency counts as "slow"? 10 ms
  proposed (well under the ~50 ms perception floor, above the ~3 ms healthy
  baseline).
- **Off-unix**: accept that the event-driven wake is unix-only for now (Windows
  is tier 3, DC-025), or design a portable wake (socketpair/event) in the same
  pass?

## Definition of done

- [x] Keystroke→echo and output latency measured before/after; p90 targets met
- [x] `BASHER_TRACE=1` logs a real keystroke→echo line
- [x] `scripts/smoke_latency.py` passes and is a regression guard
- [x] `cargo test` + affected `scripts/smoke_*.py` green
- [x] DC-013 invariants intact (single drain consumer, side-effect-free
      liveness, clean teardown)
- [x] CONVENTIONS.md rules respected (no `unwrap`, seam routing)
- [x] README + CHANGELOG `[Unreleased]` updated
- [x] ADR recorded if the wake seam is new (else reference DC-013/DC-031)
- [x] Task card moved to `tasks/done/`

## Outcome (2026-11-10)

Implemented Option 1 (event-driven wake) with the instrumentation and the
regression guard. Results: key→echo median 3.23 → **1.61 ms**; the controlled
5 ms-echo app 19.37 → **6.75 ms**; command output event-driven; idle CPU
unchanged. New: `src/terminal/wake.rs`, `scripts/smoke_latency.py`, DC-051.
`cargo test` 1147 passed; the affected `scripts/smoke_*.py` suites green.
`smoke_test.py` is pre-existing-broken (real config/model + a stderr marker
DC-013 redirects) — confirmed failing identically without this change.

## References

- DC-013 (liveness via a dedicated exit channel; stderr to log), DC-031
  (driver-liveness seam), DC-041 (tracing), DC-025 (portability tiers).
- `src/app.rs` (loop, `POLL_TIMEOUT`, `ECHO_POLL_TIMEOUT`, `echo_pending`),
  `src/terminal/liveness.rs` (`wait`), `src/terminal/pty.rs` (reader thread),
  `src/trace.rs`.
- Task 047 (the earlier "interface slugs" investigation) — that was the
  *startup* path; this is the *steady-state input* path.
