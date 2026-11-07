#!/usr/bin/env python3
"""PTY smoke test for the :resume session picker (task 020).

No LLM is involved: a session file is pre-seeded into a fake
XDG_CONFIG_HOME (the same isolation trick as the unit tests' temp dirs),
then the picker is opened, one entry is resumed, and the scrollback
banner is asserted. This proves the persistence loader, the picker UI,
the state reconstruction path, and the banner mechanism end to end.
"""
import json
import os
import pty
import select
import shutil
import subprocess
import sys
import tempfile
import time

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")


_LIVE_PROCS = []


def reap_children():
    """Terminate any basher a failed run left behind (the try/finally guard).

    A driver that raises — a `proc.wait` timeout is the classic — must not
    leave basher running after the pty master closes: the driverless instance
    would spin at 100% CPU forever on the dead tty (see
    `smoke_terminal_loss.py`).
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


SEED_TITLE = "fix the flaky auth test"
SEED_ID = "conv-seed1"


def read_available(fd, duration):
    """Read whatever is available on fd for up to `duration` seconds."""
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            data += chunk
    return data


def send(fd, text):
    os.write(fd, text.encode())


def drive_until(fd, text, marker, total=20.0, interval=0.8):
    """Re-send `text` every `interval` until `marker` appears in the stream.

    Resending makes the test resilient to a keystroke landing while the shell
    is briefly not ready (the same trick as smoke_test.py). Returns the
    accumulated raw bytes.
    """
    buf = b""
    start = time.time()
    while time.time() - start < total:
        send(fd, text)
        buf += read_available(fd, interval)
        if marker in buf.decode("utf-8", errors="replace"):
            break
    return buf


def seed_session(config_home):
    """Write a plausible SessionRecord into <config_home>/basher/sessions/."""
    sessions = os.path.join(config_home, "basher", "sessions")
    os.makedirs(sessions, exist_ok=True)
    record = {
        "id": SEED_ID,
        "title": SEED_TITLE,
        "started_at": "2026-11-06T12:00:00.000Z",
        "updated_at": "2026-11-06T12:05:00.000Z",
        "model": "gpt-4o",
        "read_only": False,
        "cwd": os.path.expanduser("~/dev/api"),
        "messages": [
            {"role": "user", "content": SEED_TITLE},
            {
                "role": "assistant",
                "content": "On it — I will reproduce the flake first.",
            },
            {"role": "user", "content": "great, start with the test suite"},
        ],
        "commands": [],
    }
    with open(os.path.join(sessions, SEED_ID + ".json"), "w") as f:
        json.dump(record, f, indent=2)


def main():
    config_home = tempfile.mkdtemp(prefix="basher-smoke-resume-")
    seed_session(config_home)

    env = dict(os.environ)
    env["SHELL"] = "/bin/bash"
    env["PS1"] = "PROMPT> "
    env["XDG_CONFIG_HOME"] = config_home

    master, slave = pty.openpty()
    import fcntl
    import struct
    import termios

    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)

    out = b""

    # 1) Skip the splash, settle while the shell prints its first prompt.
    out += read_available(master, 0.6)
    send(master, "a")
    out += read_available(master, 2.0)

    # 2) Open the picker (re-sent until the overlay header is drawn).
    picker = drive_until(master, ":resume\r", "sessions (")

    # 3) Resume the only entry, then wait for the scrollback banner.
    send(master, "\r")
    resumed = read_available(master, 1.5)

    # 4) Exit the shell with status 0, then quit Basher.
    send(master, "exit 0\r")
    out += read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)

    proc.wait(timeout=10)
    out += read_available(master, 0.5)
    os.close(master)
    shutil.rmtree(config_home, ignore_errors=True)

    picker_text = picker.decode("utf-8", errors="replace")
    resumed_text = resumed.decode("utf-8", errors="replace")
    print("=== picker phase (last 600 chars) ===\n" + picker_text[-600:] + "\n")
    print("=== resume phase (last 600 chars) ===\n" + resumed_text[-600:] + "\n")

    checks = {
        "picker header rendered": "sessions (" in picker_text,
        "seeded session listed (title)": SEED_TITLE in picker_text,
        "picker shows the cwd": "dev/api" in picker_text,
        "banner committed to scrollback": "resumed session from" in resumed_text,
        "banner names the message count": "3 messages" in resumed_text,
    }

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    if not ok:
        print("\n=== full tail (last 1200 chars) ===")
        print(out.decode("utf-8", errors="replace")[-1200:])
        sys.exit(1)
    print("\nRESUME SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
