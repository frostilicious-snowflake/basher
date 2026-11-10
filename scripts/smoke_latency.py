#!/usr/bin/env python3
"""PTY E2E for the keystroke-echo latency fix (task 063).

The owner reported a small, machine-dependent delay when typing. Root cause:
the main loop did not wake when the PTY produced output — it only drained the
reader thread's channel at the top of each iteration and then blocked in a
crossterm poll on the tty, so shell output was noticed only at the next poll
timeout (16 ms), with a one-shot 2 ms "echo poll" that only helped when the
echo landed inside 2 ms.

The fix is a wake pipe: the reader thread pokes it on every chunk and the main
loop polls the tty and the wake together, so output is event-driven.

This harness drives the real binary in a PTY and asserts the two properties
that separate the fix from the bug:

  A. **Fast echo stays fast.** A plain shell echoes a typed character in a
     couple of milliseconds; p90 must stay low.
  B. **A slow response is not amplified.** An in-shell program that echoes
     each key after a 5 ms "render" delay must come back in ~5 ms plus a small
     overhead. Before the fix it took the full 16 ms poll on top (measured
     ~19 ms); the overhead check (<= 12 ms) fails on the old behavior and
     passes with the wake.
"""
import os
import select
import shutil
import statistics
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402


def drain_quiet(session, quiet=0.05):
    """Read until no output has arrived for `quiet` seconds."""
    last = time.perf_counter()
    while time.perf_counter() - last < quiet:
        ready, _, _ = select.select([session.master], [], [], 0.005)
        if not ready:
            continue
        try:
            chunk = os.read(session.master, 65536)
        except OSError:
            return
        if not chunk:
            return
        session.stream.feed(chunk)
        last = time.perf_counter()


def measure(session, trials=25):
    """Key -> visible-echo latency in milliseconds (the screen cursor advances)."""
    lat = []
    for i in range(trials):
        drain_quiet(session)
        col0, row0 = session.screen.cursor.x, session.screen.cursor.y
        ch = chr(ord("a") + (i % 26))
        t0 = time.perf_counter()
        os.write(session.master, ch.encode())
        deadline = t0 + 1.0
        while time.perf_counter() < deadline:
            ready, _, _ = select.select([session.master], [], [], 0.0005)
            if not ready:
                continue
            try:
                chunk = os.read(session.master, 65536)
            except OSError:
                break
            if not chunk:
                break
            session.stream.feed(chunk)
            if session.screen.cursor.x != col0 or session.screen.cursor.y != row0:
                lat.append((time.perf_counter() - t0) * 1000)
                break
    return lat


def p90(values):
    values = sorted(values)
    return values[min(len(values) - 1, int(0.9 * len(values)))]


def slow_echo_app(root, delay_ms):
    path = os.path.join(root, "slowecho.py")
    with open(path, "w") as f:
        f.write(
            "import os, sys, termios, tty, time\n"
            "fd = sys.stdin.fileno()\n"
            "old = termios.tcgetattr(fd)\n"
            "tty.setraw(fd)\n"
            "try:\n"
            "    while True:\n"
            "        b = os.read(fd, 1)\n"
            "        if not b or b == b'\\x03':\n"
            "            break\n"
            f"        time.sleep({delay_ms / 1000.0})\n"
            "        os.write(sys.stdout.fileno(), b)\n"
            "finally:\n"
            "    termios.tcsetattr(fd, termios.TCSADRAIN, old)\n"
        )
    return path


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-latency-")
    try:
        session = Session(
            os.path.join(root, "s"),
            80,
            24,
            {"mode": "disabled"},
        )
        try:
            if not session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=20):
                print("[FAIL] the shell prompt never appeared")
                sys.exit(1)
            session.pump(0.5)

            fast = measure(session, trials=25)
            fast_p90 = p90(fast)
            checks.append(
                (
                    "A: fast shell echo p90 <= 8 ms",
                    bool(fast) and fast_p90 <= 8.0,
                    f"p90 {fast_p90:.2f} ms (median {statistics.median(fast):.2f} ms)",
                )
            )

            # A program that echoes each key after a 5 ms "render".
            app = slow_echo_app(root, 5)
            session.send("\x15")  # kill the half-typed line
            session.pump(0.2)
            session.send(f"python3 {app}\r")
            session.pump(1.0)
            slow = measure(session, trials=25)
            slow_p90 = p90(slow)
            overhead = slow_p90 - 5.0
            checks.append(
                (
                    "B: a 5 ms app response is not amplified (overhead <= 12 ms)",
                    bool(slow) and overhead <= 12.0,
                    f"p90 {slow_p90:.2f} ms => overhead {overhead:.2f} ms "
                    "(the pre-fix poll added ~14 ms)",
                )
            )
        finally:
            session.quit()
    finally:
        shutil.rmtree(root, ignore_errors=True)
        reap_children()

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nLATENCY SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
