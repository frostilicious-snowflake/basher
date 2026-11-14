#!/usr/bin/env python3
"""PTY E2E for terminal control (task 087, DC-074).

The assistant must be able to control the terminal it drives, not just talk to
it: stop a command that takes too long, feed a process that waits for input,
and see what it left running. The pinned Open Terminal service has always
offered this (`DELETE /execute/{id}`, `POST /execute/{id}/input`,
`GET /execute`); Basher never used it.

This smoke drives the **real** tools against the **real** sidecar (the pinned
service; the harness's isolated config home installs or reuses it), with a
scripted stub model standing in for the LLM:

  1. The honest tool list in the request's system prompt names `run_command`,
     `kill_command`, `send_input` and `list_commands` — the model is told what
     it can do (this also proves the sidecar came up).
  2. Turn 1 calls `run_command` with `sleep 40` and `wait_seconds: 0`; the
     transcript shows the three tool steps (`ran: sleep 40`, `list_commands`,
     `kill_command`).
  3. The tool *results* travel on the wire (the transcript shows steps, not
     results): the round after `run_command` carries `still running` and a
     process id, the round after `list_commands` carries `running: 1`, and the
     round after `kill_command` carries `killed (exit -15)` — SIGTERM really
     reached the process.
  4. `:kill` at the prompt then says `no commands are running`, so the user has
     the same control the model has, and the kill was real (not just a status
     report).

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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402

ANSWER = "I stopped the command I had started."


class ScriptedStub:
    """A stub OpenAI-compatible server that scripts one tool call per round.

    The conversation is inspected on every request: the last tool result's
    `process: <id>` decides what the `kill_command` round asks for, so the id
    travels through the real tool plumbing, not a test constant.
    """

    def __init__(self):
        self.requests = []
        self.system_prompts = []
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
                for message in messages:
                    if message.get("role") == "system":
                        stub.system_prompts.append(message.get("content", ""))
                text = json.dumps(messages)
                ids = re.findall(r"process: ([0-9A-Za-z][0-9A-Za-z-]*)", text)
                rounds = sum(1 for m in messages if m.get("role") == "tool")
                self.respond(rounds, ids[-1] if ids else None)

            def respond(self, rounds, process_id):
                if rounds == 0:
                    self.tool_call(
                        "run_command",
                        {"command": "sleep 40", "wait_seconds": 0},
                        "c1",
                    )
                elif rounds == 1:
                    self.tool_call("list_commands", {}, "c2")
                elif rounds == 2:
                    if process_id is None:
                        self.sse_text("no process id reached the tools")
                    else:
                        self.tool_call(
                            "kill_command",
                            {"process_id": process_id},
                            "c3",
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
    root = tempfile.mkdtemp(prefix="basher-smoke-terminal-control-")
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
        session.send("start something long and then stop it\r")
        finished = session.wait_for(lambda s: ANSWER in s.text(), timeout=240)
        session.pump(1.0)
        text = session.text()

        system = " ".join(stub.system_prompts)
        # The tool *results* never reach the screen (the transcript shows the
        # steps), so the wire is where a tool's answer is verified.
        wire = " ".join(stub.requests)
        checks.append(
            (
                "the honest tool list names the terminal-control tools",
                all(
                    f'"{name}"' in system or name in system
                    for name in ("run_command", "kill_command", "send_input", "list_commands")
                ),
                system[-400:] if system else "(no system prompt seen)",
            )
        )
        checks.append(
            (
                "the turn completed through the real tools",
                finished,
                text[-600:],
            )
        )
        checks.append(
            (
                "the three tool steps are visible in the transcript",
                "ran: sleep 40" in text
                and "list_commands" in text
                and "kill_command" in text,
                text[-600:],
            )
        )
        checks.append(
            (
                "`run_command` reports a still-running process with an id",
                "still running" in wire and "process: " in wire,
                wire[-400:],
            )
        )
        checks.append(
            (
                "`list_commands` lists that process",
                "running: 1" in wire,
                wire[-400:],
            )
        )
        checks.append(
            (
                "`kill_command` really killed it (SIGTERM, exit -15)",
                "killed (exit -15)" in wire,
                wire[-400:],
            )
        )

        # The user's own path: `:kill` sees the same (now empty) list.
        session.send(":kill\r")
        empty = session.wait_for(
            lambda s: "no commands are running" in s.text(), timeout=15
        )
        checks.append(
            (
                "`:kill` at the prompt reports no running commands",
                empty,
                session.text()[-300:],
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
    print("\nTERMINAL CONTROL SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
