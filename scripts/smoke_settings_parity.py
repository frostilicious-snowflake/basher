#!/usr/bin/env python3
"""PTY E2E for settings/wizard parity (task 059, DC-050).

The owner's report: "the settings page doesn't let me change all the things the
wizard does … no way to set up url fetching". This drives the permanent
settings panel (`:settings`) in a real interactive session, against a stub
crawl4ai server, and proves the page-fetching path works end to end:

  A. `:settings` opens the panel, and every parity row is on it (Web search,
     Page fetching — one row each, the switch and the way in — Notes, Memory cwd
     scoping, Splash intro, Text width). The section headings carry their state,
     the section bar is gone, the AI fields are hidden while the assistant is
     off, and the terminal is a note rather than a row (task 075, DC-064).
  B. The "Page fetching" row opens the shared page-fetching sub-flow, the
     chooser leads to the connect screen, and a passing test returns to the
     panel.
  C. The connect test runs the real `POST /md` contract against the stub (not a
     `/health` probe).
  D. Saving from the panel writes the new `tools.fetch` config to the file —
     the config reaches `tools.fetch`.

Stub only: no real crawl4ai server, no real install (the managed path is not
driven here; the connect path is).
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
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pyte

BIN = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

_LIVE_PROCS = []

DOWN = "\x1b[B"
ENTER = "\r"
BACKSPACE = "\x7f"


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


class Crawl4aiHandler(BaseHTTPRequestHandler):
    """Answers the real page-fetching contract: `POST /md` with a crawl4ai
    shaped JSON body. `/health` also answers, to prove the test does not rely
    on it."""

    def log_message(self, *args):  # noqa: A003
        pass

    def _json(self, code, payload):
        body = json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path.rstrip("/").endswith("/health"):
            self._json(200, {"status": "ok"})
            return
        self._json(404, {"error": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        if self.path.rstrip("/").endswith("/md"):
            self._json(
                200,
                {
                    "success": True,
                    "url": "https://example.com",
                    "markdown": "# hi\n\nexample",
                },
            )
            return
        self._json(404, {"error": "no /md here"})


class StubCrawl4ai:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Crawl4aiHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def stop(self):
        self.httpd.shutdown()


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
    column 3 — one in from the panel's frame border; the label starts at
    column 5). `""` when a bottom button holds the focus (buttons carry no
    row marker)."""
    for row in session.screen.display:
        if len(row) > 5 and row[3] == ">" and row[5:].strip():
            return row[5:].strip()
    return ""


def step_down_until(session, needle, max_steps=25):
    for _ in range(max_steps):
        if needle in focused_label(session):
            return True
        session.send(DOWN)
        session.pump(0.15)
    return needle in focused_label(session)


def clear_field(session, times=30):
    session.send(BACKSPACE * times)
    session.pump(0.3)


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-settings-parity-")
    stub = StubCrawl4ai()
    base = f"http://127.0.0.1:{stub.port}"
    session = None
    try:
        # 100×40: tall enough that all four section headings (AI / Tools /
        # Appearance / General) are on screen at once. The panel outgrew the
        # old 30-row fixture (Animations sub-rows, banner, approval policy),
        # so `General` fell below the fold and A3's simultaneous wait for every
        # heading timed out — not a broken fixture (task 134: BR-010's framing
        # was wrong; the headings do carry their state).
        session = Session(
            os.path.join(root, "s"),
            100,
            40,
            {
                "llm": {"mode": "disabled"},
                "tools": {"fetch": {"enabled": False}},
                "ui": {"splash": False},
            },
        )

        # ---- A: the panel opens with every parity row. ----
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send(":settings\r")
        opened = session.wait_for(
            lambda s: "basher — settings" in s.text(), timeout=15
        )
        checks.append(
            ("A1: :settings opens the permanent panel", opened, session.text()[-200:])
        )
        # The assistant is off in this fixture, so the endpoint fields are
        # hidden (item 5) and each tool is a single row (items 3 and 8).
        expected_rows = [
            "Web search",
            "Page fetching",
            "Notes",
            "Memory cwd scoping",
            "Splash intro",
            "Text width",
        ]
        text = session.text()
        missing = [label for label in expected_rows if label not in text]
        checks.append(
            (
                "A2: every parity row is on the panel",
                not missing,
                f"missing: {missing}",
            )
        )
        checks.append(
            (
                "A2b: the assistant is off, so no endpoint fields are drawn",
                "Endpoint" not in text and "API key" not in text,
                session.text()[-200:],
            )
        )
        checks.append(
            (
                "A2c: the terminal is a note, not an unreachable row",
                "Open Terminal is always available" in text
                and "✓ required" not in text,
                session.text()[-200:],
            )
        )

        # ---- A3: the headings carry the state; the section bar is gone ----
        # (task 075, DC-064 — items 6 and 9 of the owner's report: the bar
        # duplicated the titles and highlighted "General" on an Up press).
        # The 100×40 fixture shows all four headings at once, so this asserts
        # their states directly rather than depending on a scroll position
        # (task 134). Each heading renders as `{title} — {state}` (DC-064); a
        # heading that lost its state is the bare title and fails here.
        overview = session.wait_for(
            lambda s: "AI — off" in s.text()
            and "Tools —" in s.text()
            and "Appearance —" in s.text()
            and "General —" in s.text(),
            timeout=8,
        )
        checks.append(
            (
                "A3: every section heading carries its state (no section bar)",
                overview
                and "AI endpoint" not in session.text()
                and "Tools 3 on" not in session.text(),
                session.text()[-200:],
            )
        )

        # `?` opens the key legend; any key closes it.
        session.send("?")
        session.pump(0.4)
        help_up = "any key closes" in session.text() and "search the rows" in session.text()
        session.send("x")
        session.pump(0.3)
        checks.append(
            (
                "A4: ? opens the key legend and any key closes it",
                help_up and "any key closes" not in session.text(),
                session.text()[-200:],
            )
        )

        # `/` filters the rows; Enter lands on the first match.
        session.send("/")
        session.pump(0.3)
        session.send("theme")
        filtered = session.wait_for(
            lambda s: "filter: theme" in s.text(), timeout=5
        )
        session.send(ENTER)
        landed = session.wait_for(
            lambda s: focused_label(s).startswith("Theme"), timeout=5
        )
        checks.append(
            (
                "A5: / filters the rows and Enter lands on the match",
                filtered and landed,
                session.text()[-200:],
            )
        )
        # Esc clears the applied filter before it would cancel the panel.
        session.send("\x1b")
        session.pump(0.4)
        cleared = "filter: theme" not in session.text()
        checks.append(
            ("A6: Esc clears the applied filter", cleared, session.text()[-200:])
        )

        # ---- B: the action row opens the shared sub-flow. ----
        reached = step_down_until(session, "Page fetching")
        session.send(ENTER)
        session.pump(0.5)
        subflow = session.wait_for(
            lambda s: "how should Basher fetch pages?" in s.text(), timeout=10
        )
        checks.append(
            (
                "B1: the page-fetching row opens the shared sub-flow",
                reached and subflow,
                session.text()[-200:],
            )
        )

        # The chooser: move to "Connect to a crawl4ai server…" and Enter.
        session.send(DOWN)
        session.pump(0.3)
        session.send(ENTER)
        session.pump(0.5)
        on_connect = session.wait_for(
            lambda s: "connect to a crawl4ai server" in s.text(), timeout=10
        )
        checks.append(
            ("B2: the chooser leads to the connect screen", on_connect, session.text()[-200:])
        )

        # Type the stub's address — one field, the whole URL.
        clear_field(session, 30)
        session.send(base)
        session.pump(0.3)
        session.send(ENTER)  # address -> API key
        session.pump(0.3)

        # ---- C: the connect test runs the real POST /md. ----
        # DC-114: no `Ctrl+T` — the debounced probe fires on the next tick.
        tested = session.wait_for(
            lambda s: "fetched example.com" in s.text() and "✓" in s.text(),
            timeout=15,
        )
        checks.append(
            (
                "C1: the connect test runs the real POST /md against the stub",
                tested,
                session.text()[-260:],
            )
        )

        # Enter accepts the tested server (Success); Enter closes the sub-flow.
        session.send(ENTER)
        session.pump(0.4)
        used = session.wait_for(lambda s: "page fetching is ready" in s.text(), timeout=10)
        checks.append(
            ("B3: a passing test is accepted (Success screen)", used, session.text()[-200:])
        )
        session.send(ENTER)
        closed = session.wait_for(
            lambda s: "how should Basher fetch pages?" not in s.text()
            and "connect to a crawl4ai server" not in s.text()
            and "basher — settings" in s.text(),
            timeout=10,
        )
        checks.append(
            ("B4: Enter on Success returns to the panel", closed, session.text()[-160:])
        )

        # ---- D: Save (walk to the Save button: no row marker). ----
        for _ in range(30):
            if focused_label(session) == "":
                break
            session.send(DOWN)
            session.pump(0.15)
        session.send(ENTER)
        saved = session.wait_for(
            lambda s: "basher — settings" not in s.text() and "PROMPT>" in s.text(),
            timeout=10,
        )
        checks.append(
            ("D1: Save closes the panel back to the prompt", saved, session.text()[-200:])
        )

        with open(session.config_path) as f:
            saved_config = json.load(f)
        fetch = saved_config.get("tools", {}).get("fetch", {})
        checks.append(
            (
                "D2: the saved config reaches tools.fetch",
                bool(fetch.get("enabled")) and fetch.get("base_url") == base,
                json.dumps(fetch),
            )
        )
    finally:
        if session is not None:
            session.quit()
        stub.stop()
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
    print("\nSETTINGS-PARITY SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
