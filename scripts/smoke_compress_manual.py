#!/usr/bin/env python3
"""PTY smoke test for the manual `:compress` path (BR-026).

The auto-compaction path is covered by `smoke_compaction.py`. This harness
covers the *manual* command the owner reported (BR-026): a seeded
conversation is resumed — where the meter must read its **real** usage at
once — one AI turn sets a baseline, then `:compress` is typed in AI mode. It
asserts, on a real screen model (pyte), that

  1. the status strip's context gauge reads the real usage right after the
     resume (it read `0%` before the BR-026 fix) — the meter is not stale,
  2. `:compress` reports itself — the `┆ context compacted N→M tokens` line
     appears on screen (feedback), and
  3. the gauge then moves (the meter is not stale after the compress).

A stub OpenAI-compatible server stands in for the LLM: the non-streaming
summary call gets a canned summary, the streaming turn call a canned SSE
answer. No real LLM is involved.
"""
import fcntl
import json
import os
import pty
import re
import select
import shutil
import socket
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

SEED_ID = "conv-seed-m"
SEED_TITLE = "manual compress seed"

STUB_SUMMARY = (
    "The user worked through the flaky auth suite and the Makefile targets.\n"
    "Goals: reliable tests. Decisions: isolate the port. Open: the CI cleanup."
)

# Card 135 / BR-011: the summary is a real non-streaming generation and must
# outlast the old 5 s one-shot budget (`TOTAL_TIMEOUT`). Delay the reply past
# that budget so this smoke fails if `summarize` ever drops back to it.
SUMMARY_DELAY_S = 7.0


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
    """Answer /v1/chat/completions; summary vs turn is the `stream` flag."""

    server_version = "StubLlm/1.0"

    def log_message(self, *args):  # noqa: A002
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length).decode() or "{}")
        is_stream = bool(body.get("stream"))
        if not is_stream:
            # Card 135 / BR-011: a real summary generation is slow; sleeping
            # past the old 5 s budget proves the client no longer aborts it.
            time.sleep(SUMMARY_DELAY_S)
            data = json.dumps(
                {"choices": [{"message": {"role": "assistant", "content": STUB_SUMMARY}}]}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        chunks = ["Stub", " answer", " for", " the", " compacted", " context", "."]
        lines = []
        for piece in chunks:
            lines.append(
                'data: {"choices":[{"delta":{"content":%s},"finish_reason":null}]}\n\n'
                % json.dumps(piece)
            )
        lines.append("data: [DONE]\n\n")
        data = "".join(lines).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def start_stub_server():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    server = ThreadingHTTPServer(("127.0.0.1", port), StubHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, port


def seed_session(config_home):
    """Write a session record big enough for a manual `:compress`.

    `:compress` keeps only the last exchange verbatim, so the replaced span
    is everything older: eight fat exchanges put it well past the
    MIN_REPLACED_TOKENS floor.
    """
    sessions = os.path.join(config_home, "basher", "sessions")
    os.makedirs(sessions, exist_ok=True)
    messages = []
    for i in range(8):
        messages.append(
            {
                "role": "user",
                "content": (
                    f"step {i}: keep investigating the flaky auth test on port 7788 "
                    + "the port stays bound after the worker exits. " * 10
                ),
            }
        )
        messages.append(
            {
                "role": "assistant",
                "content": (
                    f"step {i} finding: the listener fd leaks into the child. "
                    + "I will retry the bind with a short backoff. " * 10
                ),
            }
        )
    record = {
        "id": SEED_ID,
        "title": SEED_TITLE,
        "started_at": "2026-11-07T09:00:00.000Z",
        "updated_at": "2026-11-07T09:30:00.000Z",
        "model": "stub-model",
        "read_only": False,
        "cwd": os.path.expanduser("~/dev/api"),
        "messages": messages,
        "commands": [],
    }
    with open(os.path.join(sessions, SEED_ID + ".json"), "w") as f:
        json.dump(record, f, indent=2)


class Session:
    """A pyte-backed driver: a real screen plus raw-byte access."""

    def __init__(self, width, height, config_home):
        self.width, self.height = width, height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        env = dict(os.environ)
        env["SHELL"] = "/bin/bash"
        env["PS1"] = "PROMPT> "
        env["XDG_CONFIG_HOME"] = config_home
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN],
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

    def wait_for(self, predicate, timeout=25.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def quit(self):
        self.send("\x11")


def strip_row(session):
    """The status strip (the last screen row)."""
    return session.rows()[-1]


def gauge_percent(session):
    """The `ctx ▮▮▯▯▯ NN%` percent on the strip, or None."""
    m = re.search(r"ctx\s*[▮▯]+\s*(\d+)%", strip_row(session))
    return int(m.group(1)) if m else None


def main():
    server, port = start_stub_server()
    config_home = tempfile.mkdtemp(prefix="basher-smoke-manual-")
    seed_session(config_home)
    cfg_dir = os.path.join(config_home, "basher")
    os.makedirs(cfg_dir, exist_ok=True)
    with open(os.path.join(cfg_dir, "config.json"), "w") as f:
        json.dump(
            {
                "llm": {
                    "mode": "openai_compatible",
                    "base_url": f"http://127.0.0.1:{port}/v1",
                    "api_key": "stub",
                    "model": "stub-model",
                    "context_size": 20000,
                },
                "ui": {"splash": "never"},
            },
            f,
            indent=2,
        )

    session = Session(80, 24, config_home)
    try:
        # 1) Settle on the first prompt (no splash).
        session.pump(2.5)

        # 2) Resume the seeded session. BR-026: the metre must read the *real*
        # usage as soon as the conversation is loaded — a restored state has no
        # assembled view, and used to report 0% here.
        session.send(":resume\r")
        session.wait_for(lambda s: "sessions (" in s.text(), timeout=10.0)
        session.send("\r")
        session.pump(1.5)
        resume_gauge = gauge_percent(session)
        resume_strip = strip_row(session)

        # 3) One AI turn, so the meter has a real baseline before compressing.
        session.send("\x00")  # Ctrl+Space: AI mode
        session.pump(0.8)
        session.send("summarize the work so far\r")
        session.wait_for(lambda s: "Stub answer" in s.text(), timeout=20.0)
        session.pump(1.0)
        before = gauge_percent(session)
        strip_before = strip_row(session)

        # 4) `:compress` — in AI mode, the path the owner first reported.
        session.send(":compress\r")
        saw_note = session.wait_for(
            lambda s: "contextcompacted" in s.text().replace(" ", ""),
            timeout=25.0,
        )
        session.pump(1.5)
        after = gauge_percent(session)
        strip_after = strip_row(session)

        # 5) Quit.
        session.send("exit 0\r")
        session.pump(0.8)
        session.quit()
        try:
            session.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            pass
    finally:
        server.shutdown()
        shutil.rmtree(config_home, ignore_errors=True)

    print("=== strip right after resume ===", repr(resume_strip))
    print("=== strip before compress ===", repr(strip_before))
    print("=== strip after compress  ===", repr(strip_after))
    print(f"gauge after resume: {resume_gauge}, before: {before}, after: {after}")

    checks = {
        # BR-026 regression: before the fix this read 0% for a conversation
        # that is a fifth full.
        "the meter reads the real usage right after the resume": resume_gauge is not None
        and resume_gauge > 0,
        "`:compress` reports itself (the compacted line shows)": saw_note,
        "the meter moves after compressing": after is not None
        and before is not None
        and after < before,
    }
    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    if not ok:
        print("\n=== full screen ===")
        print(session.text())
        sys.exit(1)
    print("\nMANUAL COMPRESS SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
