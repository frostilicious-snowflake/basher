#!/usr/bin/env python3
"""PTY probe for task 070 (DC-060): the turn's prompt stays visible and the
`⏺ Reasoning…` marker is a click target.

Checks, in one session with a stub LLM:

  1. DURING the turn the screen shows the user's prompt as the first
     transcript line (`▌ my prompt line`), followed by the `> Reasoning`
     marker — the user's own words are visible while the AI thinks.
  2. A left click on the marker's row reveals the streamed reasoning text
     (Tab does the same; the click must not require the keyboard).
  3. Tab after the click collapses it again (the keyboard path is intact).
  4. After the turn ends, the committed scrollback transcript starts with
     the prompt line.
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
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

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


class StubHandler(BaseHTTPRequestHandler):
    """Streams a reasoning line, then a fixed answer, then parks."""

    pause_before_done = 0.0

    def log_message(self, *args):  # noqa: A003
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for delta in (
            {"reasoning_content": "R1 "},
            {"reasoning_content": "R2 "},
            {"reasoning_content": "R3 "},
            {"content": "ANSWER-ONE\n\n"},
            {"content": "ANSWER-TWO\n\n"},
            {"content": "ANSWER-THREE\n"},
        ):
            data = {"choices": [{"delta": delta, "finish_reason": None}]}
            self.wfile.write(b"data: " + json.dumps(data).encode() + b"\n\n")
            self.wfile.flush()
            time.sleep(0.15)
        if self.pause_before_done:
            time.sleep(self.pause_before_done)
        final = {
            "choices": [{"delta": {}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 20, "completion_tokens": 40, "total_tokens": 60},
        }
        self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


class StubServer:
    def __init__(self, pause_before_done=0.0):
        handler = type("H", (StubHandler,), {"pause_before_done": pause_before_done})
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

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
    def __init__(self, root, width, height, llm):
        self.width, self.height = width, height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        with open(os.path.join(config_home, "basher", "config.json"), "w") as f:
            f.write(json.dumps({"llm": llm, "ui": {"splash": False}}))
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

    def click(self, row, col=1):
        """A left-button press at (row, col) — 0-based, SGR (1006) format."""
        os.write(self.master, f"\x1b[<0;{col + 1};{row + 1}M".encode())

    def quit(self):
        self.send("\x11")
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        os.close(self.master)


PROMPT_LINE = "▌ my prompt line"
MARKER_RE = re.compile(r"^⏺ Reasoning")
REASON_TEXT = "R1 R2 R3"


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-probe-turn-prompt-")
    stub = StubServer(pause_before_done=12.0)
    session = Session(
        os.path.join(root, "s"),
        80,
        24,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 5_000,
        },
    )
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("my prompt line\n")

        # 1. The prompt and the marker are on screen while the turn runs
        # (sampled while the answer is still streaming).
        during = session.wait_for(
            lambda s: PROMPT_LINE in s.text()
            and any(MARKER_RE.match(r) for r in s.rows())
            and "ANSWER-THREE" not in s.text(),
            timeout=10,
        )
        if not during:
            # The stream may have finished too fast; re-check the committed
            # screen, but the "during" claim needs a mid-turn sample: fail
            # loudly with the screen dump.
            session.pump(2.0)
        checks.append(
            ("1: prompt + `> Reasoning` marker visible DURING the turn",
             during,
             session.text()[-400:])
        )

        # 2. A left click on the marker's row reveals the reasoning text.
        marker_row = next(
            (i for i, r in enumerate(session.rows()) if MARKER_RE.match(r)), None
        )
        if marker_row is not None:
            session.click(marker_row)
            revealed = session.wait_for(
                lambda s: REASON_TEXT in s.text(), timeout=8
            )
        else:
            revealed = False
        checks.append(
            ("2: clicking the marker row reveals the streamed reasoning",
             revealed and marker_row is not None,
             f"marker_row={marker_row}; {session.text()[-400:]}")
        )

        # 3. Tab collapses it again (the keyboard path stays intact).
        session.send("\t")
        collapsed = session.wait_for(
            lambda s: REASON_TEXT not in s.text(), timeout=8
        )
        checks.append(
            ("3: Tab collapses the reasoning again",
             collapsed,
             session.text()[-400:])
        )

        # 4. After the turn ends, the committed transcript starts with the
        # prompt line.
        committed = session.wait_for(
            lambda s: "PROMPT>" in s.text() and PROMPT_LINE in s.text(),
            # A cold config dir starts the terminal service on the first
            # turn, which can take a while.
            timeout=60,
        )
        screen = session.text()
        prompt_at = screen.find(PROMPT_LINE)
        answer_at = screen.find("ANSWER-ONE")
        order_ok = committed and prompt_at != -1 and answer_at != -1 and prompt_at < answer_at
        checks.append(
            ("4: committed transcript keeps the prompt line (before the answer)",
             order_ok,
             screen[-400:])
        )
    finally:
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
    print("\nTURN-PROMPT PROBE PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
