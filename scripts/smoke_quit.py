#!/usr/bin/env python3
"""PTY E2E for quitting Basher (task 084).

Before: nothing asked before Basher disappeared. `exit` typed in AI mode was
sent to the model as chat, and `:exit` did not exist at all. Now one gate
covers both sources:

  1. `exit` in AI mode raises `quit Basher? [y/N]` and starts **no turn**;
  2. `n` declines — "quit cancelled", the app keeps running;
  3. `y` quits cleanly (exit status 0), exactly like Ctrl+Q;
  4. `:quit` at the shell prompt raises the same gate and `y` quits too.

The stub LLM is never called: the gate is entirely local. It is only there so
the config has a reachable endpoint.
"""
import os
import sys
import tempfile
import shutil
import time
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402


class QuitToolHandler(BaseHTTPRequestHandler):
    """Round 1: the model calls `basher {"action": "quit"}`.

    Round 2 (the follow-up carrying the tool result): a short answer. Any
    non-streaming call (the ghost-text suggestion) gets an empty message.
    """

    def log_message(self, *args):  # noqa: A003
        pass

    def _sse(self, events):
        data = "".join("data: " + json.dumps(e) + "\n\n" for e in events).encode()
        data += b"data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(length).decode() or "{}")
        if not body.get("stream"):
            payload = json.dumps(
                {"choices": [{"message": {"role": "assistant", "content": ""}}]}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        already = any(m.get("role") == "tool" for m in body.get("messages", []))
        if not already:
            self._sse(
                [
                    {
                        "choices": [
                            {
                                "delta": {
                                    "tool_calls": [
                                        {
                                            "index": 0,
                                            "id": "call-1",
                                            "function": {
                                                "name": "basher",
                                                "arguments": json.dumps({"action": "quit"}),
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
            )
        else:
            self._sse(
                [
                    {
                        "choices": [
                            {
                                "delta": {"content": "Confirm below and I close Basher."},
                                "finish_reason": None,
                            }
                        ]
                    },
                    {
                        "choices": [{"delta": {}, "finish_reason": "stop"}],
                        "usage": {
                            "prompt_tokens": 20,
                            "completion_tokens": 8,
                            "total_tokens": 28,
                        },
                    },
                ]
            )


class QuitToolServer:
    """The `basher`-tool stub above, on a loopback port."""

    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), QuitToolHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def llm_config(base_url):
    return {
        "mode": "openai_compatible",
        "base_url": base_url,
        "api_key": "sk-stub",
        "model": "stub",
        "context_size": 5_000,
    }


def wait_exit(session, timeout=15.0):
    """Pump until the child exits; returns its return code, or None."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        session.pump(0.2)
        if session.proc.poll() is not None:
            return session.proc.returncode
    return None


def teardown(session):
    """Close a session whose process may already be gone."""
    if session.proc.poll() is None:
        try:
            session.quit()
            return
        except OSError:
            pass
    try:
        session.proc.wait(timeout=5)
    except Exception:
        session.proc.kill()
    try:
        os.close(session.master)
    except OSError:
        pass


def main():
    root = tempfile.mkdtemp(prefix="basher-smoke-quit-")
    checks = []
    try:
        stub = StubServer([], 0.0)
        try:
            # ---- A: the AI-mode gate (decline, then accept). ----
            session = Session(
                os.path.join(root, "ai"), 100, 30, llm_config(stub.base_url())
            )
            try:
                session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
                session.send("\x00")  # Ctrl+Space: AI mode owns the input line
                session.pump(0.5)

                session.send("exit\r")
                asked = session.wait_for(
                    lambda s: "quit Basher? [y/N]" in s.text(), timeout=10
                )
                text = session.text()
                checks.append(
                    (
                        "`exit` in AI mode asks before quitting (and starts no turn)",
                        asked and "Reasoning" not in text,
                        text[-300:],
                    )
                )

                # 2. Declining keeps the app alive.
                session.send("n")
                session.pump(1.0)
                declined = "quit cancelled" in session.text()
                checks.append(
                    (
                        "`n` declines the quit and Basher keeps running",
                        declined and session.proc.poll() is None,
                        session.text()[-300:],
                    )
                )

                # 3. Ctrl+Q — the app's own quit chord — is read as a yes while
                # the gate is open.
                session.send("exit\r")
                session.wait_for(lambda s: "quit Basher? [y/N]" in s.text(), timeout=10)
                session.send("\x11")  # Ctrl+Q
                code = wait_exit(session)
                checks.append(
                    (
                        "Ctrl+Q answers the open gate and quits cleanly (status 0)",
                        code == 0,
                        f"exit={code}",
                    )
                )
            finally:
                teardown(session)

            # ---- B: `:quit` at the shell prompt (no AI mode). ----
            shell = Session(
                os.path.join(root, "shell"), 100, 30, llm_config(stub.base_url())
            )
            try:
                shell.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
                shell.send(":quit\r")
                asked2 = shell.wait_for(
                    lambda s: "quit Basher? [y/N]" in s.text(), timeout=10
                )
                shell.send("y")
                code2 = wait_exit(shell)
                checks.append(
                    (
                        "`:quit` at the shell prompt asks, and `y` quits cleanly",
                        asked2 and code2 == 0,
                        f"asked={asked2} exit={code2}",
                    )
                )
            finally:
                teardown(shell)

            # ---- C: the assistant's `basher` tool (the model asks, the user
            # still confirms). A prose line reaches the assistant, the model
            # calls `basher {"action": "quit"}`, the tool step is visible, and
            # the confirmation appears once the turn has ended.
            quitter = QuitToolServer()
            tool_session = Session(
                os.path.join(root, "tool"), 100, 30, llm_config(quitter.base_url())
            )
            try:
                tool_session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
                # A phrase: the router sends it to the assistant (DC-044).
                tool_session.send("kan du stänga basher åt mig\r")
                called = tool_session.wait_for(
                    lambda s: "basher: quit" in s.text(), timeout=25
                )
                asked3 = tool_session.wait_for(
                    lambda s: "the assistant asked to quit Basher" in s.text(),
                    timeout=20,
                )
                tool_session.send("y")
                code3 = wait_exit(tool_session)
                checks.append(
                    (
                        "the assistant's `basher` tool asks, and `y` quits",
                        called and asked3 and code3 == 0,
                        f"called={called} asked={asked3} exit={code3}\n"
                        + tool_session.text()[-400:],
                    )
                )
            finally:
                teardown(tool_session)
                quitter.stop()
        finally:
            stub.stop()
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
    print("\nQUIT SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
