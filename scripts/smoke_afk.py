#!/usr/bin/env python3
"""PTY smoke test for AFK mode (task 025, DC-030).

A stub OpenAI-compatible HTTP server stands in for the LLM: the first
streaming turn call answers with a `run_command` tool call for `ls`
(read-only — AFK must auto-run it, no prompt, tagged `⚙ auto:`), the
second (after the `ls` tool result) answers with `touch afk-smoke-file`
(mutating — AFK must still prompt), and the third (after the user allows)
answers with a final content stream.

The flow: `:afk` turns the mode on (the dim-amber banner appears in the
status strip), one AI turn is sent, the read-only command auto-runs
without a prompt, the mutating one raises the approval prompt despite
AFK, `y` allows it, the turn ends and AFK exits (the banner comes
down). The persisted session record carries one closed AFK window.

No real LLM is involved.
"""
import glob
import json
import os
import pty
import re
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


FINAL_ANSWER = "All done — listed the files and created the file."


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


class StubLlmHandler(BaseHTTPRequestHandler):
    """Answer /v1/chat/completions by the number of tool results seen."""

    server_version = "StubLlm/1.0"
    calls = []

    def log_message(self, format, *args):  # noqa: A002 - stdlib signature
        pass  # Keep the PTY output clean.

    def _sse(self, chunks):
        lines = []
        for chunk in chunks:
            lines.append("data: %s\n\n" % json.dumps(chunk))
        lines.append("data: [DONE]\n\n")
        data = "".join(lines).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _tool_call(self, command, index):
        args = json.dumps({"command": command})
        return [
            {
                "choices": [
                    {
                        "delta": {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": "call_%d" % index,
                                    "function": {
                                        "name": "run_command",
                                        "arguments": args,
                                    },
                                }
                            ]
                        },
                        "finish_reason": None,
                    }
                ]
            },
            {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
        ]

    def do_POST(self):  # noqa: N802 - stdlib signature
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length).decode() or "{}")
        if not body.get("stream"):
            self.send_response(400)
            self.end_headers()
            return
        messages = body.get("messages", [])
        tool_results = sum(1 for m in messages if m.get("role") == "tool")
        StubLlmHandler.calls.append({"tool_results": tool_results})

        if tool_results == 0:
            # Round 1: read-only `ls` — AFK auto-runs it (no prompt).
            self._sse(self._tool_call("ls", 1))
        elif tool_results == 1:
            # Round 2: mutating `touch` — AFK must still prompt.
            self._sse(self._tool_call("touch afk-smoke-file", 2))
        else:
            # Round 3: the final answer after the user allowed the touch.
            chunks = [
                {
                    "choices": [
                        {"delta": {"content": piece + " "}, "finish_reason": None}
                    ]
                }
                for piece in FINAL_ANSWER.split(" ")
            ]
            self._sse(chunks)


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
    config_home = tempfile.mkdtemp(prefix="basher-smoke-afk-")

    config = {
        "llm": {
            "mode": "openai_compatible",
            "base_url": f"http://127.0.0.1:{port}/v1",
            "api_key": "stub",
            "model": "stub-model",
            "context_size": 8192,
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

    # 100 columns: the AFK banner needs 87+ to survive the strip layout.
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))

    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        cwd=config_home,  # the stub's `touch` lands in the temp dir, not the repo
        close_fds=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)

    out = b""

    # 1) Skip the splash, settle on the first prompt.
    out += read_available(master, 0.6)
    send(master, "a")
    out += read_available(master, 2.0)

    # 2) Turn AFK on.
    send(master, ":afk\r")
    afk_on = read_available(master, 1.5)

    # 3) One AI turn: Ctrl+Space (byte 0x00) opens the editor, Enter submits.
    send(master, "\x00")
    out += read_available(master, 0.8)
    send(master, "list the files in this directory\r")
    turn = read_available(master, 15.0)

    # 4) Allow the mutating command at the approval prompt.
    send(master, "y")
    final = read_available(master, 12.0)

    # 5) Exit the shell, then quit Basher.
    send(master, "exit 0\r")
    out += read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)

    proc.wait(timeout=10)
    out += read_available(master, 0.5)
    os.close(master)
    server.shutdown()

    # The session record: the AFK window must be recorded and closed.
    afk_windows = None
    record_path = None
    for path in glob.glob(os.path.join(cfg_dir, "sessions", "conv-*.json")):
        record_path = path
        with open(path) as f:
            afk_windows = json.load(f).get("afk_windows")

    stream = (afk_on + turn + final).decode("utf-8", errors="replace")
    with open("/tmp/afk_stream.txt", "w") as f:
        f.write(stream)
    # The renderer writes each word at its column with a cursor jump, so a
    # literal substring never appears contiguously in the raw bytes. Strip
    # the escapes: the words concatenate (the on-screen text is intact).
    stripped = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", stream)
    # The final frame (after the turn ended): the last strip rendering
    # onwards. The banner must be gone there.
    last_ctx = stripped.rfind("ctx ")
    final_frame = stripped[last_ctx:] if last_ctx != -1 else ""
    # Everything before the final frame (while AFK was on) is where the
    # banner may legitimately appear.
    pre_turn = stripped[:last_ctx] if last_ctx != -1 else ""

    print("=== turn phase (last 900 chars) ===\n" + stripped[-900:] + "\n")
    print(f"stub streaming calls: {len(StubLlmHandler.calls)}")
    print(f"afk_windows: {afk_windows!r}")

    checks = {
        "AFK on notice shown": "AFK on" in stream,
        "banner in the strip while AFK": "⚠ AFK: read-only auto-run" in pre_turn,
        "read-only ls ran (transcript)": "✓ ran: ls" in stripped,
        "ls tagged with the dim auto tag": "⚙ auto:" in stripped,
        # Exactly one prompt in the whole stream, and it is the touch one:
        # the read-only ls never raised a prompt.
        "exactly one prompt, for the mutating command": (
            stripped.count("allow? [y/N/d/a]") == 1
            and stripped.find("allow? [y/N/d/a]") > stripped.find("✓ ran: ls")
        ),
        "mutating touch raised the prompt despite AFK": (
            "touch afk-smoke-file" in stripped and "allow? [y/N/d/a]" in stripped
        ),
        "final answer after allowing": (
            "All done" in stripped and "createdthefile" in stripped
        ),
        "banner down after the turn ended": "⚠ AFK" not in final_frame,
        "session record has one AFK window": (
            afk_windows is not None and len(afk_windows) == 1
        ),
        "AFK window is closed (exited set)": (
            afk_windows is not None
            and len(afk_windows) == 1
            and bool(afk_windows[0].get("entered"))
            and bool(afk_windows[0].get("exited"))
        ),
    }

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    shutil.rmtree(config_home, ignore_errors=True)

    if not ok:
        print("\n=== full tail (last 2000 chars) ===")
        print(stripped[-2000:])
        sys.exit(1)
    print("\nAFK SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
