#!/usr/bin/env python3
"""PTY probe for DC-114 / card 165: the settings sub-flows render as ordinary
panel rows, not a separate mini-app.

One session: open `:settings`, enter the page-fetching sub-flow. Checks:

  1. The chooser is the panel body — the panel title ("basher — settings")
     persists and the three fetch options are rows in it.
  2. One legend, no bare-key dialect: the panel's footer legend is shown and
     there is no `(s)`, no `c — connect`, and no `Ctrl+T` anywhere.
  3. The connect screen keeps its two field rows (Address, API key — the
     address is one full URL field, no port row).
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

    def focused(self, needle):
        """True when a row carries the focus marker `>` before `needle`."""
        for r in self.rows():
            if needle in r and ">" in r and r.index(">") < r.index(needle):
                return True
        return False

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
        # Walk down until the page-fetching row is focused, then open it.
        for _ in range(40):
            if session.focused("Page fetching"):
                break
            session.send("\x1b[B")
            session.pump(0.15)
        session.send("\r")
        in_subflow = session.wait_for(
            lambda s: "how should Basher fetch pages?" in s.text(), timeout=10
        )
        checks.append(
            ("setup: the page-fetching row opens the sub-flow in the panel",
             opened and in_subflow, session.text()[-400:])
        )

        # 1. The chooser is the panel body: the panel title persists and the
        #    three options are rows in it.
        rows = session.rows()
        option_labels = (
            "Let Basher install its own fetcher",
            "Connect to a crawl4ai server",
            "Don't fetch pages",
        )
        options_present = all(any(lbl in r for r in rows) for lbl in option_labels)
        checks.append(
            ("1: the chooser renders as panel rows (title persists)",
             "basher — settings" in session.text() and options_present,
             "\n".join(rows[:16]))
        )

        # 2. One legend, no bare-key dialect.
        text = session.text()
        no_bare = (
            "Ctrl+T" not in text
            and "(s)" not in text
            and "— s ·" not in text
            and "c — connect" not in text
        )
        checks.append(
            ("2: one legend; no bare `s`/`c` and no `Ctrl+T`",
             no_bare and "Enter choose / continue" in text,
             text[-400:])
        )

        # 3. The connect screen: the two field rows (Address + API key).
        for _ in range(6):
            if session.focused("Connect to a crawl4ai server"):
                break
            session.send("\x1b[B")
            session.pump(0.15)
        session.send("\r")
        on_connect = session.wait_for(
            lambda s: "connect to a crawl4ai server" in s.text()
            and "Address" in s.text(),
            timeout=10,
        )
        screen = session.text()
        has_fields = "Address" in screen and "API key" in screen and "Port:" not in screen
        checks.append(
            ("3: the connect screen keeps its two field rows",
             on_connect and has_fields, screen[-400:])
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
