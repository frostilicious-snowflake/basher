#!/usr/bin/env python3
"""PTY probe for task 071: the settings sub-flow rows stop colliding.

One session: open `:settings`, enter the page-fetching sub-flow. Checks:

  1. Each mode option's note sits on the row directly below its label, and
     the next option starts two rows further down — no note lands on the
     next line's row (the old garble).
  2. No `URL: …` meta line and no internal endpoint (`/md`) in the copy.
  3. The connect screen keeps its two fields (Address, API key — the port
     row is gone, the address is one full URL field) and the plain "not
     tested yet (Ctrl+T)" status.
"""
import fcntl
import json
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time

import pyte

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher")

_LIVE_PROCS = []


def reap_children():
    for proc in _LIVE_PROCS:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass


def make_clean_shell(root):
    rc = os.path.join(root, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\nunset PROMPT_COMMAND\n")
    wrapper = os.path.join(root, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec /bin/bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    def __init__(self, root, width, height):
        self.width, self.height = width, height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        with open(os.path.join(config_home, "basher", "config.json"), "w") as f:
            f.write(
                json.dumps(
                    {
                        "llm": {"mode": "disabled"},
                        "tools": {"fetch": {"enabled": False}},
                        "ui": {"splash": False},
                    }
                )
            )
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(root)
        env["XDG_CONFIG_HOME"] = config_home
        env["XDG_STATE_HOME"] = os.path.join(root, "state")
        env["XDG_DATA_HOME"] = os.path.join(root, "data")
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN], stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)
        self.pump(5.0)

    def pump(self, duration):
        end = time.time() + duration
        while time.time() < end:
            ready, _, _ = select.select([self.master], [], [], 0.05)
            if not ready:
                continue
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                return
            if not chunk:
                return
            self.stream.feed(chunk)

    def send(self, text):
        os.write(self.master, text.encode())

    def rows(self):
        return [self.screen.display[i].rstrip() for i in range(self.height)]

    def text(self):
        return "\n".join(self.rows())

    def wait_for(self, predicate, timeout=25.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def quit(self):
        self.send("\x1b")
        time.sleep(0.3)
        self.send("\x11")
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        os.close(self.master)


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-probe-subflow-")
    session = Session(os.path.join(root, "s"), 100, 30)
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send(":settings\r")
        opened = session.wait_for(lambda s: "basher — settings" in s.text(), timeout=10)
        # Walk down until the page-fetching setup row is focused (the panel
        # marks the focused row with `>` at column 2), then open the
        # sub-flow.
        for _ in range(40):
            if any(
                len(r) > 4 and r[2] == ">" and "Set up page fetching" in r
                for r in session.rows()
            ):
                break
            session.send("\x1b[B")
            session.pump(0.15)
        session.send("\r")
        in_subflow = session.wait_for(lambda s: "basher — page fetching" in s.text(), timeout=10)
        checks.append(
            ("setup: the sub-flow opens", opened and in_subflow, session.text())
        )

        # 1. Option/notes layout: every option label is followed by its note
        # row, and the next option label is exactly two rows below.
        rows = session.rows()
        option_rows = [
            i for i, r in enumerate(rows) if re.match(r"^\s*[> ] (Let Basher|Connect to|Don't)", r)
        ]
        pairs_ok = True
        detail = []
        for idx, i in enumerate(option_rows):
            label = rows[i]
            note = rows[i + 1] if i + 1 < len(rows) else ""
            if not note.strip() or note.strip().startswith(("Let Basher", "Connect to", "Don't")):
                pairs_ok = False
                detail.append(f"label row {i} {label!r} has no note row")
                continue
            if idx + 1 < len(option_rows):
                if option_rows[idx + 1] != i + 2:
                    pairs_ok = False
                    detail.append(
                        f"option at {i} + next at {option_rows[idx + 1]} (expected {i + 2})"
                    )
        checks.append(
            ("1: each option's note owns the row below; the next option is 2 rows down",
             pairs_ok and len(option_rows) == 3,
             f"option rows: {option_rows}; {detail}; screen:\n" + "\n".join(rows[:16]))
        )

        # 2. No URL: meta line, no /md jargon on the chooser.
        chooser_text = session.text()
        checks.append(
            ("2: no `URL:` line and no `/md` jargon in the sub-flow",
             "URL:" not in chooser_text and "/md" not in chooser_text,
             chooser_text[:500])
        )

        # 3. The connect screen: the two fields (address + API key, no port)
        #    and the plain untested status.
        session.send("\x1b[B")  # down to "Connect to a crawl4ai server…"
        session.pump(0.15)
        session.send("\r")
        connect = session.wait_for(lambda s: "connect to a crawl4ai server" in s.text(), timeout=10)
        screen = session.text()
        has_fields = all(lab in screen for lab in ("Address:", "API key:")) and "Port:" not in screen
        untested_plain = (
            "not tested yet (Ctrl+T)" in screen and "/md" not in screen and "URL:" not in screen
        )
        checks.append(
            ("3: the connect screen keeps its fields and plain copy",
             connect and has_fields and untested_plain,
             screen[:600])
        )
    finally:
        session.quit()
        shutil.rmtree(root, ignore_errors=True)

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nSUBFLOW PROBE PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
