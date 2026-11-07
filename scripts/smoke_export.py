#!/usr/bin/env python3
"""E2E for `:export` (task 024): the builtin writes a transcript file and
`:export clip` reports a clipboard notice.

No real LLM turns: a fixture session record is seeded in the sessions
directory (the `:export` file fallback), and two shell commands seed the
journal so the export must contain them in chronological order. The markdown
shape is carried by the unit tests; this run proves the wiring end to end:
file exists, has the basher header, contains the command lines, and the
clipboard path emits the OSC 52 escape.
"""
import fcntl
import glob
import json
import os
import pty
import select
import struct
import subprocess
import sys
import termios
import time
from datetime import datetime, timedelta, timezone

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


def seed_fixture_session():
    """Seed a session record (started an hour ago, updated now) so the
    `:export` file fallback has something to render."""
    sessions = os.path.expanduser("~/.config/basher/sessions")
    os.makedirs(sessions, exist_ok=True)
    started = (datetime.now(timezone.utc) - timedelta(hours=1)).isoformat()
    updated = datetime.now(timezone.utc).isoformat()
    record = {
        "id": "conv-e2e-export",
        "title": "export e2e",
        "started_at": started,
        "updated_at": updated,
        "model": "e2e",
        "read_only": False,
        "messages": [
            {"role": "user", "content": "hello export"},
            {"role": "assistant", "content": "hi from the export fixture"},
        ],
        "commands": [],
    }
    path = os.path.join(sessions, "conv-e2e-export.json")
    with open(path, "w") as f:
        json.dump(record, f)
    return path


def main():
    if not os.path.exists(BIN):
        print(f"binary not found: {BIN} (run `cargo build --release` first)")
        sys.exit(1)

    seed_fixture_session()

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

    # Let the shell start.
    read_available(master, 2.5)

    ok = True
    dumps = {}

    # Seed the journal with two shell commands.
    send(master, "echo export_e2e_one\r")
    read_available(master, 1.2)
    send(master, "echo export_e2e_two\r")
    read_available(master, 1.2)

    # :export writes the transcript file and reports its path.
    send(master, ":export\r")
    cap = read_available(master, 3.0).decode(errors="replace")
    notice = "exported to" in cap
    print(f"[{'PASS' if notice else 'FAIL'}] :export notice (full path)")
    dumps["export"] = cap
    ok = ok and notice

    # The file must exist in the home dir with the header and the
    # journal-seeded command lines (chronological interleave).
    files = glob.glob(os.path.expanduser("~/basher-session-*.md"))
    newest = max(files, key=os.path.getmtime) if files else None
    content = open(newest).read() if newest else ""
    file_ok = newest is not None and "Basher session: export e2e" in content
    one_ok = "export_e2e_one" in content
    two_ok = "export_e2e_two" in content
    order_ok = one_ok and two_ok and content.find("export_e2e_one") < content.find("export_e2e_two")
    print(f"[{'PASS' if file_ok else 'FAIL'}] export file exists with the basher session header")
    print(f"[{'PASS' if one_ok and two_ok else 'FAIL'}] file contains the journal command lines")
    print(f"[{'PASS' if order_ok else 'FAIL'}] command lines in chronological order")
    dumps["file"] = content
    ok = ok and file_ok and one_ok and two_ok and order_ok

    # :export clip reports the clipboard and emits the OSC 52 escape.
    send(master, ":export clip\r")
    cap_clip = read_available(master, 3.0)
    clip_notice = b"clipboard" in cap_clip
    osc = b"\x1b]52;c;" in cap_clip
    print(f"[{'PASS' if clip_notice else 'FAIL'}] :export clip notice")
    print(f"[{'PASS' if osc else 'FAIL'}] OSC 52 escape emitted")
    dumps["clip"] = cap_clip.decode(errors="replace")
    ok = ok and clip_notice and osc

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
            print(f"\n=== {name} (last 800) ===")
            print(text[-800:])
        sys.exit(1)
    print("EXPORT E2E PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
