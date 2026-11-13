#!/usr/bin/env python3
"""PTY E2E for the wizard's page-fetching setup (task 053).

Reproduces the owner's report — "the wizard doesn't let me set up page
fetching: it stays on off and I can't move the cursor to it" — and proves the
whole route works, end to end, against a **local stub crawl4ai** (hermetic: no
network, no installs):

  1. the Tools screen shows the page-fetching state row and its action row;
  2. the state row is *reachable* (the cursor marker lands on it — it was drawn
     with the focus marker hard-coded off) and it is informational, not a
     phantom toggle with an arrow affordance;
  3. Enter on it opens the sub-flow, which offers both routes: Basher's own
     fetcher **and** a crawl4ai server;
  4. the connect screen has an **Address** row (the whole URL — scheme, port,
     path — in one field) plus the **API key** row (a token is what a real
     deployment wants), Ctrl+T tests the real contract (`POST /md`, not
     `/health` — a server that answers only /health must not read as ready),
     and the token is forwarded;
  5. "Use this server" saves `tools.fetch = {enabled: true, managed: false,
     base_url, api_key}` — and a *wrong* token is reported as such.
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

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher")
_LIVE_PROCS = []
TOKEN = "homelab_secret_token"


def reap_children():
    for proc in _LIVE_PROCS:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


class StubHandler(BaseHTTPRequestHandler):
    """A crawl4ai-shaped server: /md with a bearer, and /health without one."""

    def log_message(self, *args):  # noqa: A003
        pass

    def _json(self, status, payload):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/health"):
            return self._json(200, {"status": "ok", "endpoint": "/md"})
        return self._json(404, {"detail": "Not Found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        if not self.path.startswith("/md"):
            return self._json(404, {"detail": "Not Found"})
        if self.headers.get("authorization") != f"Bearer {TOKEN}":
            return self._json(401, {"detail": "Unauthorized"})
        return self._json(
            200,
            {"success": True, "url": "https://example.com", "markdown": "# hi"},
        )


class StubCrawl4ai:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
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
    def __init__(self, root, wrapper):
        width, height = 90, 26
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        self.height = height
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        self.config_home = config_home
        for name in ("home", "state", "data", "bin"):
            os.makedirs(os.path.join(root, name), exist_ok=True)
        env = {
            "HOME": os.path.join(root, "home"),
            "XDG_CONFIG_HOME": config_home,
            "XDG_STATE_HOME": os.path.join(root, "state"),
            "XDG_DATA_HOME": os.path.join(root, "data"),
            "PATH": os.path.join(root, "bin"),
            "SHELL": wrapper,
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
        }
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN, "--wizard"], stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)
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

    def rows(self):
        return [self.screen.display[i].rstrip() for i in range(self.height)]

    def text(self):
        return "\n".join(self.rows())

    def wait_for(self, predicate, timeout=20.0, interval=0.2):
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


def main():
    root = tempfile.mkdtemp(prefix="basher-smoke-wizard-fetch-")
    stub = StubCrawl4ai()
    session = Session(root, make_clean_shell(root))
    checks = []
    try:
        session.wait_for(lambda s: "about a minute" in s.text(), timeout=20)
        session.send("\r")  # Welcome → LLM
        session.wait_for(lambda s: "OpenAI-compatible" in s.text(), timeout=10)
        # The modes cycle in one direction (endpoint → local → no AI), so two
        # presses reach "No AI".
        session.send("\x1b[D")  # → local model
        session.pump(0.3)
        session.send("\x1b[D")  # → No AI
        session.pump(0.3)
        session.send("\r")  # → Tools
        tools_up = session.wait_for(
            lambda s: "Page fetching" in s.text() and "Set up page fetching" in s.text(),
            timeout=10,
        )
        checks.append(
            ("tools: the page-fetching state row and its action row are shown",
             tools_up, session.text()[-400:])
        )

        # ---- the state row is reachable (the reported bug) ----
        # Focus starts on Continue: Up → the fetch action row, Up → its state
        # row (which used to be drawn with the focus marker hard-coded off).
        session.send("\x1b[A")
        session.pump(0.3)
        session.send("\x1b[A")
        session.pump(0.3)
        focused = session.rows()
        state_row = next((r for r in focused if "Page fetching" in r), "")
        checks.append(
            ("tools: the cursor reaches the page-fetching state row",
             state_row.strip().startswith(">"),
             "\n".join(focused))
        )
        checks.append(
            ("tools: it reads as information, not a phantom toggle",
             "‹" not in state_row and row_is_state(state_row),
             state_row)
        )

        # ---- Enter on it opens the sub-flow with both routes ----
        session.send("\r")
        modes = session.wait_for(
            lambda s: "install its own fetcher" in s.text() and "crawl4ai" in s.text(),
            timeout=10,
        )
        checks.append(
            ("the sub-flow offers Basher's own fetcher AND a crawl4ai server",
             modes, session.text()[-500:])
        )

        # ---- choose the crawl4ai route and fill the connect screen ----
        session.send("\x1b[B")  # Down: own fetcher → connect
        session.pump(0.3)
        session.send("\r")
        connect = session.wait_for(
            lambda s: "Address" in s.text() and "API key" in s.text(), timeout=10
        )
        checks.append(
            ("the connect screen has Address / API key rows and no Port row",
             connect and "Port" not in session.text(), session.text()[-500:])
        )
        # The screen opens on the crawl4ai default as ONE address
        # (`http://localhost:11235`): for a local stub the whole address is
        # retyped, and typing appends to it rather than replacing it.
        checks.append(
            ("the connect screen prefills the crawl4ai default",
             "http://localhost:11235" in session.text(),
             session.text()[-400:])
        )
        caret_rows = [r for r in session.rows() if r.strip().startswith(">")]
        checks.append(
            ("the focused field draws exactly one caret",
             caret_rows and caret_rows[0].count("▊") == 1,
             caret_rows[0] if caret_rows else "no focused row")
        )
        # The prefilled default points at localhost:11235, but the stub
        # listens on a random port: clear the one address field and retype
        # the stub's full URL (typing appends, so the prefill goes first).
        for _ in range(30):
            session.send("\x7f")
        session.pump(0.3)
        for char in f"http://127.0.0.1:{stub.port}":
            session.send(char)
        session.pump(0.3)
        session.send("\r")  # Address → API key
        session.pump(0.2)
        for char in TOKEN:
            session.send(char)
        session.pump(0.3)
        session.send("\x14")  # Ctrl+T: POST /md with the token
        tested = session.wait_for(lambda s: "Connection: ✓" in s.text(), timeout=15)
        checks.append(
            ("Ctrl+T tests the real contract (/md with the token) and passes",
             tested, session.text()[-500:])
        )
        # The 401 path: a wrong token must be reported, not accepted.
        for _ in range(len(TOKEN)):
            session.send("\x7f")  # backspace the token
        session.pump(0.4)
        for char in "wrong":
            session.send(char)
        session.pump(0.3)
        session.send("\x14")
        rejected = session.wait_for(lambda s: "rejected the token" in s.text(), timeout=15)
        checks.append(
            ("a wrong token is reported as rejected, not accepted",
             rejected, session.text()[-500:])
        )
        # Retoken and use the server.
        for _ in range(5):
            session.send("\x7f")
        session.pump(0.3)
        for char in TOKEN:
            session.send(char)
        session.pump(0.3)
        session.send("\x14")
        session.wait_for(lambda s: "Connection: ✓" in s.text(), timeout=15)
        session.send("\r")  # Use this server → the flow's success screen
        session.wait_for(lambda s: "connected to" in s.text(), timeout=10)
        session.send("\r")  # close the sub-flow, back to the Tools rows
        back = session.wait_for(
            lambda s: "Set up page fetching" in s.text() and "connected" in s.text(),
            timeout=10,
        )
        checks.append(
            ("the Tools screen shows page fetching connected",
             back, session.text()[-400:])
        )

        # ---- finish the wizard and check the saved config ----
        # Walk down until the Continue row owns the cursor (any number of rows
        # is fine — pressing Enter on a tool row opens its setup instead).
        for _ in range(10):
            # An action row's marker is `▸` (the setup screens use `>`); the
            # walk must match the drawn glyph.
            if any("Continue" in r and r.strip().startswith(("▸", ">")) for r in session.rows()):
                break
            session.send("\x1b[B")
            session.pump(0.25)
        session.send("\r")  # Continue → Prefs
        # The Prefs title is "Appearance", but that word also appears in the
        # step bar on wider screens, so match its body text instead.
        session.wait_for(
            lambda s: "Text width, the AI, and every tool" in s.text(), timeout=10
        )
        session.send("\r")  # Prefs → Review
        session.wait_for(lambda s: "Save and launch" in s.text(), timeout=10)
        session.send("\r")  # → Done
        session.wait_for(lambda s: "You're all set" in s.text(), timeout=10)
        session.send("\r")  # finish
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=20)
    finally:
        session.quit()
        stub.stop()

    config_path = os.path.join(session.config_home, "basher", "config.json")
    saved = json.load(open(config_path)) if os.path.isfile(config_path) else {}
    fetch = saved.get("tools", {}).get("fetch", {})
    checks.append(
        ("the saved config connects the crawl4ai server with its token",
         fetch.get("enabled") is True
         and fetch.get("managed") is False
         and str(fetch.get("base_url", "")).endswith(str(stub.port))
         and fetch.get("api_key") == TOKEN,
         json.dumps(fetch))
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
    print("\nWIZARD PAGE-FETCHING SMOKE TEST PASSED")


def row_is_state(row):
    """The row shows a state word and no action verb."""
    return any(word in row for word in ("off", "connected", "Basher's own fetcher"))


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
