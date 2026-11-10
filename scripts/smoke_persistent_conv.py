#!/usr/bin/env python3
"""PTY E2E for the persistent sticky conversation (task 034, DC-033).

Reproduces the user's exact complaint and proves it is fixed, end to end,
with a stub LLM:

  1. A `command not found` starts a turn (DC-032); the first user message
     is the failed command `remember BLUEBIRD please`.
  2. Two REAL shell commands run afterwards (`echo hello`, `pwd`). Under
     the old DC-016 expiry the second real command cleared the
     conversation — that is the regression this test guards.
  3. A second `command not found` starts a turn whose request body must
     contain the first turn's message: the stub detects `BLUEBIRD` in the
     body and answers "You told me the code word is BLUEBIRD." — the
     answer proves the conversation survived the real commands.
  4. `:new` resets: its notice appears, the next `command not found`
     turn gets a FRESH conversation (the stub sees no `BLUEBIRD` and says
     it has no memory), and the old conversation was saved to the
     sessions directory (a record file carries the marker).

No real LLM calls: a local stub answers SSE for turns and JSON for the
ghost (the same harness as `smoke_mobile_ux.py`).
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

MARKER = "BLUEBIRD"
ANSWER_REMEMBERED = "You told me the code word is " + MARKER + "."
ANSWER_NOTED = "Noted — I will remember it."
ANSWER_FORGOTTEN = "I have no memory of a code word."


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


class StubHandler(BaseHTTPRequestHandler):
    """OpenAI-compatible stub: SSE for turns, JSON for the ghost call.

    The turn answer depends on the request body, so the test can prove
    what the app sent: turn 1's body carries the marker (the failed
    command); a *continuing* turn 2 body carries both the marker and the
    follow-up question; a *fresh* post-`:new` body carries only the
    question.
    """

    def log_message(self, *args):  # noqa: A003
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length).decode("utf-8", "replace")
        if '"stream":true' in body or '"stream": true' in body:
            if "what was the code word" in body and MARKER in body:
                answer = ANSWER_REMEMBERED
            elif MARKER in body:
                answer = ANSWER_NOTED
            else:
                answer = ANSWER_FORGOTTEN
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for word in answer.split(" "):
                chunk = {"choices": [{"delta": {"content": word + " "}, "finish_reason": None}]}
                self.wfile.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
                self.wfile.flush()
            final = {
                "choices": [{"delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 42, "completion_tokens": 12, "total_tokens": 54},
            }
            self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            return
        payload = json.dumps({"choices": [{"message": {"content": "pwd"}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class StubServer:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def write_config(config_home, llm: dict):
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps({"llm": llm}))


def make_clean_shell(config_home):
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='user@host:~ $ '\nunset PROMPT_COMMAND\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    """One Basher instance at a fixed PTY size, scraped with pyte."""

    def __init__(self, config_home):
        width, height = 80, 24
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(config_home)
        env["XDG_CONFIG_HOME"] = config_home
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

    def text(self):
        return "\n".join(self.screen.display[i].rstrip() for i in range(24))

    def wait_for(self, predicate, timeout=20.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def quit(self):
        self.send("exit 0\r")
        self.pump(1.0)
        self.send("\x11")
        time.sleep(0.4)
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        os.close(self.master)


def main():
    stub = StubServer()
    checks = []
    config_home = tempfile.mkdtemp(prefix="basher-smoke-persistent-")
    write_config(
        config_home,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 5_000,
        },
    )
    session = Session(config_home)
    try:
        session.wait_for(lambda s: "user@host" in s.text(), timeout=10)

        # ---- Turn 1: a 404 starts the conversation (DC-032). ----
        session.send("remember " + MARKER + " please\r")
        noted = session.wait_for(lambda s: ANSWER_NOTED in s.text(), timeout=15)
        checks.append(("turn 1: the 404 starts a turn and its answer commits", noted,
                       session.text()[-500:]))
        checks.append(
            ("turn 1: no [y/N] choice (the DC-032 direct start)",
             "[y/N]" not in session.text(),
             session.text()[-500:])
        )

        # ---- Two REAL shell commands (the old expiry killed the
        # conversation at the second one). ----
        session.send("echo hello\r")
        session.pump(1.5)
        session.send("pwd\r")
        session.pump(1.5)

        # ---- Turn 2: the conversation must have survived. ----
        session.send("what was the code word\r")
        remembered = session.wait_for(lambda s: ANSWER_REMEMBERED in s.text(), timeout=15)
        checks.append(
            ("turn 2: the answer names the code word (the conversation "
             "survived two real commands)",
             remembered,
             session.text()[-500:])
        )
        checks.append(
            ("turn 2: the stub was not asked as if fresh",
             ANSWER_FORGOTTEN not in session.text(),
             session.text()[-500:])
        )

        # ---- `:new`: the explicit reset. ----
        session.send(":new\r")
        new_notice = session.wait_for(
            lambda s: "new conversation started" in s.text(), timeout=6
        )
        checks.append(
            (":new: the reset notice appears (and :new did not leak to bash)",
             new_notice and "bash: :new" not in session.text()
             and ":new: command not found" not in session.text(),
             session.text()[-500:])
        )

        # ---- Turn 3: a FRESH conversation. ----
        session.send("what was the code word\r")
        forgotten = session.wait_for(lambda s: ANSWER_FORGOTTEN in s.text(), timeout=15)
        # The stub only answers "no memory" when the request body carries
        # no marker — the app sent a FRESH conversation, which is the
        # authoritative freshness proof (a screen re-check would be
        # scrollback-size dependent).
        checks.append(
            ("turn 3: the fresh conversation has no memory of the code word",
             forgotten,
             session.text()[-500:])
        )
    finally:
        session.quit()

    # The old conversation was saved by `:new` (so `:resume` can find it).
    sessions = os.path.join(config_home, "basher", "sessions")
    saved = False
    for name in os.listdir(sessions) if os.path.isdir(sessions) else []:
        with open(os.path.join(sessions, name)) as f:
            if MARKER in f.read():
                saved = True
    checks.append(
        (":new: the old conversation was saved to the sessions directory",
         saved,
         os.listdir(sessions) if os.path.isdir(sessions) else "no sessions dir")
    )

    shutil.rmtree(config_home, ignore_errors=True)
    stub.stop()

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed

    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nPERSISTENT-CONVERSATION SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
