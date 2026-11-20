#!/usr/bin/env python3
"""PTY smoke test for the basher TUI.

Spawns the binary inside a pseudo-terminal at a fixed size, drives it with
keystrokes, and asserts that the expected shell output appears and that the AI
seam starts a turn for a command the shell cannot run. This proves the PTY, the
state machine, input forwarding, and the 127 seam all work end to end.

The harness owns its world (task 153): an isolated `XDG_CONFIG_HOME` holds a
config that enables AI against a stub OpenAI-compatible server, and the shell is
a clean `bash --noprofile --rcfile …` wrapper. No byte it reads comes from the
developer's `~/.config/basher`, their shell rc files, or any other file under
the real `$HOME`, so the verdict is identical on every machine.

The old `[basher:ai-seam]` log line this harness used to grep for no longer
exists: it was a phase-003 stub (`on_command_not_found` only logged while there
was no LLM), removed in task 005 when the seam started real turns. What proves
the seam today is the turn it starts — the stub LLM is asked about the nonsense
command, and that request is the check.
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

_LIVE_PROCS = []

# The nonsense command the shell cannot run. The trailing `|| true` is load
# bearing: with AI enabled the intent router (DC-044) sends a bare unknown word
# straight to the assistant, so it never reaches the shell and the 127 seam
# never fires. A shell operator keeps the line a *shell* line, so bash prints
# its own `command not found` (exit 127) and the seam — the safety net this
# file exists to prove — starts the turn.
NONSENSE = "thiscmddefinitelydoesnotexist123 || true"
NONSENSE_NAME = "thiscmddefinitelydoesnotexist123"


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


def drive_until(fd, text, marker, total=20.0, interval=0.8):
    """Re-send `text` every `interval` until `marker` appears in the stream.

    Resending makes the test resilient to a command landing while the shell is
    briefly not ready (e.g. during the splash-to-app transition). Returns the
    accumulated raw bytes.
    """
    buf = b""
    start = time.time()
    while time.time() - start < total:
        send(fd, text)
        buf += read_available(fd, interval)
        if marker in buf.decode("utf-8", errors="replace"):
            break
    return buf


class StubHandler(BaseHTTPRequestHandler):
    """Answer turns with a fixed reply, and record every streaming request."""

    server_version = "StubLlm/1.0"
    requests = []

    def log_message(self, *args):  # noqa: A003 - stdlib signature
        pass  # keep the PTY output clean

    def _json(self, payload):
        data = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _sse(self, chunks):
        lines = ["data: %s\n\n" % json.dumps(chunk) for chunk in chunks]
        lines.append("data: [DONE]\n\n")
        data = "".join(lines).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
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
        StubHandler.requests.append(body)
        self._sse(
            [
                {"choices": [{"delta": {"content": "ok"}, "finish_reason": None}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}]},
            ]
        )


class StubServer:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def request_names(command):
    """Whether any recorded turn request carries `command` in its messages."""
    return any(command in json.dumps(request) for request in StubHandler.requests)


def write_config(config_home, llm):
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps({"llm": llm}))


def make_clean_shell(config_home):
    """A bash that reads no rc from the developer's home (task 153)."""
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='bash-5.2$ '\nunset PROMPT_COMMAND\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


def main():
    stub = StubServer()
    config_home = tempfile.mkdtemp(prefix="basher-smoke-test-")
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

    # The whole world lives under `config_home`: the config, the state log and
    # the data dir, so nothing is written to or read from the real `$HOME`.
    env = dict(os.environ)
    env["SHELL"] = make_clean_shell(config_home)
    env["XDG_CONFIG_HOME"] = config_home
    env["XDG_STATE_HOME"] = os.path.join(config_home, "state")
    env["XDG_DATA_HOME"] = os.path.join(config_home, "data")
    # `config_dir()`/`state_dir()` read the XDG vars first on every platform
    # (task 153); `APPDATA` is set too so a Windows build that falls through to
    # `dirs::config_dir` still lands in the throwaway world. (This harness uses
    # `pty`, so it only runs on unix — `scripts/smoke_windows.py` is the ConPTY
    # counterpart.)
    env["APPDATA"] = config_home
    env.pop("PROMPT_COMMAND", None)

    master, slave = pty.openpty()
    # Set a fixed window size on the slave.
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        cwd=config_home,
        close_fds=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)

    out = b""
    phase_echo = b""
    phase_seam = b""
    returncode = None
    try:
        # 1) Let the splash run a moment, then skip it with a key.
        out += read_available(master, 0.6)
        send(master, "a")  # any key skips the splash

        # 2) Settle while the clean shell prints its first prompt.
        out += read_available(master, 2.0)

        # 3) Run a command; re-send until its output marker appears.
        phase_echo = drive_until(master, "echo MARKER_$((6*7))\r", "MARKER_42")

        # 4) Run a nonsense command: the shell 127s, the seam starts a turn for
        #    it, and the turn reaches the stub. Re-send until the stub records
        #    the request (the first send can land before the shell is ready).
        deadline = time.time() + 20.0
        while time.time() < deadline:
            send(master, NONSENSE + "\r")
            phase_seam += read_available(master, 1.0)
            if request_names(NONSENSE_NAME):
                break

        # 5) Exit the shell, then quit Basher.
        send(master, "exit\r")
        out += read_available(master, 1.0)
        send(master, "\x11")  # Ctrl+Q quits Basher
        time.sleep(0.5)

        proc.wait(timeout=10)
        out += read_available(master, 0.5)
        returncode = proc.returncode
    finally:
        os.close(master)
        stub.stop()
        shutil.rmtree(config_home, ignore_errors=True)

    echo_text = phase_echo.decode("utf-8", errors="replace")
    seam_text = phase_seam.decode("utf-8", errors="replace")
    print("=== captured length:", len(out), "===\n")

    checks = {
        "shell ran command (MARKER_42)": "MARKER_42" in echo_text,
        # The seam fired iff a turn started at all — the stub saw a streaming
        # request. With the operator line the shell owns it, so the only way a
        # turn can begin is the seam reacting to the shell's 127.
        "AI seam fired": len(StubHandler.requests) >= 1,
        # …and that the nonsense command is what was forwarded, not a generic
        # prompt: the turn carried the offending line's name.
        "seam named the command": request_names(NONSENSE_NAME),
    }

    ok = True  # noqa: F841
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {returncode}")
    if returncode != 0:
        ok = False

    if not ok:
        full = out.decode("utf-8", errors="replace")
        print("\n=== echo phase (last 1200 chars) ===")
        print(echo_text[-1200:])
        print("\n=== seam phase (last 800 chars) ===")
        print(seam_text[-800:])
        print("\n=== full tail (last 800 chars) ===")
        print(full[-800:])
        print("\n=== stub requests ===")
        print(json.dumps(StubHandler.requests, indent=2)[:2000])
        sys.exit(1)
    print("\nSMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
