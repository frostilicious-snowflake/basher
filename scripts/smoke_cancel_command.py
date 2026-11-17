#!/usr/bin/env python3
"""PTY E2E for cancelling a running command (task 111, DC-094).

Stop means stop: an `Esc` during a turn whose `run_command` is still running
must cancel the *command*, not only the thinking. The stub model starts
`sleep 45` with a 300 s budget (the tool blocks in the sidecar's 15 s
long-polls); the harness then presses `Esc` and checks the whole path:

  1. The head shows the running command with its process id
     (`> ran: sleep 45 (pid …)`) — `CommandStarted` reached the UI before
     the poll loop settled.
  2. The cancel notice appears promptly (the UI thread sends the
     `kill_process`; the blocked tool call cannot).
  3. The turn commits with `> stopped` — the stop flag ends the turn at the
     next round boundary (no further model round), and the cancelled step is
     committed with its mark, so the work is not erased.
  4. No orphan: `:kill` at the prompt reports no running commands. `sleep 45`
     cannot finish on its own in ~20 s and the harness never kills — so the
     process dying is the SIGTERM the UI thread sent.

Needs the pinned service to be installable (network on the first run, uv cache
afterwards). Stub LLM only: no real model calls.
"""
import json
import os
import re
import shutil
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402

ANSWER = "The sleep was cancelled."


class ScriptedStub:
    """One `run_command` (a long `sleep`), then the final answer.

    The round after the tool result — whatever it says (a normal finished
    outcome, because the settle read sees the SIGTERM land) — ends the turn.
    """

    def __init__(self):
        self.requests = []
        stub = self

        class Handler(BaseHTTPRequestHandler):
            server_version = "StubLlm/1.0"

            def log_message(self, *args):  # noqa: N802, A003 - stdlib signature
                pass

            def do_POST(self):  # noqa: N802
                length = int(self.headers.get("content-length", 0))
                body = self.rfile.read(length).decode("utf-8", "replace")
                stub.requests.append(body)
                try:
                    messages = json.loads(body).get("messages", [])
                except ValueError:
                    messages = []
                rounds = sum(1 for m in messages if m.get("role") == "tool")
                if rounds == 0:
                    self.tool_call(
                        "run_command",
                        {"command": "sleep 45", "wait_seconds": 300},
                        "c1",
                    )
                else:
                    self.sse_text(ANSWER)

            def sse(self, chunks):
                lines = ["data: %s\n\n" % json.dumps(chunk) for chunk in chunks]
                lines.append("data: [DONE]\n\n")
                data = "".join(lines).encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def tool_call(self, name, args, call_id):
                self.sse(
                    [
                        {
                            "choices": [
                                {
                                    "delta": {
                                        "tool_calls": [
                                            {
                                                "index": 0,
                                                "id": call_id,
                                                "function": {
                                                    "name": name,
                                                    "arguments": json.dumps(args),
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

            def sse_text(self, text):
                self.sse(
                    [
                        {"choices": [{"delta": {"content": text}, "finish_reason": None}]},
                        {
                            "choices": [
                                {
                                    "delta": {},
                                    "finish_reason": "stop",
                                }
                            ],
                            "usage": {
                                "prompt_tokens": 10,
                                "completion_tokens": 10,
                                "total_tokens": 20,
                            },
                        },
                    ]
                )

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-cancel-command-")
    stub = ScriptedStub()
    session = Session(
        os.path.join(root, "p"),
        120,
        40,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 50_000,
        },
    )
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("run a long sleep\r")

        # The head shows the running command with its process id — the
        # `CommandStarted` event landed before the poll loop settled.
        pid_line = session.wait_for(
            lambda s: "ran: sleep 45" in s.text() and "(pid" in s.text(),
            timeout=60,
        )
        checks.append(
            (
                "the head shows the running command with its process id",
                pid_line,
                session.text()[-400:],
            )
        )

        # Esc: the cancel notice must appear promptly (the UI thread issues
        # the `kill_process`; the tool is blocked in a 15 s long-poll).
        started = time.monotonic()
        session.send("\x1b")
        cancelled = session.wait_for(
            lambda s: "stopped: cancelling" in s.text(), timeout=2
        )
        elapsed = time.monotonic() - started
        checks.append(
            (
                "the cancel notice appears within ~1 s of the Esc",
                cancelled and elapsed < 2.0,
                f"elapsed={elapsed:.2f}s tail={session.text()[-200:]}",
            )
        )

        # The stop flag ends the turn at the next round boundary (the model
        # is not asked again), and the cancelled step is committed with its
        # mark — the work is not erased (task 086's precedent).
        committed = session.wait_for(lambda s: "> stopped" in s.text(), timeout=60)
        session.pump(1.0)
        text = session.text()
        checks.append(
            (
                "the turn commits with `> stopped`",
                committed,
                text[-600:],
            )
        )
        stepped = re.search(r"ran: sleep 45 [✓✗]", text) is not None
        checks.append(
            (
                "the cancelled step is committed with its mark (not erased)",
                stepped,
                text[-600:],
            )
        )

        # No orphan: the service's own list is the source of truth for the
        # commands it started.
        session.send(":kill\r")
        empty = session.wait_for(
            lambda s: "no commands are running" in s.text(), timeout=15
        )
        checks.append(
            (
                "no orphan: `:kill` reports no running commands",
                empty,
                session.text(),
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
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
    print("\nCANCEL COMMAND SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
