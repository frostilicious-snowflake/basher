#!/usr/bin/env python3
"""PTY E2E for the AI-output rendering fixes (task 043).

Two defects, two sessions:

  A. **Content width.** On a 200-column terminal the AI's text used to run
     the full width (unreadable). With `ui.text_width` (default 100) the
     answer must wrap at 100 columns: the streamed marker words `w0..w79`
     (~320 visible chars) must occupy >= 4 rows, none longer than 100.

  B. **Streaming scroll.** With the shell prompt sitting low on a 24-row
     screen (after `seq 1 20`), the old overlay could show only ~2 lines
     below the cursor and kept overwriting the last row until the turn
     committed. The transcript must now grow like real output: many answer
     lines visible at once (>= 8) while the stream runs, and the scrollback
     keeps the answer after the commit.

Stub LLM only: no real calls.
"""
import fcntl
import json
import os
import pty
import re
import select
import shutil
import signal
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
_LIVE_ROOTS = []


def reap_sidecars(root):
    """Kill any Open Terminal sidecar this harness's isolated world owns.

    The Open Terminal tools are on by default, so a session starts a sidecar in
    its own `XDG_DATA_HOME` (`<root>/data/basher/uv`). A graceful quit ends it,
    but a `SIGKILL` or a raised driver would leak it (BR-027); this is the
    harness's own teardown. It only ever touches a process whose command line
    names *this* root and the pinned package — never a developer's own sidecar.
    """
    marker = os.path.join(root, "data", "basher", "uv")
    try:
        listing = subprocess.run(
            ["ps", "-Ao", "pid=,command="], capture_output=True, text=True, check=False
        ).stdout
    except OSError:
        return
    for line in listing.splitlines():
        pid, _, command = line.strip().partition(" ")
        if not pid.isdigit() or "open-terminal@" not in command or marker not in command:
            continue
        # The `uvx` wrapper leads its own process group, so a group signal
        # reaches the Python child that holds the port too.
        try:
            os.killpg(int(pid), signal.SIGTERM)
        except (ProcessLookupError, PermissionError, ValueError):
            try:
                os.kill(int(pid), signal.SIGTERM)
            except (ProcessLookupError, PermissionError, ValueError):
                pass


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
    for root in _LIVE_ROOTS:
        reap_sidecars(root)


class StubHandler(BaseHTTPRequestHandler):
    """Streams a fixed answer, one chunk at a time."""

    chunks = []
    delay = 0.0
    pause_before_done = 0.0
    # When set, stream the last user message back prefixed with `ECHO:`
    # instead of `chunks` — a test can then prove the assistant received the
    # whole line (task 064's paste regression).
    echo = False
    # The non-streaming reply (the ghost suggestion). A test that must tell the
    # suggestion's bytes apart from a real shell command overrides it.
    reply = "pwd"

    def log_message(self, *args):  # noqa: A003
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length).decode("utf-8", "replace")
        if '"stream":true' in body or '"stream": true' in body:
            chunks = self.chunks
            if self.echo:
                try:
                    messages = json.loads(body).get("messages", [])
                    users = [
                        m.get("content", "")
                        for m in messages
                        if m.get("role") == "user"
                    ]
                    chunks = ["ECHO:" + (users[-1] if users else "")]
                except Exception:
                    chunks = ["ECHO:?"]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for chunk in chunks:
                data = {"choices": [{"delta": {"content": chunk}, "finish_reason": None}]}
                self.wfile.write(b"data: " + json.dumps(data).encode() + b"\n\n")
                self.wfile.flush()
                if self.delay:
                    time.sleep(self.delay)
            # Hold the turn open (no final chunk, no DONE) so the test can
            # sample the screen while the turn is still streaming.
            if self.pause_before_done:
                time.sleep(self.pause_before_done)
            final = {
                "choices": [{"delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 20, "completion_tokens": 40, "total_tokens": 60},
            }
            self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            return
        payload = json.dumps({"choices": [{"message": {"content": self.reply}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class StubServer:
    def __init__(self, chunks, delay, pause_before_done=0.0, echo=False, reply="pwd"):
        handler = type(
            "H",
            (StubHandler,),
            {
                "chunks": chunks,
                "delay": delay,
                "pause_before_done": pause_before_done,
                "echo": echo,
                "reply": reply,
            },
        )
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def make_clean_shell(root, source_home=None):
    rc = os.path.join(root, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\nunset PROMPT_COMMAND\n")
        if source_home is not None:
            # A harness home: the app reads its rc files for aliases/functions
            # (DC-067) and the shell must define the same ones.
            f.write('. "$HOME/.bashrc"\n')
    wrapper = os.path.join(root, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec /bin/bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    def __init__(self, root, width, height, llm, text_width=None, home=None):
        self.width, self.height = width, height
        self.root = root
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        if home is not None:
            os.makedirs(home, exist_ok=True)
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        ui = {"splash": "never"}
        if text_width is not None:
            ui["text_width"] = text_width
        with open(os.path.join(config_home, "basher", "config.json"), "w") as f:
            f.write(json.dumps({"llm": llm, "ui": ui}))
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(root, source_home=home)
        if home is not None:
            env["HOME"] = home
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
        _LIVE_ROOTS.append(root)
        # Everything Basher has written to the outer terminal, verbatim: pyte
        # (the screen) cannot show escapes that are not drawn — the OSC 52
        # clipboard payload of task 088 is the case that needs it.
        self.raw = bytearray()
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
            self.raw.extend(chunk)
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
        # A SIGKILLed basher (the timeout above) would otherwise leak the
        # sidecar; end whatever this root still owns (BR-027).
        reap_sidecars(self.root)
        os.close(self.master)


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-ai-output-")
    try:
        # ---- A: the content width on a 200-column terminal. ----
        stub_a = StubServer(["w%d " % i for i in range(80)], 0.0)
        session_a = Session(
            os.path.join(root, "a"),
            200,
            50,
            {
                "mode": "openai_compatible",
                "base_url": stub_a.base_url(),
                "api_key": "sk-stub",
                "model": "stub",
                "context_size": 5_000,
            },
        )
        try:
            session_a.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            session_a.send("explain the widget\n")
            done = session_a.wait_for(
                lambda s: "w79" in s.text(), timeout=25
            )
            marker_re = re.compile(r"\bw\d+\b")
            rows = session_a.rows()
            marker_rows = [r for r in rows if marker_re.search(r) and not r.startswith("PROMPT>")]
            checks.append(
                ("A1: the wrapped answer occupies >= 4 rows on a 200-col terminal",
                 done and len(marker_rows) >= 4,
                 f"rows: {len(marker_rows)}; first: {marker_rows[0][:120] if marker_rows else '-'}")
            )
            longest = max((len(r) for r in marker_rows), default=0)
            checks.append(
                ("A2: no answer row exceeds the 100-column cap",
                 longest <= 100,
                 f"longest answer row: {longest} cols")
            )
        finally:
            session_a.quit()
        stub_a.stop()

        # ---- B: streaming with the prompt low on a 24-row screen. ----
        # The stub streams the answer, then hangs for 10 s before finishing,
        # so the screen can be sampled while the turn is genuinely still
        # running (a post-commit sample would count scrollback and prove
        # nothing).
        stub_b = StubServer(
            [("line %d\n\n" % i) for i in range(1, 31)], 0.0, pause_before_done=10.0
        )
        session_b = Session(
            os.path.join(root, "b"),
            80,
            24,
            {
                "mode": "openai_compatible",
                "base_url": stub_b.base_url(),
                "api_key": "sk-stub",
                "model": "stub",
                "context_size": 5_000,
            },
        )

        def answer_rows(session):
            return sum(
                1 for r in session.rows() if re.match(r"^\s*line \d+\s*$", r)
            )

        try:
            session_b.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            # Push the shell prompt to the bottom of the screen.
            session_b.send("seq 1 20\n")
            session_b.wait_for(lambda s: "20" in s.text(), timeout=10)
            session_b.pump(1.0)
            session_b.send("explain the widget\n")
            # Sample DURING the turn (the stub is parked inside the pause).
            streamed = session_b.wait_for(
                lambda s: answer_rows(s) >= 8, timeout=9.0, interval=0.2
            )
            peak = answer_rows(session_b)
            checks.append(
                ("B1: >= 8 answer lines are visible at once while streaming",
                 streamed and peak >= 8,
                 f"answer lines visible mid-stream: {peak}")
            )
            committed = session_b.wait_for(
                lambda s: "line 30" in s.text() and "PROMPT>" in s.text(), timeout=25
            )
            checks.append(
                ("B2: after the commit the answer's tail and a fresh prompt are on screen",
                 committed,
                 session_b.text()[-300:])
            )
            no_pileup = answer_rows(session_b)
            checks.append(
                ("B3: multiple answer lines remain visible after the turn",
                 no_pileup >= 3,
                 f"answer rows after the turn: {no_pileup}")
            )
        finally:
            session_b.quit()
        stub_b.stop()
    finally:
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
    print("\nAI-OUTPUT SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
