#!/usr/bin/env python3
"""PTY E2E: a foreground program's input never reaches the assistant (task 098).

The bug (owner, 2026-11-16): `scp test.txt root@…:/tmp/` correctly reached its
password prompt, but the password typed there — plus Enter — was mirrored by
Basher's line watcher and, being no command, routed to the assistant, which
printed the password in plain sight. The root cause: the watcher assumed every
armed typed line was the shell's readline; it never checked whether a
*foreground job* owned the tty (a running `scp`/`ssh`/`sudo`/`cat` is its own
foreground process group, `tcgetpgrp`).

This drives the real binary over a PTY with a stub LLM that records every
request body, and proves:

  1. prose at the shell prompt reaches the assistant (the positive control —
     it also proves a leak would be *caught*);
  2. while a foreground program owns the terminal, a secret line typed at it
     never appears in any model request;
  3. after the program ends, prose reaches the assistant again (the mirror was
     re-armed).

Stdlib only (no pyte): the assertions are about *what the model received*,
which the raw PTY stream cannot fake, so no screen emulation is needed.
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

BIN = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

SECRET = "TOPSECRET-9f3a1c-password"
PROSE = "please summarize the meeting notes for me"
PROSE2 = "and tell me about the weather tomorrow"


class Recorder(BaseHTTPRequestHandler):
    """A stub OpenAI-compatible endpoint that records every request body."""

    bodies = []
    lock = threading.Lock()

    def log_message(self, *args):  # noqa: A003
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length).decode("utf-8", "replace")
        with type(self).lock:
            type(self).bodies.append(body)
        if '"stream":true' in body or '"stream": true' in body:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            delta = {"choices": [{"delta": {"content": "Understood."}, "finish_reason": None}]}
            final = {
                "choices": [{"delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15},
            }
            self.wfile.write(b"data: " + json.dumps(delta).encode() + b"\n\n")
            self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            return
        payload = json.dumps({"choices": [{"message": {"content": "Understood."}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class Stub:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Recorder)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def saw(self, needle):
        with Recorder.lock:
            return any(needle in body for body in Recorder.bodies)

    def count(self):
        with Recorder.lock:
            return len(Recorder.bodies)

    def stop(self):
        self.httpd.shutdown()


class Session:
    def __init__(self, root, config):
        self.raw = bytearray()
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        with open(os.path.join(config_home, "basher", "config.json"), "w") as f:
            f.write(json.dumps(config))
        rc = os.path.join(root, "clean.rc")
        with open(rc, "w") as f:
            f.write("PS1='PROMPT> '\nunset PROMPT_COMMAND\n")
        wrapper = os.path.join(root, "clean.sh")
        with open(wrapper, "w") as f:
            f.write(f"#!/bin/bash\nexec /bin/bash --noprofile --rcfile {rc} -i\n")
        os.chmod(wrapper, 0o755)
        env = dict(os.environ)
        env["SHELL"] = wrapper
        env["HOME"] = os.path.join(root, "home")
        os.makedirs(env["HOME"], exist_ok=True)
        env["XDG_CONFIG_HOME"] = config_home
        env["XDG_STATE_HOME"] = os.path.join(root, "state")
        env["XDG_DATA_HOME"] = os.path.join(root, "data")
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
        self.proc = subprocess.Popen(
            [BIN], stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
        )
        os.close(slave)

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

    def text(self):
        return self.raw.decode("utf-8", "replace")

    def wait_for(self, needle, timeout=25.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.2)
            if needle in self.text():
                return True
        return False

    def send(self, text):
        os.write(self.master, text.encode())

    def quit(self):
        try:
            self.send("\x11")
        except OSError:
            pass
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        try:
            os.close(self.master)
        except OSError:
            pass


def wait_request(session, stub, needle, timeout):
    """Pump the PTY (so Basher is never blocked on a full buffer) until the
    stub has recorded a request containing `needle`."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        session.pump(0.2)
        if stub.saw(needle):
            return True
    return False


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-fg-")
    stub = Stub()
    error = None
    try:
        session = Session(
            root,
            {
                "llm": {
                    "mode": "openai_compatible",
                    "base_url": stub.base_url(),
                    "api_key": "sk-stub",
                    "model": "stub",
                    "context_size": 5_000,
                },
                "ui": {"splash": "never"},
            },
        )
        try:
            session.wait_for("PROMPT>", timeout=15)

            # 0. Warm-up + positive control: a prose line reaches the stub.
            #    The first turn bootstraps the Open Terminal sidecar (~10 s);
            #    later turns are fast. This proves the stub *would* catch a
            #    leak, so "no leak" below is not a false negative.
            session.send(PROSE + "\r")
            reached = wait_request(session, stub, PROSE, timeout=60)
            checks.append(
                (
                    "prose at the prompt reaches the assistant (control)",
                    reached,
                    f"requests: {stub.count()}",
                )
            )
            # Let the turn finish so the shell prompt comes back.
            session.wait_for("Understood.", timeout=30)
            session.pump(1.0)

            # 1. A foreground program owns the tty: its input is never routed.
            #    `bash -c 'echo FG_READY; cat'` is one external job, so when
            #    FG_READY is on screen the job (not the shell) owns the tty —
            #    exactly the `scp` password-prompt situation. No turn is
            #    running now, so nothing swallows the keys.
            session.send("bash -c 'echo FG_READY; cat'\r")
            ready = session.wait_for("FG_READY", timeout=15)
            session.send(SECRET + "\r")
            session.pump(3.0)
            leaked = stub.saw(SECRET)
            checks.append(
                ("a foreground program takes the terminal", ready, session.text()[-200:])
            )
            checks.append(
                (
                    "a password typed at a foreground program never reaches the assistant",
                    not leaked,
                    f"leaked={leaked}; requests: {stub.count()}",
                )
            )

            # 2. End the job (Ctrl+C) and let the shell take the tty back; the
            #    mirror is re-armed and prose routes again (a leak would have
            #    been caught by the same path as step 0).
            session.send("\x03")
            session.pump(2.0)
            session.send(PROSE2 + "\r")
            resumed = wait_request(session, stub, PROSE2, timeout=30)
            checks.append(
                (
                    "prose reaches the assistant again after the program ends",
                    resumed,
                    f"requests: {stub.count()}",
                )
            )
        except OSError as err:
            error = f"I/O error (did Basher exit?): {err}; tail={session.text()[-300:]!r}"
        finally:
            session.quit()
    finally:
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)

    if error is not None:
        checks.append(("the session stayed alive for the whole script", False, error))

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nFOREGROUND-PASSTHROUGH SMOKE TEST PASSED")


if __name__ == "__main__":
    main()
