#!/usr/bin/env python3
"""PTY E2E for the human lane and the prompt queue (task 110, DC-095).

While the agent works the user is no longer locked out: a Basher-owned lane
(`▌ you: …▌`) sits under the prompt, its Enter routes through the same
`intent::route` as always (a shell command runs *now*, an assistant line is
queued FIFO), a shell command the user typed holds a **step lease** the
agent's `run_command` waits for, and a stop keeps the queue.

Four sessions, one per surface:

  A. The lane itself: typing during a turn echoes in the lane and the PTY
     receives nothing until Enter (a); a bracketed paste during the turn
     lands in the lane with its newlines collapsed (h, task 127); the shell
     command typed in the lane runs *during* the turn (b); the lease makes
     the agent's next command wait for the user's own (e) — proved with a
     file only the user's command creates, which the agent's `cat` reads; two
     assistant lines are queued, counted in the strip, and run after the
     commit in order (c).
  B. A stop: the queue survives it and is offered (`│ queued: …` + the strip
     count), `Esc` never kills the command the *user* is running (d), and a
     `:`-command typed into the active lane runs its built-in instead of
     reaching the shell or the assistant (g, task 112/BR-009).
  C. The control: the scripted turn with the lane never touched — the rows
     the commit writes.
  D. The lane used and emptied: the *same* rows as C, byte for byte — the
     lane's text never leaks into the commit (f).
  E. A bracketed paste during a turn: the text lands in the lane with its
     newlines collapsed, and never reaches the shell's line (h, task 127).

Needs the pinned service to be installable (network on the first run, uv cache
afterwards) — the lease only exists for the sidecar's `run_command`. Stub LLM
only: no real model calls.
"""
import json
import os
import shutil
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402

# The lease marker: the user's command creates it, the agent's command reads
# it. One fixed path for every session, so the transcripts carry the same
# command line.
LEASE_FILE = os.path.join(tempfile.gettempdir(), "basher-human-lane-lease.txt")

# The commands, written once so the sessions cannot drift.
USER_ECHO = "echo HUMAN-LANE-OK"
USER_LEASE = f"sleep 8; echo LEASE-OK > {LEASE_FILE}"
AGENT_CAT = f"cat {LEASE_FILE}"


class LaneStub:
    """A scripted stub LLM: one step per request, in order.

    Steps:
      `("delay", secs)`           — wait before responding (the turn thinks).
      `("tool", name, args, id)`  — a tool call.
      `("text", text)`            — a final answer.
      `("text+tool", prefix)`     — an answer carrying the agent's own tool
                                    output (the lease proof reads it back).
    The last step repeats once the script is exhausted.
    """

    def __init__(self, script):
        # A `("delay", secs)` step belongs to the *next* response, so the
        # script stays one entry per request: `[(delay, step), …]`.
        self.steps = []
        pending = 0.0
        for step in script:
            if step[0] == "delay":
                pending += step[1]
                continue
            self.steps.append((pending, step))
            pending = 0.0
        self.requests = []
        self.lock = threading.Lock()
        stub = self

        class Handler(BaseHTTPRequestHandler):
            server_version = "StubLlm/1.0"

            def log_message(self, *args):  # noqa: N802, A003 - stdlib signature
                pass

            def do_POST(self):  # noqa: N802
                length = int(self.headers.get("content-length", 0))
                body = self.rfile.read(length).decode("utf-8", "replace")
                try:
                    messages = json.loads(body).get("messages", [])
                except ValueError:
                    messages = []
                with stub.lock:
                    index = len(stub.requests)
                    stub.requests.append(body)
                delay, step = stub.steps[min(index, len(stub.steps) - 1)]
                if delay:
                    time.sleep(delay)
                try:
                    self.respond(step, messages)
                except OSError:
                    # The client hung up (a stop mid-answer): the stub has
                    # nothing to say to a closed socket.
                    pass

            def respond(self, step, messages):
                kind = step[0]
                if kind == "tool":
                    self.tool_call(step[1], step[2], step[3])
                elif kind == "text":
                    self.sse_text(step[1])
                elif kind == "text+tool":
                    self.sse_text(f"{step[1]} {tool_lease(messages)}")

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
                            "choices": [{"delta": {}, "finish_reason": "stop"}],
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


def tool_lease(messages):
    """What the agent's `cat` saw: a fixed marker, so the answer is the same
    in every session (the process id and the log path are not — which is what
    makes two transcripts comparable at all).

    The lease is proved by this: the user's command writes the marker file
    eight seconds after it starts, so an agent that did not wait reads a file
    that does not exist yet and answers `LEASE-NOT-READY`."""
    joined = " ".join(
        str(message.get("content", ""))
        for message in messages
        if message.get("role") == "tool"
    )
    return "LEASE-OK" if "LEASE-OK" in joined else "LEASE-NOT-READY"


def session_for(root, stub, width=140, height=45):
    return Session(
        root,
        width,
        height,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 50_000,
        },
    )


def transcript_rows(session, prompt_row):
    """The rows the commit wrote: from the row holding the prompt to the row
    before the shell's fresh prompt. The lane is drawn in the frame, never in
    the grid, so these rows are the commit's own content."""
    rows = session.rows()
    start = None
    for index, row in enumerate(rows):
        if prompt_row in row:
            start = index
            break
    if start is None:
        return None
    out = []
    for row in rows[start:]:
        if row.startswith("PROMPT>"):
            return out
        out.append(row)
    return None


def has_row(session, text):
    return any(row.strip() == text for row in session.rows())


def run_session_a(checks):
    """The lane: echo, run-now, the queue, the lease, and the drain order."""
    root = tempfile.mkdtemp(prefix="basher-human-lane-a-")
    stub = LaneStub(
        [
            ("delay", 12.0),
            ("tool", "run_command", {"command": AGENT_CAT, "wait_seconds": 30}, "c1"),
            ("text+tool", "TURN-ONE-DONE"),
            ("text", "FIRST-QUEUED-RAN"),
            ("text", "SECOND-QUEUED-RAN"),
        ]
    )
    session = session_for(os.path.join(root, "p"), stub)
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("do the thing\r")
        session.wait_for(lambda s: "▌ do the thing" in s.text(), timeout=20)

        # (a) Typing during the turn echoes in the lane; the PTY gets nothing.
        session.send(USER_ECHO)
        echoed = session.wait_for(lambda s: f"▌ you: {USER_ECHO}" in s.text(), timeout=10)
        text = session.text()
        checks.append(("a: typing during a turn echoes in the lane", echoed, text[-500:]))
        checks.append(
            (
                "a: the shell's line never received the keystrokes",
                f"PROMPT> {USER_ECHO}" not in text and not has_row(session, "HUMAN-LANE-OK"),
                text[-500:],
            )
        )

        # (b) Enter runs it *now* — the turn is still running.
        session.send("\r")
        ran = session.wait_for(lambda s: has_row(s, "HUMAN-LANE-OK"), timeout=15)
        still_running = "assistant:" in session.text()
        checks.append(
            (
                "b: a shell command typed in the lane runs during the turn",
                ran and still_running,
                session.text()[-500:],
            )
        )

        # (c) Two assistant lines are queued and counted in the strip. The
        # shell is idle at its prompt here: the lane owns the keys (a
        # foreground job's keys are the job's, DC-083 — that is the point of
        # the lease, not a hole).
        session.send("first queued\r")
        session.send("second queued\r")
        counted = session.wait_for(lambda s: "2 queued" in s.text(), timeout=10)
        checks.append(
            ("c: the strip counts the queued prompts", counted, session.text()[-400:])
        )

        # (e) The lease: the user's own command holds the working tree when the
        # agent's `run_command` fires, so the agent reads the marker file the
        # user's command has not written yet unless it waited.
        if os.path.exists(LEASE_FILE):
            os.remove(LEASE_FILE)
        session.send(USER_LEASE + "\r")
        waited = session.wait_for(
            lambda s: "waiting for your command" in s.text(), timeout=10
        )
        checks.append(
            (
                "e: the strip says the agent waits for the user's command",
                waited,
                session.text()[-400:],
            )
        )

        # The turn finishes; the agent's command ran *after* the user's.
        done = session.wait_for(lambda s: "TURN-ONE-DONE" in s.text(), timeout=90)
        text = session.text()
        checks.append(
            (
                "e: the agent's command waited — it read the marker the user's command wrote",
                done and "LEASE-OK" in text and "LEASE-NOT-READY" not in text,
                text[-600:],
            )
        )

        # (c) The queue drains FIFO after the commit.
        first = session.wait_for(lambda s: "FIRST-QUEUED-RAN" in s.text(), timeout=60)
        second = session.wait_for(lambda s: "SECOND-QUEUED-RAN" in s.text(), timeout=60)
        text = session.text()
        checks.append(
            (
                "c: the queue drains after the commit, in order",
                first
                and second
                and text.index("FIRST-QUEUED-RAN") < text.index("SECOND-QUEUED-RAN"),
                text[-600:],
            )
        )
        # (f) No lane row survives into the scrollback.
        session.pump(1.0)
        lane_rows = [row for row in session.rows() if "▌ you:" in row]
        checks.append(
            (
                "f: no lane row survives in the committed scrollback",
                not lane_rows,
                f"lane rows: {lane_rows}",
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)


def run_session_b(checks):
    """A stop keeps the queue, and never kills the user's own command."""
    root = tempfile.mkdtemp(prefix="basher-human-lane-b-")
    stub = LaneStub(
        [
            ("tool", "run_command", {"command": "sleep 30", "wait_seconds": 300}, "c1"),
            ("text", "AFTER-THE-STOP"),
        ]
    )
    session = session_for(os.path.join(root, "p"), stub)
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("run a long command\r")
        session.wait_for(
            lambda s: "ran: sleep 30" in s.text() and "(pid" in s.text(), timeout=60
        )

        # The queue is filled while the shell is idle at its prompt.
        session.send("kept prompt\r")
        session.wait_for(lambda s: "1 queued" in s.text(), timeout=10)

        # The user's own command, while the agent's runs. It holds the tty, so
        # an `Esc` now is *its* key (DC-083/DC-093) — and it must not kill it.
        # The arithmetic substitution keeps the *output* (`RUNNING-2`) out of
        # the typed line, so seeing it is proof the job really ran.
        session.send(
            "sleep 1; echo RUNNING-$((1+1)); sleep 12; echo SURVIVED-$((3+3))\r"
        )
        started = session.wait_for(
            lambda s: any("RUNNING-2" in row for row in s.rows()), timeout=25
        )
        session.send("\x1b")
        session.pump(1.5)
        text = session.text()
        still_running = "assistant:" in text and "· stopped" not in text
        survived = session.wait_for(
            lambda s: any("SURVIVED-6" in row for row in s.rows()), timeout=25
        )
        checks.append(
            (
                "d: an Esc while the user's command runs never kills it (and never stops the turn)",
                started and survived and still_running,
                session.text()[-600:],
            )
        )

        # The shell owns the tty again: now `Esc` stops the turn (and cancels
        # the *agent's* command — card 111).
        session.send("\x1b")
        stopped = session.wait_for(lambda s: "· stopped" in s.text(), timeout=60)
        checks.append(
            (
                "d: a stop still stops the turn once the shell is back",
                stopped,
                session.text()[-600:],
            )
        )

        # The queue is kept and offered — and not drained automatically.
        session.pump(1.5)
        text = session.text()
        offered = "│ queued: kept prompt" in text and "1 queued" in text
        not_drained = not has_row(session, "▌ kept prompt")
        checks.append(
            (
                "d: a stop keeps the queue and offers it",
                offered and not_drained,
                text[-600:],
            )
        )

        # (g) A `:`-command typed while the queue keeps the lane active runs
        # Basher's own dispatch (task 112, BR-009): it is never a shell line
        # (bash's 127 would hand it to the assistant) and never chat, and the
        # queued prompt is untouched.
        session.send(":ro\r")
        readonly = session.wait_for(
            lambda s: "read-only mode on" in s.text(), timeout=10
        )
        session.pump(0.5)
        text = session.text()
        checks.append(
            (
                "g: a `:`-command in the lane runs its built-in, not the assistant",
                readonly
                and not has_row(session, "▌ :ro")
                and "│ queued: kept prompt" in text,
                text[-500:],
            )
        )
        # Put read-only back so the rest of the session is unchanged.
        session.send(":ro\r")
        session.wait_for(lambda s: "read-only mode off" in s.text(), timeout=10)

        # (g2) The reported command itself: `:settings` typed while the queue
        # keeps the lane active opens the panel directly. Before the fix it
        # reached bash, the 127 seam started a turn, and the panel opened only
        # after the model's reply (as its `basher` action).
        session.send(":settings\r")
        opened = session.wait_for(lambda s: "basher — settings" in s.text(), timeout=20)
        session.send("\x1b")
        session.pump(1.0)
        text = session.text()
        checks.append(
            (
                "g2: a `:settings` in the lane opens the panel with no assistant turn",
                opened and "▌ :settings" not in text,
                text[-500:],
            )
        )

        # Enter runs the next queued prompt (the offer's promise): the queued
        # line becomes a turn of its own, with its own transcript row.
        session.send("\r")
        ran = session.wait_for(lambda s: has_row(s, "▌ kept prompt"), timeout=60)
        checks.append(
            (
                "d: Enter runs the next queued prompt",
                ran,
                session.text()[-400:],
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)


def run_session_paste(checks):
    """(h) A bracketed paste during a turn lands in the human lane, its
    newlines collapsed (task 127, BR-002) — never silently dropped.

    Needs no sidecar: the turn is a plain prose ask the stub answers with
    text, so the lane is the only surface the paste can reach."""
    root = tempfile.mkdtemp(prefix="basher-human-lane-paste-")
    stub = LaneStub([("delay", 12.0), ("text", "PASTE-TURN-DONE")])
    session = session_for(os.path.join(root, "p"), stub)
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("do the thing\r")
        session.wait_for(lambda s: "▌ do the thing" in s.text(), timeout=20)

        # A bracketed paste (Ctrl+Shift+V) mid-turn: the CRLF inside collapses
        # to one space, and the text appears in the lane rather than vanishing.
        session.send("\x1b[200~pasted-line-one\r\npasted-line-two\x1b[201~")
        pasted = session.wait_for(
            lambda s: "▌ you: pasted-line-one pasted-line-two" in s.text(),
            timeout=10,
        )
        text = session.text()
        checks.append(
            (
                "h: a bracketed paste during a turn lands in the lane",
                pasted,
                text[-500:],
            )
        )
        # The PTY never saw the pasted text (it is the lane's, not the shell's).
        checks.append(
            (
                "h: the pasted text never reached the shell's line",
                "PROMPT> pasted-line-one" not in text,
                text[-500:],
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)


def scripted_turn_rows(root, use_lane):
    """One identical scripted turn, with or without the lane in use; returns
    the rows its commit wrote."""
    stub = LaneStub(
        [
            ("tool", "run_command", {"command": AGENT_CAT, "wait_seconds": 30}, "c1"),
            ("text+tool", "TURN-ONE-DONE"),
        ]
    )
    session = session_for(os.path.join(root, "p"), stub)
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("do the thing\r")
        session.wait_for(lambda s: "▌ do the thing" in s.text(), timeout=20)
        if use_lane:
            # The lane is opened, edited, and submitted *during* the turn —
            # then it is empty again when the commit happens.
            session.send(USER_ECHO)
            session.wait_for(lambda s: f"▌ you: {USER_ECHO}" in s.text(), timeout=10)
            session.send("\r")
            session.wait_for(lambda s: has_row(s, "HUMAN-LANE-OK"), timeout=15)
        session.wait_for(lambda s: "TURN-ONE-DONE" in s.text(), timeout=90)
        session.pump(2.0)
        return transcript_rows(session, "▌ do the thing")
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()


def run_control_sessions(checks):
    """(f) The commit is byte-neutral when the lane is empty: the same turn
    with the lane used and emptied writes the same rows as with no lane."""
    with open(LEASE_FILE, "w") as f:
        f.write("LEASE-OK\n")
    root_c = tempfile.mkdtemp(prefix="basher-human-lane-c-")
    root_d = tempfile.mkdtemp(prefix="basher-human-lane-d-")
    try:
        rows_c = scripted_turn_rows(root_c, use_lane=False)
        rows_d = scripted_turn_rows(root_d, use_lane=True)
        checks.append(
            (
                "f: an empty lane commits the same rows as no lane at all",
                rows_c is not None and rows_c == rows_d and len(rows_c) >= 2,
                f"no lane: {rows_c}\nlane used: {rows_d}",
            )
        )
        checks.append(
            (
                "f: the shell's prompt follows the transcript (no blank row)",
                rows_c is not None
                and rows_c[-1].strip() != ""
                and all("▌ you:" not in row for row in rows_c),
                f"rows: {rows_c}",
            )
        )
    finally:
        shutil.rmtree(root_c, ignore_errors=True)
        shutil.rmtree(root_d, ignore_errors=True)
        if os.path.exists(LEASE_FILE):
            os.remove(LEASE_FILE)


def main():
    checks = []
    run_session_a(checks)
    run_session_b(checks)
    run_session_paste(checks)
    run_control_sessions(checks)

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nHUMAN LANE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
