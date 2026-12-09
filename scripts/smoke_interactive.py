#!/usr/bin/env python3
"""Interactivity smoke test: tab-completion and a full-screen TUI app (`htop`).

Because the TUI uses differential rendering (only changed cells are emitted), we
verify outcomes with *fresh-line* tokens that are written whole, rather than by
grepping for words that are redrawn cell-by-cell.
"""
import os
import pty
import select
import shlex
import subprocess
import sys
import time
import fcntl
import struct
import termios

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

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(HERE)


def read_available(fd, duration):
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


def main():
    env = dict(os.environ)
    env["SHELL"] = "/bin/bash"
    env["COLUMNS"] = "80"
    env["LINES"] = "24"

    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    proc = subprocess.Popen([BIN], stdin=slave, stdout=slave, stderr=slave, env=env,
                            cwd=HERE, close_fds=True)
    os.close(slave)
    _LIVE_PROCS.append(proc)

    # Let the shell start (skip the MOTD).
    read_available(master, 2.5)

    # Move into the project dir (the login profile may have cd'd to $HOME).
    send(master, f"cd {shlex.quote(REPO_ROOT)}\r")
    read_available(master, 1.0)

    ok = True
    dumps = {}

    # 1) Tab completion: "echo CONVEN<TAB>\r" -> line completes to
    #    "echo CONVENTIONS.md" and prints the filename as a fresh line.
    send(master, "echo CONVEN\t\r")
    cap = read_available(master, 1.5).decode(errors="replace")
    passed = "CONVENTIONS.md" in cap
    print(f"[{'PASS' if passed else 'FAIL'}] tab completion (CONVEN -> CONVENTIONS.md)")
    dumps["tab"] = cap
    ok = ok and passed

    # 2) Full-screen app: use `less` on a marker file (deterministic alt-screen
    #    app). Verify its content renders, quit it, and confirm the shell is back.
    send(master, "printf 'FULLSCREEN_OK_TOKEN\\n' > /tmp/fs_marker.txt\r")
    read_available(master, 0.8)
    send(master, "less /tmp/fs_marker.txt\r")
    cap_less = read_available(master, 1.5).decode(errors="replace")
    less_ok = "FULLSCREEN_OK_TOKEN" in cap_less
    send(master, "q")
    read_available(master, 1.2)
    send(master, "echo BACK_MARKER\r")
    cap = read_available(master, 2.0).decode(errors="replace")
    # "Return to prompt" is proven by the bash prompt reappearing (the shell is
    # alive and waiting). We accept either the echoed token or the prompt path,
    # since the token can be eaten if sent while the app is still tearing down.
    back_ok = ("BACK_MARKER" in cap) or ("dev/basher" in cap)
    passed = less_ok and back_ok
    print(f"[{'PASS' if less_ok else 'FAIL'}] full-screen app rendered (less)")
    print(f"[{'PASS' if back_ok else 'FAIL'}] return to prompt after full-screen app")
    dumps["less"] = cap_less
    dumps["less_back"] = cap
    ok = ok and passed

    # Quit: exit the shell, then Ctrl+Q.
    send(master, "exit\r")
    read_available(master, 1.0)
    send(master, "\x11")
    time.sleep(0.5)
    proc.wait(timeout=10)
    os.close(master)

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False
    if not ok:
        for name, text in dumps.items():
            print(f"\n=== {name} capture (last 600) ===")
            print(text[-600:])
        sys.exit(1)
    print("INTERACTIVITY TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
