#!/usr/bin/env python3
"""PTY E2E for the cached-model delete row (task 094).

The owner asked for a way to delete the cached Gemma models — the multi-GB
GGUFs (and the `.part` files an interrupted download leaves) that live under
`<state>/llama/models`. The permanent surface is the settings panel's AI
section, which only exists in the managed local-model mode.

This drives a real interactive session against an isolated HOME/XDG tree,
pre-seeding the model cache with a complete GGUF and a partial download, and
proves end to end that:

  A. In local mode the panel shows a "Cached models" row carrying the total
     cached size.
  B. One Enter *arms* the deletion (nothing is deleted, the row asks for a
     second Enter); an arrow key cancels an armed confirmation.
  C. A second Enter deletes every cached file, the row reports the bytes
     freed, and the directory is empty on disk.
  D. Esc closes the panel back to the prompt.

Isolated state only: the real `~/Library/Application Support/basher` cache is
never touched (`XDG_STATE_HOME`/`XDG_CONFIG_HOME`/`XDG_DATA_HOME` point at the
temp root).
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

BIN = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

_LIVE_PROCS = []

DOWN = "\x1b[B"
UP = "\x1b[A"
ENTER = "\r"
ESC = "\x1b"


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
    """An interactive basher session (not --wizard) over a PTY."""

    def __init__(self, root, width, height, config):
        self.width, self.height = width, height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        self.config_path = os.path.join(config_home, "basher", "config.json")
        with open(self.config_path, "w") as f:
            f.write(json.dumps(config))
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(root)
        env["XDG_CONFIG_HOME"] = config_home
        env["XDG_STATE_HOME"] = os.path.join(root, "state")
        env["XDG_DATA_HOME"] = os.path.join(root, "data")
        env["NO_PROXY"] = "127.0.0.1,localhost"
        env["no_proxy"] = "127.0.0.1,localhost"
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0)
        )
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
        self.send("\x11")
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        os.close(self.master)


def focused_label(session):
    """The label of the focused panel row (the renderer marks it with `>` at
    column 2; the label starts at column 4)."""
    for row in session.screen.display:
        if len(row) > 4 and row[2] == ">" and row[4:].strip():
            return row[4:].strip()
    return ""


def step_down_until(session, needle, max_steps=30):
    for _ in range(max_steps):
        if needle in focused_label(session):
            return True
        session.send(DOWN)
        session.pump(0.15)
    return needle in focused_label(session)


def model_files(models_dir):
    if not os.path.isdir(models_dir):
        return []
    return [n for n in os.listdir(models_dir)]


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-cache-delete-")
    models_dir = os.path.join(root, "state", "basher", "llama", "models")
    os.makedirs(models_dir, exist_ok=True)
    # A complete GGUF (2 MB) plus the `.part` of an interrupted download (1 MB):
    # the row must count both, and the delete must clear both.
    complete = os.path.join(models_dir, "gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf")
    partial = os.path.join(models_dir, "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf.part")
    with open(complete, "wb") as f:
        f.write(b"\0" * 2_000_000)
    with open(partial, "wb") as f:
        f.write(b"\0" * 1_000_000)

    session = None
    try:
        session = Session(
            root,
            100,
            30,
            {
                "llm": {"mode": "native", "local_model": "gemma-4-e4b"},
                "ui": {"splash": False},
            },
        )

        # ---- A: the panel shows the cached-model row with its size. ----
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send(":settings\r")
        opened = session.wait_for(
            lambda s: "basher — settings" in s.text(), timeout=15
        )
        checks.append(
            ("A1: :settings opens the panel in local mode", opened, session.text()[-200:])
        )
        visible = session.wait_for(lambda s: "Cached models" in s.text(), timeout=8)
        checks.append(
            (
                "A2: the panel shows the Cached models row",
                visible and "3 MB" in session.text(),
                session.text()[-260:],
            )
        )

        # ---- B: one Enter arms; an arrow cancels. ----
        reached = step_down_until(session, "Cached models")
        session.send(ENTER)
        session.pump(0.5)
        armed = session.wait_for(
            lambda s: "press Enter again" in s.text(), timeout=8
        )
        checks.append(
            (
                "B1: the first Enter arms the deletion (nothing deleted)",
                reached and armed and len(model_files(models_dir)) == 2,
                session.text()[-260:],
            )
        )
        session.send(DOWN)
        session.pump(0.5)
        disarmed = session.wait_for(
            lambda s: "press Enter again" not in s.text(), timeout=5
        )
        checks.append(
            (
                "B2: an arrow key cancels an armed confirmation",
                disarmed and len(model_files(models_dir)) == 2,
                session.text()[-260:],
            )
        )

        # ---- C: the second Enter deletes every cached file. ----
        session.send(UP)
        session.pump(0.3)
        session.send(ENTER)  # arm again
        session.pump(0.4)
        session.send(ENTER)  # confirm
        deleted = session.wait_for(
            lambda s: "freed" in s.text(), timeout=10
        )
        remained = model_files(models_dir)
        checks.append(
            (
                "C1: the second Enter frees the cache and reports it",
                deleted and not remained,
                f"remaining: {remained}; screen: {session.text()[-200:]}",
            )
        )
        checks.append(
            (
                "C2: the row now reads none",
                "none" in session.text(),
                session.text()[-200:],
            )
        )

        # ---- D: Esc closes the panel. ----
        session.send(ESC)
        closed = session.wait_for(
            lambda s: "basher — settings" not in s.text() and "PROMPT>" in s.text(),
            timeout=10,
        )
        checks.append(
            ("D1: Esc closes the panel back to the prompt", closed, session.text()[-200:])
        )
    finally:
        if session is not None:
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
    print("\nMODEL-CACHE-DELETE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
