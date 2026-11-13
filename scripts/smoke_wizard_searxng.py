#!/usr/bin/env python3
"""PTY E2E for the wizard's web-search setup on a BARE machine (task 039).

Reproduces the owner's stuck-on-a-new-machine complaint and proves the
wizard is robust and web search is optional, end to end:

  1. Basher runs in a simulated bare environment: a fresh temp HOME with
     empty XDG dirs and a PATH that contains NO docker, NO uv, NO git and
     NO curl (the sidecar bootstrap needs curl, so no sidecar uv exists
     either — the deterministic "nothing available" case).
  2. The wizard runs with a no-config first launch: Welcome → LLM (No AI
     mode, no HTTP, no sidecar) → Tools → "Set up SearXNG…" → detection.
  3. Detection can end in one of three phases, and EVERY phase must offer
     a way out:
       - Found (a SearXNG happens to be running on this host's 8888/8080):
         the hint line offers `s — skip`;
       - Choosing (docker or uv+git exist): the explicit option
         "Skip — no web search (s)" is listed;
       - Failed (the bare case here: neither docker nor uv): the message
         names what is missing AND the way out ("press s to skip web
         search") — the old dead end is gone.
  4. `s` skips: the sub-flow closes, the Tools rows are back, the Review
     screen shows "SearXNG: off", the app starts, Ctrl+Q exits 0, and the
     saved config has `llm.mode: "disabled"` and `tools.searxng.enabled:
     false`.

No real LLM calls (No AI mode), no network installs (nothing runs).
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
        # Absolute /bin/bash: the simulated PATH is empty.
        f.write(f"#!/bin/bash\nexec /bin/bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    """One Basher instance at 80x24 in a bare-machine environment."""

    def __init__(self, root, wrapper):
        width, height = 80, 24
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        home = os.path.join(root, "home")
        config_home = os.path.join(root, "config")
        state_home = os.path.join(root, "state")
        data_home = os.path.join(root, "data")
        bindir = os.path.join(root, "bin")
        for d in (home, config_home, state_home, data_home, bindir):
            os.makedirs(d, exist_ok=True)
        self.config_home = config_home
        # The bare simulation: nothing inherited, no tools on PATH.
        env = {
            "HOME": home,
            "XDG_CONFIG_HOME": config_home,
            "XDG_STATE_HOME": state_home,
            "XDG_DATA_HOME": data_home,
            "PATH": bindir,
            "SHELL": wrapper,
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
        }
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN, "--wizard"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            close_fds=True,
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)
        # The first-launch splash plays before the wizard and auto-
        # dismisses; no keys may be sent while it is up (they would be
        # forwarded to the shell as type-ahead).
        self.pump(6.0)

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

    def text(self):
        return "\n".join(self.screen.display[i].rstrip() for i in range(24))

    def wait_for(self, predicate, timeout=20.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def exit_code(self):
        try:
            return self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            return None


def main():
    root = tempfile.mkdtemp(prefix="basher-smoke-wizard-searxng-")
    wrapper = make_clean_shell(root)
    session = Session(root, wrapper)
    checks = []
    try:
        # ---- 1. The wizard starts (after the first-launch splash). ----
        welcome = session.wait_for(
            lambda s: "about a minute" in s.text(), timeout=20
        )
        checks.append(
            ("wizard: the Welcome screen is up (the splash auto-dismissed)",
             welcome, session.text()[-400:])
        )

        # ---- 2. LLM screen: choose "No AI" (no HTTP, no sidecar). ----
        session.send("\r")  # Welcome → LLM
        llm_up = session.wait_for(
            lambda s: "OpenAI-compatible" in s.text() and "Mode" in s.text(),
            timeout=8,
        )
        checks.append(("llm: the LLM screen is up (Mode row visible)", llm_up,
                       session.text()[-400:]))
        # The three honest modes cycle in one direction: endpoint → local →
        # no AI, so reaching "No AI" takes two presses.
        session.send("\x1b[D")  # Left → local model
        session.pump(0.3)
        session.send("\x1b[D")  # Left → No AI
        session.pump(0.3)
        session.send("\r")  # No AI advances without fields → Tools

        # ---- 3. Tools screen: open the SearXNG setup. ----
        tools_up = session.wait_for(
            lambda s: "Set up web search" in s.text() and "Open Terminal" in s.text(),
            timeout=8,
        )
        checks.append(
            ("tools: the screen shows Open Terminal and the web-search setup row",
             tools_up, session.text()[-400:])
        )
        # From Continue (row 5) up past the page-fetching rows to the
        # web-search setup row (row 2).
        for _ in range(3):
            session.send("\x1b[A")
            session.pump(0.2)
        session.send("\r")  # Enter on the setup row → detection

        # ---- 4. Detection reaches the decision screen — never stuck. ----
        # The Detecting phase itself can legitimately complete before the
        # screen is sampled (a closed port refuses instantly), so only the
        # decision screen is asserted; the transient phase is awaited, not
        # required.
        session.wait_for(
            lambda s: "checking for a running SearXNG" in s.text(), timeout=8
        )
        mode = session.wait_for(
            lambda s: "Where should web search come from?" in s.text(), timeout=20
        )
        checks.append(
            ("setup: detection reached the web-search decision screen "
             "(never stuck)", mode, session.text()[-400:])
        )

        # ---- 5. The decision screen lists the ways forward. ----
        text = session.text()
        checks.append(
            ("setup: the screen offers connect, a private install, and off",
             "Connect to an instance" in text
             and "Let Basher install and run its own SearXNG" in text
             and "Turn web search off" in text,
             text[-400:])
        )
        checks.append(
            ("setup: the footer offers the skip from any phase",
             "skip web search" in text,
             text[-400:])
        )

        # ---- 6. `s` skips: the sub-flow closes, the Tools rows are back. ----
        session.send("s")
        back = session.wait_for(
            lambda s: "Set up web search" in s.text()
            and "Where should web search come from?" not in s.text(),
            timeout=8,
        )
        checks.append(
            ("skip: `s` closes the sub-flow and returns to the Tools rows",
             back, session.text()[-400:])
        )

        # ---- 7. Continue: Tools (row 0) → Prefs → Review → Done. ----
        session.send("\x1b[A")  # Up: setup row → web-search row
        session.pump(0.2)
        session.send("\x1b[A")  # Up: → Open Terminal row
        session.pump(0.2)
        session.send("\r")  # Enter on the required row → Prefs
        # "Appearance" and "Review" also appear in the step bar, so match each
        # screen's own body text: the Prefs note, then the Review action.
        prefs = session.wait_for(
            lambda s: "Text width, the AI, and every tool" in s.text(), timeout=8
        )
        session.send("\r")  # → Review
        review = session.wait_for(
            lambda s: "Save and launch" in s.text(), timeout=8
        )
        checks.append(("flow: Prefs and Review are reached", prefs and review,
                       session.text()[-400:]))
        checks.append(
            ("review: the summary shows SearXNG: off",
             "SearXNG: off" in session.text(), session.text()[-400:])
        )
        session.send("\r")  # → Done
        done = session.wait_for(lambda s: "You're all set" in s.text(), timeout=8)
        checks.append(("flow: the Done screen is up", done, session.text()[-400:]))

        # ---- 8. Finish: the app starts, Ctrl+Q exits cleanly. ----
        session.send("\r")
        # "PROMPT>" without the trailing space: text() rstrips each row.
        app_up = session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=20)
        checks.append(
            ("finish: the app starts after the wizard (the shell prompt is up)",
             app_up, session.text()[-400:])
        )
        session.send("\x11")  # Ctrl+Q
        code = session.exit_code()
        checks.append(("exit: Ctrl+Q exits with status 0", code == 0,
                       f"exit code: {code}"))
    finally:
        if session.proc.poll() is None:
            session.proc.kill()
        os.close(session.master)

    # ---- 9. The saved config: No AI, web search off. ----
    config_path = os.path.join(session.config_home, "basher", "config.json")
    saved = None
    if os.path.isfile(config_path):
        with open(config_path) as f:
            saved = json.load(f)
    checks.append(
        ("config: saved with llm.mode \"disabled\"",
         bool(saved) and saved.get("llm", {}).get("mode") == "disabled",
         json.dumps(saved.get("llm", {})) if saved else "no config file")
    )
    checks.append(
        ("config: saved with tools.searxng.enabled false",
         bool(saved)
         and saved.get("tools", {}).get("searxng", {}).get("enabled") is False,
         json.dumps(saved.get("tools", {}).get("searxng", {})) if saved
         else "no config file")
    )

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
    print("\nWIZARD-WEB-SEARCH SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
