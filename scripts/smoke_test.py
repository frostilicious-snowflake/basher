#!/usr/bin/env python3
"""PTY smoke test for the basher TUI.

Spawns the binary inside a pseudo-terminal at a fixed size, drives it with
keystrokes, and asserts that the expected shell output and the AI-seam log line
appear. This proves the PTY, the state machine, input forwarding, and the seam
all work end to end.
"""
import os
import pty
import select
import subprocess
import sys
import time

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")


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

    Resending makes the test resilient to a command landing while the shell is
    briefly not ready (e.g. during the splash-to-app transition). Returns the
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


def main():
    # Force a plain, predictable bash environment (no fancy prompt).
    env = dict(os.environ)
    env["SHELL"] = "/bin/bash"
    env["PS1"] = "PROMPT> "

    master, slave = pty.openpty()
    # Set a fixed window size on the slave.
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

    out = b""
    phase_echo = b""
    phase_seam = b""

    # 1) Let the splash run a moment, then skip it with a key.
    out += read_available(master, 0.6)
    send(master, "a")  # any key skips the splash

    # 2) Settle while the login shell prints its (large) MOTD and first prompt.
    out += read_available(master, 2.0)

    # 3) Run a command; re-send until its output marker appears.
    phase_echo = drive_until(master, "echo MARKER_$((6*7))\r", "MARKER_42")

    # 4) Run a nonsense command to trigger the AI seam (logs to stderr -> PTY).
    phase_seam = drive_until(
        master, "thiscmddefinitelydoesnotexist123\r", "[basher:ai-seam]"
    )

    # 4) Exit the shell, then quit Basher.
    send(master, "exit\r")
    out += read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)

    proc.wait(timeout=10)
    out += read_available(master, 0.5)
    os.close(master)

    echo_text = phase_echo.decode("utf-8", errors="replace")
    seam_text = phase_seam.decode("utf-8", errors="replace")
    print("=== captured length:", len(out), "===\n")

    checks = {
        "shell ran command (MARKER_42)": "MARKER_42" in echo_text,
        "AI seam fired": "[basher:ai-seam] command not found" in seam_text,
        "seam named the command": "thiscmddefinitelydoesnotexist123" in seam_text,
    }

    ok = True  # noqa: F841
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    if not ok:
        full = out.decode("utf-8", errors="replace")
        print("\n=== echo phase (last 1200 chars) ===")
        print(echo_text[-1200:])
        print("\n=== seam phase (last 800 chars) ===")
        print(seam_text[-800:])
        print("\n=== full tail (last 800 chars) ===")
        print(full[-800:])
        sys.exit(1)
    print("\nSMOKE TEST PASSED")


if __name__ == "__main__":
    main()
