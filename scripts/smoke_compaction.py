#!/usr/bin/env python3
"""PTY smoke test for auto-compaction (task 022).

A stub OpenAI-compatible HTTP server stands in for the LLM: the
non-streaming summary call (`stream: false`) gets a canned summary, the
streaming turn call (`stream: true`) gets a canned SSE answer. A session
is seeded into a fake XDG_CONFIG_HOME with enough history to cross 70%
of a small `context_size`, resumed via :resume, and one AI turn is sent.
The test asserts the committed compacted transcript line, the
full-history sidecar, and the shrunken session record.

No real LLM is involved.
"""
import re
import json
import os
import pty
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")


_LIVE_PROCS = []


def reap_children():
    """Terminate any basher a failed run left behind (the try/finally guard).

    A driver that raises — a `proc.wait` timeout is the classic — must not
    leave basher running after the pty master closes: the driverless instance
    would spin at 100% CPU forever on the dead tty (see
    `smoke_terminal_loss.py`).
    """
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


SEED_ID = "conv-seed-c"
SEED_TITLE = "stabilize the flaky auth suite"

# The canned summary of the stub: first line is the gist, the rest the body.
STUB_SUMMARY = (
    "The user stabilized the flaky auth suite and fixed the Makefile targets.\n"
    "Goals: make `make test` reliable. Decisions: isolate the shared port, "
    "seed the fixture per-test. Files: tests/auth.rs, Makefile. Outcomes: "
    "the suite passes three runs in a row. Open: the cleanup job is skipped "
    "on CI."
)

# A distinctive phrase that appears in the seeded history and must therefore
# reach the summary call.
SEED_NEEDLE = "the flaky auth test flakes on port 7788"


def read_available(fd, duration):
    """Read whatever is available on fd for up to `duration` seconds."""
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            data += chunk
    return data


def send(fd, text):
    os.write(fd, text.encode())


def drive_until(fd, text, marker, total=25.0, interval=0.8):
    """Re-send `text` every `interval` until `marker` appears in the stream."""
    buf = b""
    start = time.time()
    while time.time() - start < total:
        send(fd, text)
        buf += read_available(fd, interval)
        if marker in buf.decode("utf-8", errors="replace"):
            break
    return buf


def seed_session(config_home):
    """Write a session record big enough to cross 70% of a 4096-token ctx.

    Eight exchanges of ~2200 chars (~550 estimated tokens each) plus the
    system prompt pushes the total well past the 2867-token auto threshold.
    """
    sessions = os.path.join(config_home, "basher", "sessions")
    os.makedirs(sessions, exist_ok=True)
    messages = []
    for i in range(8):
        messages.append(
            {
                "role": "user",
                "content": (
                    f"step {i}: keep investigating why {SEED_NEEDLE} "
                    + "the port stays bound after the worker exits and the "
                    "next worker inherits a busy socket. " * 8
                ),
            }
        )
        messages.append(
            {
                "role": "assistant",
                "content": (
                    f"step {i} finding: the listener fd leaks into the child "
                    "and the socket lingers in TIME_WAIT for a while. "
                    + "I will retry the bind with a short backoff and close "
                    "the fd explicitly before spawning the worker. " * 8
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
    return len(messages)


class StubLlmHandler(BaseHTTPRequestHandler):
    """Answer /v1/chat/completions; summary vs turn is the `stream` flag."""

    server_version = "StubLlm/1.0"
    # Server-level call log, shared across handler threads.
    calls = []

    def log_message(self, format, *args):  # noqa: A002 - stdlib signature
        pass  # Keep the PTY output clean.

    def do_POST(self):  # noqa: N802 - stdlib signature
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length).decode() or "{}")
        is_stream = bool(body.get("stream"))
        content_blob = json.dumps(body.get("messages", []))
        StubLlmHandler.calls.append(
            {"stream": is_stream, "has_needle": SEED_NEEDLE in content_blob}
        )

        if not is_stream:
            # The compaction summary call.
            payload = {
                "choices": [
                    {"message": {"role": "assistant", "content": STUB_SUMMARY}}
                ]
            }
            data = json.dumps(payload).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return

        # The turn call: a small SSE stream, then [DONE].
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
    server = ThreadingHTTPServer(("127.0.0.1", port), StubLlmHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, port


def main():
    server, port = start_stub_server()
    config_home = tempfile.mkdtemp(prefix="basher-smoke-compact-")
    seeded_count = seed_session(config_home)

    config = {
        "llm": {
            "mode": "openai_compatible",
            "base_url": f"http://127.0.0.1:{port}/v1",
            "api_key": "stub",
            "model": "stub-model",
            "context_size": 4096,
        }
    }
    cfg_dir = os.path.join(config_home, "basher")
    os.makedirs(cfg_dir, exist_ok=True)
    with open(os.path.join(cfg_dir, "config.json"), "w") as f:
        json.dump(config, f, indent=2)

    env = dict(os.environ)
    env["SHELL"] = "/bin/bash"
    env["PS1"] = "PROMPT> "
    env["XDG_CONFIG_HOME"] = config_home

    master, slave = pty.openpty()
    import fcntl
    import struct
    import termios

    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)

    out = b""

    # 1) Skip the splash, settle on the first prompt.
    out += read_available(master, 0.6)
    send(master, "a")
    out += read_available(master, 2.0)

    # 2) Resume the seeded session.
    picker = drive_until(master, ":resume\r", "sessions (")
    send(master, "\r")
    resumed = read_available(master, 1.5)

    # 3) One AI turn: Ctrl+Space (byte 0x00) opens the editor, Enter submits.
    # No resending: every Enter while the editor is open would submit a new
    # turn, so the line is sent exactly once and the stream is just read.
    send(master, "\x00")
    out += read_available(master, 0.8)
    send(master, "summarize the work so far\r")
    turn = read_available(master, 15.0)

    # 4) Leave AI mode (Esc), exit the shell, then quit Basher.
    send(master, "\x1b")
    out += read_available(master, 0.5)
    send(master, "exit 0\r")
    out += read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)

    proc.wait(timeout=10)
    out += read_available(master, 0.5)
    os.close(master)
    server.shutdown()

    sessions = os.path.join(config_home, "basher", "sessions")
    sidecar = os.path.join(sessions, SEED_ID + "-full.jsonl")
    record_path = os.path.join(sessions, SEED_ID + ".json")

    sidecar_lines = []
    if os.path.exists(sidecar):
        with open(sidecar) as f:
            sidecar_lines = [line for line in f.read().splitlines() if line.strip()]

    record_after = None
    if os.path.exists(record_path):
        with open(record_path) as f:
            record_after = json.load(f)
    sidecar_existed = os.path.exists(sidecar)

    shutil.rmtree(config_home, ignore_errors=True)

    stream = (picker + resumed + turn).decode("utf-8", errors="replace")
    with open("/tmp/compact_stream.txt", "w") as f:
        f.write(stream)
    # The renderer writes each word at its column with a cursor jump, so a
    # literal substring never appears contiguously in the raw bytes. Strip
    # the escapes: the words concatenate (the on-screen text is intact).
    stripped = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", stream)
    summary_calls = [c for c in StubLlmHandler.calls if not c["stream"]]
    turn_calls = [c for c in StubLlmHandler.calls if c["stream"]]
    after_count = len(record_after["messages"]) if record_after else -1

    print("=== turn phase (last 700 chars) ===\n" + stream[-700:] + "\n")
    print(f"seeded messages: {seeded_count}, record after: {after_count}")
    print(f"stub summary calls: {len(summary_calls)}, turn calls: {len(turn_calls)}")
    print(f"sidecar lines: {len(sidecar_lines)}")

    checks = {
        "picker listed the seeded session": SEED_TITLE in stream,
        "banner committed to scrollback": "resumed session from" in stream,
        "summary call reached the stub": len(summary_calls) >= 1,
        "summary saw the seeded history": any(c["has_needle"] for c in summary_calls),
        "one streaming turn call": len(turn_calls) >= 1,
        "compacted line in transcript": "contextcompacted" in stripped,
        "line carries the gist in quotes": 'tokens—"' in stripped,
        "gist is the summary's first line": "Theuserstabilized" in stripped,
        "meter reflects the drop (62% left)": "62%" in stream,
        "sidecar file exists": sidecar_existed,
        "sidecar holds the folded span (8 msgs)": len(sidecar_lines) == 8,
        "record shrank (compacted state saved)": 0 < after_count < seeded_count,
    }

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    if not ok:
        full = (picker + resumed + turn).decode("utf-8", errors="replace")
        print("\n=== full tail (last 1500 chars) ===")
        print(full[-1500:])
        sys.exit(1)
    print("\nCOMPACTION SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
