#!/usr/bin/env python3
"""PTY E2E for the splash wordmark and reveal (card 040).

1. **Animated**: at 100x30 the ANSI Shadow wordmark rows and the tagline appear
   during the reveal, and the shell prompt follows.
2. **Fallback**: at 44 columns the compact ASCII art is drawn and no Unicode
   block glyph is used.
3. **Skip**: a key after the grace window ends the splash quickly (well under
   the animation's cap).
4. **Plain**: with stdout not a tty (and `TERM=dumb`) one plain `Basher v…` line
   is printed and the alternate screen is not entered first.

Stub-free: only the shell runs; the splash does not touch the network.
"""
import fcntl
import json
import os
import pty
import select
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


def make_clean_shell(config_home):
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\nunset PROMPT_COMMAND\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    """One Basher `--splash` instance at a fixed PTY size, scraped with pyte."""

    def __init__(self, width, height, config_home, config=None):
        self.width = width
        self.height = height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        # A minimal existing config keeps the first-run *wizard* out of the way,
        # so the splash is followed by the shell prompt (the thing we assert).
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        if config is None:
            config = {"llm": {"mode": "disabled"}}
        with open(os.path.join(config_home, "basher", "config.json"), "w") as f:
            f.write(json.dumps(config))
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(config_home)
        env["XDG_CONFIG_HOME"] = config_home
        env["XDG_STATE_HOME"] = os.path.join(config_home, "state")
        env["XDG_DATA_HOME"] = os.path.join(config_home, "data")
        env["LC_ALL"] = "C.UTF-8"
        env["LANG"] = "C.UTF-8"
        env.pop("NO_COLOR", None)
        env.pop("TMUX", None)
        env.pop("STY", None)
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN, "--splash"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            close_fds=True,
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)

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

    def wait_for(self, predicate, timeout=8.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def quit(self):
        if self.proc.poll() is not None:
            return
        self.send("\x11")
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def check(checks, name, ok, detail=""):
    checks.append((name, ok, detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {name}")
    if not ok and detail:
        print(f"       {detail}")


def main():
    checks = []
    if not os.path.isfile(BIN):
        print(f"release binary not found: {BIN}\nrun `cargo build --release` first")
        sys.exit(1)

    try:
        # ---- 1. Animated reveal + wordmark + tagline at a normal size. ----
        root = tempfile.mkdtemp(prefix="basher-smoke-splash-")
        session = Session(100, 30, root)
        art = session.wait_for(
            lambda s: "██████╗" in s.text() and "╚═════╝" in s.text(), timeout=5
        )
        check(checks, "animated: the ANSI Shadow wordmark appears", art, session.text()[-200:])
        tagline = session.wait_for(
            lambda s: "your terminal, with an AI in your corner." in s.text(), timeout=5
        )
        check(checks, "animated: the tagline fades in", tagline, session.text()[-200:])
        prompt = session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=10)
        check(checks, "animated: the shell starts after the splash", prompt, session.text()[-200:])
        # The startup banner: the wordmark stays above the prompt (the splash
        # settles into it rather than vanishing).
        session.pump(0.4)
        rows = session.rows()
        prompt_ys = [i for i, r in enumerate(rows) if "PROMPT>" in r]
        art_ys = [i for i, r in enumerate(rows) if "██████╗" in r]
        check(
            checks,
            "banner: the wordmark sits above the prompt after the splash",
            bool(prompt_ys) and bool(art_ys) and min(art_ys) < min(prompt_ys),
            "\n".join(rows),
        )
        session.quit()

        # ---- 6. A second start shows the banner again (every launch). ----
        session = Session(100, 30, root)
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=10)
        session.pump(0.4)
        check(
            checks,
            "banner: shows again on a second start (every launch)",
            "██████╗" in session.text(),
            session.text()[-200:],
        )
        session.quit()

        # ---- 7. ui.banner = never suppresses it. ----
        root = tempfile.mkdtemp(prefix="basher-smoke-splash-never-")
        session = Session(
            100,
            30,
            root,
            config={"llm": {"mode": "disabled"}, "ui": {"banner": "never"}},
        )
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=10)
        session.pump(0.4)
        check(
            checks,
            "banner: ui.banner=never suppresses the wordmark",
            "██████╗" not in session.text(),
            session.text()[-200:],
        )
        session.quit()

        # ---- 2. Narrow terminal: the compact ASCII art, no Unicode blocks. ----
        root = tempfile.mkdtemp(prefix="basher-smoke-splash-narrow-")
        session = Session(44, 24, root)
        ascii_art = session.wait_for(lambda s: "|_.__/" in s.text(), timeout=5)
        text = session.text()
        check(
            checks,
            "narrow: the compact ASCII art is drawn at 44 columns",
            ascii_art and "█" not in text,
            text[-200:],
        )
        session.quit()

        # ---- 3. A key after the grace window skips quickly. ----
        root = tempfile.mkdtemp(prefix="basher-smoke-splash-skip-")
        session = Session(100, 30, root)
        session.pump(0.6)  # past the 300 ms grace
        sent = time.time()
        session.send("x")
        prompt = session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=4)
        elapsed = time.time() - sent
        check(
            checks,
            "skip: a key after the grace ends the splash quickly",
            prompt and elapsed < 2.0,
            f"elapsed={elapsed:.2f}s",
        )
        session.quit()

        # ---- 4. Plain mode: no tty / TERM=dumb ⇒ one plain line, no alt screen. ----
        root = tempfile.mkdtemp(prefix="basher-smoke-splash-plain-")
        env = dict(os.environ)
        env["TERM"] = "dumb"
        env["XDG_CONFIG_HOME"] = root
        env.pop("NO_COLOR", None)
        proc = subprocess.Popen(
            [BIN, "--splash"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        _LIVE_PROCS.append(proc)
        time.sleep(1.5)
        proc.kill()
        out, _ = proc.communicate()
        line = out.find(b"Basher v")
        alt = out.find(b"\x1b[?1049h")
        check(
            checks,
            "plain: TERM=dumb prints one plain line and never enters the alt screen first",
            line != -1 and (alt == -1 or alt > line),
            out[:160],
        )
    finally:
        reap_children()

    failed = [c for c in checks if not c[1]]
    print(f"\n{len(checks)} checks, {'ALL PASSED' if not failed else 'FAILURES'}")
    if failed:
        sys.exit(1)
    print("SPLASH SMOKE TEST PASSED")


if __name__ == "__main__":
    main()
