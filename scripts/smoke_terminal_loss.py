#!/usr/bin/env python3
"""Terminal-loss regression: a driverless Basher must exit, not spin.

Reproduces the leak that left three basher instances burning ~100% CPU for
hours each (479–773 CPU-minutes) after their PTY E2E drivers finished:

1. Basher runs inside an *outer* pty. The driver holds the master end; the
   app's stdin is the slave. (Basher's own inner pty — the shell it spawned —
   is unrelated and stays healthy.)
2. The driver exits and closes the master, exactly like a script that
   crashed, hit a `proc.wait` timeout, or was killed. Basher's stdin is at
   permanent EOF.
3. crossterm 0.29's Unix event source busy-loops forever there (`read(2)`
   returns 0/EIO while the tty stays readable; the loop only breaks on
   `WouldBlock`). `event::poll`, despite its timeout, never returns.

Expected after the fix: Basher notices the hang-up, tears down like a quit
(inner shell killed, terminal restored) and exits **0** within
`LEAK_TIMEOUT` seconds with no CPU spin.

Two scenarios:

* **A — master closed**: the process must exit on its own, quickly, cleanly.
* **B — master kept open**: a driver that died but left the master open
  somewhere (e.g. an inherited fd) still owns a usable terminal; Basher must
  *not* exit and must stay idle (the old failure mode was CPU, not exit
  status). It is then terminated by the harness.

Both are isolated (own HOME/config) and LLM-free: the config disables the
splash, the AI, and the Open Terminal sidecar, so the only moving parts are
basher, its pty, and the shell.

Run:  python3 scripts/smoke_terminal_loss.py [--timeout SECONDS]
Exit: 0 = both scenarios passed, 1 = regression.
"""
import fcntl
import json
import os
import pty
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")

# The fix must land well inside this: the app's poll timeout is 16 ms.
LEAK_TIMEOUT = 5.0
# Idle CPU ceiling for scenario B (percent of one core over the sample window).
IDLE_CPU_LIMIT = 25.0
CPU_SAMPLE = 1.0

_LIVE_PROCS = []


def reap_children():
    """Terminate every basher a run started but did not finish (try/finally).

    A driver that raises must never leave a basher instance behind — that is
    exactly how the leaked fleet of 100%-CPU instances came to exist.
    """
    for proc in _LIVE_PROCS:
        if proc.poll() is not None:
            continue
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass


def read_available(fd, duration):
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            data += chunk
    return data


def seed_config(config_home):
    """No splash, no AI, no sidecar: only basher + its shell exist."""
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps({
            "llm": {"mode": "disabled"},
            "tools": {
                "open_terminal": {"enabled": False},
                "searxng": {"enabled": False},
            },
            "ui": {"splash": "never"},
        }))


def make_clean_shell(config_home):
    """A wrapper shell with a fixed `PROMPT> ` prompt (the other drivers')."""
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


def spawn(tmp):
    """Start basher in a fresh outer pty; return (master, slave, proc)."""
    seed_config(tmp)
    env = dict(os.environ)
    env["SHELL"] = make_clean_shell(tmp)
    env["XDG_CONFIG_HOME"] = tmp
    env["HOME"] = os.path.join(tmp, "home")
    env["TERM"] = "xterm-256color"
    os.makedirs(env["HOME"], exist_ok=True)

    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0))
    # start_new_session: the child is a session leader with no controlling
    # tty, so closing the master does not deliver SIGHUP — the app survives
    # with a dead stdin, exactly like the leaked instances.
    proc = subprocess.Popen(
        [BIN], stdin=slave, stdout=slave, stderr=slave, env=env,
        cwd=tmp, close_fds=True, start_new_session=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)
    return master, proc


def wait_for_prompt(master, proc, total=20.0):
    """Read until the shell's prompt is drawn (and prove the app responds)."""
    seen = read_available(master, 1.0)
    deadline = time.time() + total
    while time.time() < deadline:
        seen += read_available(master, 0.5)
        if b"PROMPT>" in seen:
            return True
        if proc.poll() is not None:
            return False
    return False


def cpu_seconds(pid):
    """utime+stime of a live process, in seconds.

    `ps` rather than `/proc`: the leaked instances were on macOS, where
    `/proc` does not exist and this harness crashed on `None` instead of
    reporting the spin (the reason the macOS regression went unnoticed).
    """
    try:
        out = subprocess.run(
            ["ps", "-o", "time=", "-p", str(pid)],
            capture_output=True, text=True,
        )
    except OSError:
        return None
    text = out.stdout.strip()
    if out.returncode != 0 or not text:
        return None
    days, _, clock = text.rpartition("-")
    total = 0.0
    try:
        for part in clock.split(":"):
            total = total * 60 + float(part)
    except ValueError:
        return None
    return total + (int(days) * 86400 if days else 0)


def cpu_percent(pid, window):
    """%CPU of `pid` over `window` seconds (one core = 100%)."""
    before = cpu_seconds(pid)
    if before is None:
        return None
    time.sleep(window)
    after = cpu_seconds(pid)
    if after is None:
        return None
    return (after - before) / window * 100.0


def scenario_master_closed(timeout):
    """A: the driver closes the master and exits; basher must follow."""
    tmp = tempfile.mkdtemp(prefix="basher-tty-loss-closed-")
    master, proc = spawn(tmp)
    try:
        if not wait_for_prompt(master, proc):
            return False, "A: basher never drew its prompt"
        # Idle-looking before the hangup (the loop's 16 ms poll is cheap).
        before = cpu_percent(proc.pid, 0.4) or 0.0
        os.close(master)
        master = None
        started = time.time()
        while time.time() - started < timeout:
            if proc.poll() is not None:
                elapsed = time.time() - started
                if proc.returncode != 0:
                    return False, f"A: exited {proc.returncode} after {elapsed:.2f}s"
                return True, (f"A: exited 0 in {elapsed:.2f}s "
                              f"(idle CPU before: {before:.1f}%)")
            time.sleep(0.05)
        # Still alive: the bug. Report the spin rate like the bug report.
        spin = cpu_percent(proc.pid, CPU_SAMPLE)
        rate = f"{spin:.0f}% CPU" if spin is not None else "a CPU sample it outlived"
        return False, (f"A: still running {timeout:.1f}s after the master "
                       f"closed — {rate} (the leaked instance)")
    finally:
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


def scenario_master_open():
    """B: the master is kept open (no EOF): basher must stay alive and idle."""
    tmp = tempfile.mkdtemp(prefix="basher-tty-loss-open-")
    master, proc = spawn(tmp)
    try:
        if not wait_for_prompt(master, proc):
            return False, "B: basher never drew its prompt"
        # Keep the master open (the driver's fd was inherited elsewhere) but
        # never touch it: this is a *working* terminal, not a hang-up.
        cpu = cpu_percent(proc.pid, CPU_SAMPLE)
        if proc.poll() is not None:
            return False, "B: basher exited although its terminal is alive"
        if cpu is None:
            return False, "B: process vanished while sampling"
        if cpu > IDLE_CPU_LIMIT:
            return False, f"B: idle basher burns {cpu:.0f}% CPU"
        return True, f"B: stayed alive and idle ({cpu:.1f}% CPU over {CPU_SAMPLE:.0f}s)"
    finally:
        try:
            os.close(master)
        except OSError:
            pass
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


def main():
    timeout = LEAK_TIMEOUT
    if "--timeout" in sys.argv:
        timeout = float(sys.argv[sys.argv.index("--timeout") + 1])

    checks = []
    checks.append(scenario_master_closed(timeout))
    checks.append(scenario_master_open())

    ok = True
    for passed, message in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {message}")
        ok = ok and passed

    if not ok:
        print("\nTERMINAL LOSS TEST FAILED")
        return 1
    print("\nTERMINAL LOSS TEST PASSED")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    finally:
        # No smoke run may leak a basher instance (the fleet's origin).
        reap_children()