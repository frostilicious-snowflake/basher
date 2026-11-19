#!/usr/bin/env python3
"""PTY E2E for AI notes (task 054, DC-049).

A stub OpenAI-compatible HTTP server stands in for the LLM. It can emit a
`remember` or a `recall` tool call, and it records the **system message** of
every turn request — that is where the auto-injected notes index lives.

The flow, across two Basher processes over one isolated config home:

Process 1
  1. Turn 1 asks a question; the stub calls `remember` with NOTE_TEXT. The
     tool's result ("saved note #1 …") commits as a transcript step, and
     `basher/notes.jsonl` gains the record. The *first* request carries no
     notes section (an empty store means a byte-identical prompt).
  2. Turn 2's request **system prompt contains NOTE_TEXT** (the auto-index),
     the stub calls `recall`, and the tool result carries the note back.
  3. `:notes` lists it (id + text).

Process 2 (restart, same config home)
  4. Turn 3's system prompt still contains NOTE_TEXT — persistence proved on
     the wire, not by a file read.
  5. `:notes rm 1` tombstones it (a `forget` record on disk).
  6. Turn 4's system prompt no longer contains the note and its `recall` call
     returns "no notes match".

No real LLM is involved.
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

BIN = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

_LIVE_PROCS = []

NOTE_TEXT = "This machine runs Debian 13 trixie with apt and systemd."
NOTE_TAG = "os"

ANSWER_REMEMBERED = "Noted the Debian fact."
ANSWER_RECALLED = "The machine runs Debian 13 trixie."
ANSWER_ABSENT = "The machine runs nothing I noted."

# The test sets the scenario before each turn:
#   name     — "remember" or "recall"
#   recalls  — how many recall tool results the conversation already carries
SCENARIO = {"name": "remember", "recalls": 0}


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
    """Answer turns with a scripted tool call, and log what the app sent."""

    server_version = "StubLlm/1.0"
    requests = []

    def log_message(self, *args):  # noqa: A003 - stdlib signature
        pass  # keep the PTY output clean

    def _sse(self, chunks):
        lines = ["data: %s\n\n" % json.dumps(chunk) for chunk in chunks]
        lines.append("data: [DONE]\n\n")
        data = "".join(lines).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _tool_call(self, name, args, call_id):
        return [
            {
                "choices": [
                    {
                        "delta": {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": call_id,
                                    "function": {"name": name, "arguments": json.dumps(args)},
                                }
                            ]
                        },
                        "finish_reason": None,
                    }
                ]
            },
            {"choices": [{"delta": {}, "finish_reason": "tool_calls"}]},
        ]

    def _answer(self, text):
        chunks = [
            {"choices": [{"delta": {"content": word + " "}, "finish_reason": None}]}
            for word in text.split(" ")
        ]
        self._sse(chunks)

    def _json(self, payload):
        data = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):  # noqa: N802 - stdlib signature
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length).decode() or "{}")
        if not body.get("stream"):
            # The ghost-text suggestion call: never a turn.
            self._json({"choices": [{"message": {"role": "assistant", "content": ""}}]})
            return

        messages = body.get("messages", [])
        system = ""
        tool_outputs = []
        for message in messages:
            role = message.get("role")
            content = message.get("content") or ""
            if role == "system" and not system:
                system = content
            elif role == "tool" and isinstance(content, str):
                tool_outputs.append(content)
        recalls = sum(
            1
            for text in tool_outputs
            if text.startswith("#") or text.startswith("no notes match")
        )
        remembers = sum(
            1
            for text in tool_outputs
            if text.startswith("saved note") or text.startswith("updated note")
        )
        StubHandler.requests.append(
            {
                "scenario": SCENARIO["name"],
                "system": system,
                "has_note_in_system": NOTE_TEXT in system,
                "tool_outputs": tool_outputs,
            }
        )

        if SCENARIO["name"] == "remember":
            if remembers == 0:
                self._sse(
                    self._tool_call(
                        "remember",
                        {"text": NOTE_TEXT, "tags": [NOTE_TAG]},
                        "call_remember_1",
                    )
                )
            else:
                self._answer(ANSWER_REMEMBERED)
            return

        if recalls <= SCENARIO["recalls"]:
            self._sse(
                self._tool_call(
                    "recall", {"query": "debian"}, "call_recall_%d" % recalls
                )
            )
        else:
            self._answer(ANSWER_RECALLED if recalls == 1 else ANSWER_ABSENT)


class StubServer:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def write_config(config_home, llm):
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
        # 160 columns: the `:notes` listing line is long and must not wrap
        # past the notice bar.
        width, height = 160, 30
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
            cwd=config_home,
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
        return "\n".join(
            self.screen.display[i].rstrip() for i in range(self.screen.lines)
        )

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


def turn(session, phrase):
    """Start a turn with a phrase the shell cannot run (the 404 path)."""
    session.send(phrase + "\r")


def requests_for(scenario):
    return [r for r in StubHandler.requests if r["scenario"] == scenario]


def main():
    stub = StubServer()
    checks = []
    config_home = tempfile.mkdtemp(prefix="basher-smoke-notes-")
    notes_path = os.path.join(config_home, "basher", "notes.jsonl")
    write_config(
        config_home,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 8_000,
        },
    )

    # ---- Process 1: save a note, then read it back. ----
    SCENARIO.update(name="remember", recalls=0)
    first = Session(config_home)
    try:
        first.wait_for(lambda s: "user@host" in s.text(), timeout=10)

        turn(first, "tell me about this machine")
        remembered = first.wait_for(lambda s: ANSWER_REMEMBERED in s.text(), timeout=20)
        checks.append(
            ("turn 1: the remember tool ran and the answer committed",
             remembered and "remember: This machine runs Debian" in first.text(),
             first.text()[-800:])
        )
        with open(notes_path) as f:
            raw = f.read() if os.path.exists(notes_path) else ""
        checks.append(
            ("turn 1: notes.jsonl holds the note",
             NOTE_TEXT in raw and '"scope":"machine"' in raw,
             raw[:400])
        )
        remember_requests = requests_for("remember")
        checks.append(
            ("turn 1: the first prompt has a notes section only once a note exists",
             len(remember_requests) >= 2
             and "Notes you saved" not in remember_requests[0]["system"]
             and not remember_requests[0]["has_note_in_system"],
             str([r["has_note_in_system"] for r in remember_requests]))
        )

        # ---- Turn 2: the auto-index and recall. ----
        SCENARIO.update(name="recall", recalls=0)
        # The trailing `?` matters on macOS: `/usr/bin/what` exists, so an
        # unpunctuated line starting with it is asked about by the intent
        # router (DC-068) instead of going straight to the assistant.
        turn(first, "what did you note about the os?")
        recalled = first.wait_for(lambda s: ANSWER_RECALLED in s.text(), timeout=20)
        recall_requests = requests_for("recall")
        checks.append(
            ("turn 2: the turn ran", recalled, first.text()[-800:])
        )
        checks.append(
            ("turn 2: the request's system prompt carries the note (auto-index)",
             any(r["has_note_in_system"] for r in recall_requests),
             str([r["has_note_in_system"] for r in recall_requests]))
        )
        checks.append(
            ("turn 2: recall returned the note text",
             any(
                 any(NOTE_TEXT in out for out in r["tool_outputs"])
                 for r in recall_requests
             ),
             str([r["tool_outputs"] for r in recall_requests]))
        )

        # ---- `:notes` lists it in the scrollable reply overlay (BR-017). ----
        first.send(":notes\r")
        listed = first.wait_for(
            lambda s: "#1 [os]" in s.text()
            and "Debian 13 trixie" in s.text()
            and "notes (1)" in s.text(),
            timeout=8,
        )
        checks.append(
            (":notes lists the saved note (id, tags, text)",
             listed,
             first.text()[-800:])
        )
        checks.append(
            (":notes did not leak to the shell",
             "bash: :notes" not in first.text() and ":notes: command not found" not in first.text(),
             first.text()[-300:])
        )
        # The overlay owns the keyboard: close it before the next line.
        first.send("\x1b")
        first.pump(0.5)

        # ---- `:note` hand-seeds a note (the human half of the store). ----
        first.send(":note ubuntu machines use snap\r")
        seeded = first.wait_for(
            lambda s: "notes: saved #2 — ubuntu machines use snap" in s.text(),
            timeout=8,
        )
        with open(notes_path) as f:
            seeded_raw = f.read()
        checks.append(
            (":note hand-seeds a note (same store, same validation)",
             seeded and '"session":"human"' in seeded_raw,
             first.text()[-600:])
        )
    finally:
        first.quit()

    # ---- Process 2: a restart proves persistence on the wire. ----
    SCENARIO.update(name="recall", recalls=0)
    second = Session(config_home)
    try:
        second.wait_for(lambda s: "user@host" in s.text(), timeout=10)

        turn(second, "what did you note about the os?")
        persisted = second.wait_for(lambda s: ANSWER_RECALLED in s.text(), timeout=20)
        after_restart = requests_for("recall")
        checks.append(
            ("restart: the note still survives in the system prompt",
             persisted and any(r["has_note_in_system"] for r in after_restart),
             str([r["has_note_in_system"] for r in after_restart]))
        )
        checks.append(
            ("restart: recall still returns it",
             any(
                 any(NOTE_TEXT in out for out in r["tool_outputs"])
                 for r in after_restart
             ),
             str([r["tool_outputs"] for r in after_restart]))
        )

        # ---- `:notes rm` tombstones it. ----
        second.send(":notes rm 1\r")
        removed = second.wait_for(lambda s: "notes: removed #1" in s.text(), timeout=8)
        checks.append((":notes rm removes the note", removed, second.text()[-600:]))

        # ---- Turn 4: the next turn cannot recall it. ----
        SCENARIO.update(name="recall", recalls=1)
        turn(second, "what did you note about the os now?")
        second.wait_for(lambda s: ANSWER_ABSENT in s.text(), timeout=20)
        final_requests = requests_for("recall")[len(after_restart):]
        checks.append(
            ("after rm: the system prompt no longer carries the note",
             bool(final_requests) and not any(r["has_note_in_system"] for r in final_requests),
             str([r["has_note_in_system"] for r in final_requests]))
        )
        checks.append(
            ("after rm: the next turn cannot recall it",
             bool(final_requests)
             and any(
                 any(out.startswith("no notes match") for out in r["tool_outputs"])
                 for r in final_requests
             ),
             str([r["tool_outputs"] for r in final_requests]))
        )
    finally:
        second.quit()

    with open(notes_path) as f:
        final_raw = f.read() if os.path.exists(notes_path) else ""
    checks.append(
        ("after rm: a forget tombstone is on disk",
         '"kind":"forget"' in final_raw, final_raw[-400:])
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
    print("\nNOTES SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance.
        reap_children()