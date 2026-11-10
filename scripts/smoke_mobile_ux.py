#!/usr/bin/env python3
"""PTY E2E matrix for the owner's mobile/44-column defects (task 033).

One driver, two sizes (44x24 and 80x24). The effective width on the owner's
Termux-over-SSH session is ~44 columns; every assertion is width-driven and
must hold at both sizes (no mobile-specific code paths).

Covered per size:
  1. `command not found` + AI enabled starts the turn directly (DC-032):
     no `[y/N]` choice, the transcript appears after the stub's answer.
  2. The committed transcript wraps at word boundaries at the current width
     (no `your home dire / ctory` mid-word breaks).
  3. The AI-mode editor row keeps the captured prompt intact after a turn
     commits (no `khas hayar@host:~ $` redraw-race hole).
  4. The context ring renders only in the bottom strip (never in the topbar)
     and its percentage is used/total (not a stale 0% after a turn).
  5. The builtin mirror is re-armed after a turn commit: `:trust` is
     intercepted, not leaked to bash.
  6. Unterminated quotes that start with a command keep the `[y/N]` choice;
     declining reaches PS2 (task 051: a quoted *phrase* is prose and goes to
     the assistant without asking).
     With AI disabled both the 404 and the quote paths are plain shell
     errors / PS2 with no Basher UI.
  7. Ghost text renders after the debounce (live confirmation with the real
     config at 44 columns — exactly ONE real LLM call — and the stub at 80),
     and clips cleanly at the row edge.

LLM budget: exactly one real ghost request (44x24). Everything else uses a
local stub server (SSE for turns, JSON for the ghost).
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

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher")

_LIVE_PROCS = []

ANSWER = (
    "Your home directory is /home/user and it contains your configuration "
    "files and your projects. The current folder is where you started the shell."
)
GHOST = "pwd"
GHOST_LONG = "find . -maxdepth 3 -name '*.rs' -print | head -n 40  # a deliberately long ghost"
SPINNER_FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"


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
    """OpenAI-compatible stub: SSE for turns, JSON for the ghost call.

    The 404 turn is answered after a short delay so a regression to the old
    `[y/N]` choice would be visible on screen when the driver samples it.
    """

    def log_message(self, *args):  # noqa: A003
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length).decode("utf-8", "replace")
        if '"stream":true' in body or '"stream": true' in body:
            # Turns: stream the answer as SSE (the agent's client path).
            if "nonsensecmd" in body:
                time.sleep(1.5)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for word in ANSWER.split(" "):
                chunk = {"choices": [{"delta": {"content": word + " "}, "finish_reason": None}]}
                self.wfile.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
                self.wfile.flush()
            final = {
                "choices": [{"delta": {}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 42, "completion_tokens": 12, "total_tokens": 54},
            }
            self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            return
        # Ghost: a non-streaming completion.
        suggestion = GHOST_LONG if "what edge" in body else GHOST
        payload = json.dumps({"choices": [{"message": {"content": suggestion}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class StubServer:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def write_config(config_home, llm: dict):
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

    def __init__(self, width, height, config_home):
        self.width = width
        self.height = height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        self.raw = bytearray()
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
            self.raw.extend(chunk)
            self.stream.feed(chunk)

    def send(self, text):
        os.write(self.master, text.encode())

    def type_slow(self, text, settle=0.08):
        for char in text:
            self.send(char)
            self.pump(settle)

    def rows(self):
        return [self.screen.display[i].rstrip() for i in range(self.height)]

    def row(self, index):
        return self.screen.display[index].rstrip()

    def text(self):
        return "\n".join(self.rows())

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


def answer_rows_width(width):
    """The expected committed answer rows: greedy wrap at width - 2 (the
    answer indent), each row prefixed by the indent."""
    max_len = width - 2
    rows = []
    current = ""
    for word in ANSWER.split():
        if current and len(current) + 1 + len(word) > max_len:
            rows.append("  " + current)
            current = ""
        current = word if not current else current + " " + word
    rows.append("  " + current)
    return rows


def check(checks, name, passed, detail=""):
    checks.append((name, bool(passed), detail))


def run_stub_matrix(width, height, stub):
    """Defects 1, 2, 3, 4, 5(stub), 6 with the stub LLM."""
    checks = []
    config_home = tempfile.mkdtemp(prefix=f"basher-mobile-{width}-")
    write_config(
        config_home,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 5_000,
        },
    )
    session = Session(width, height, config_home)
    try:
        session.wait_for(lambda s: "user@host" in s.text(), timeout=10)
        # ---- Defect 6 (direct 404) + 2 (wrap) + 4 (ring) ----
        session.send("nonsensecmd\r")
        session.pump(0.8)
        during = session.text()
        check(
            checks,
            "404 direct: no [y/N] choice appears while the turn starts",
            "[y/N]" not in during and "talk to the assistant" not in during,
            during[-500:],
        )
        answered = session.wait_for(lambda s: "current folder is where" in s.text(), timeout=15)
        check(
            checks,
            "404 direct: the turn starts and its answer commits",
            answered,
            session.text()[-500:],
        )
        check(
            checks,
            "404 direct: the filtered 127 line never reaches the grid",
            "command not found" not in session.text(),
            session.text()[-400:],
        )

        topbar = session.row(0)
        strip = session.row(height - 1)
        check(
            checks,
            "ring: the topbar carries no ring/percentage",
            "%" not in topbar and "▮" not in topbar and "▯" not in topbar,
            topbar,
        )
        check(checks, "ring: the bottom strip carries the gauge", "ctx " in strip, strip)
        percent = 0
        if "%" in strip:
            digits = ""
            for char in strip.split("ctx ", 1)[-1]:
                if char.isdigit():
                    digits += char
                elif digits:
                    break
            percent = int(digits or 0)
        filled = strip.split("ctx ", 1)[-1].count("▮") if "ctx " in strip else -1
        expected_filled = (percent + 10) // 20
        check(
            checks,
            "ring: the percentage is used/total (nonzero after a turn)",
            percent > 0,
            f"percent={percent} strip={strip!r}",
        )
        check(
            checks,
            "ring: the gauge blocks agree with the percentage",
            filled == expected_filled,
            f"filled={filled} percent={percent} strip={strip!r}",
        )

        expected = answer_rows_width(width)
        got = [row for row in session.rows() if row.startswith("  ") and row.strip()]
        answer_detected = [row for row in got if "Your home" in row or "home directory" in row]
        check(
            checks,
            "wrap: the committed answer rows are the word-wrapped rows",
            bool(answer_detected) and got == expected,
            f"expected={expected} got={got}",
        )
        rows = session.rows()
        answer_text = " ".join(row.strip() for row in got)
        check(
            checks,
            "wrap: no mid-word break (the full answer survives whole)",
            all(word in answer_text for word in ANSWER.split()),
            answer_text,
        )
        check(
            checks,
            "wrap: every committed row fits the width",
            all(len(row) <= width for row in rows),
            max((len(r) for r in rows), default=0),
        )

        # ---- Defect 1 (builtin re-arm after a committed turn) ----
        session.send(":trust\r")
        session.pump(0.6)
        after_builtin = session.text()
        check(
            checks,
            "builtin: :trust after a turn commit hits the builtin path",
            "trust:" in after_builtin,
            after_builtin[-400:],
        )
        check(
            checks,
            "builtin: :trust did not leak to bash",
            "bash: :trust" not in after_builtin and ":trust: command not found" not in after_builtin,
            after_builtin[-400:],
        )

        # ---- Defect 3 (AI-mode prompt capture after a commit) ----
        session.send("\x00")  # Ctrl+Space: AI mode
        session.wait_for(lambda s: "(AI active)" in s.text(), timeout=5)
        session.pump(0.6)
        ai_before = [row for row in session.rows() if "(AI active)" in row]
        check(
            checks,
            "ai row: the captured prompt renders intact on entry",
            any("(AI active) user@host:~ $" in row for row in ai_before),
            ai_before,
        )
        session.type_slow("hello")
        session.send("\r")
        session.pump(6.0)
        ai_after = [row for row in session.rows() if "(AI active)" in row]
        check(
            checks,
            "ai row: the prompt is intact after a turn commits",
            any("(AI active) user@host:~ $" in row for row in ai_after),
            ai_after,
        )
        check(
            checks,
            "ai row: no mid-redraw hole (`khas hayar`)",
            "khas hayar" not in session.text(),
            session.text()[-400:],
        )
        session.send("\x00")  # back to shell mode
        session.pump(0.5)

        # ---- Defect 6 (quotes keep the choice; decline -> PS2) ----
        # Task 051: the quote question now only fires when the line *starts
        # with a command* — otherwise a quoted phrase is prose and goes
        # straight to the assistant. `echo` makes it the ambiguous case.
        session.send('echo "the time\r')
        session.wait_for(
            lambda s: "unterminated quote" in s.text() and "[y/N]" in s.text(),
            timeout=6,
        )
        quote_screen = session.text()
        check(
            checks,
            "quote: the choice still appears (genuinely ambiguous)",
            "unterminated quote" in quote_screen and "[y/N]" in quote_screen,
            quote_screen[-500:],
        )
        session.send("n")
        session.wait_for(lambda s: any(row.strip() == ">" for row in s.rows()), timeout=6)
        check(
            checks,
            "quote: declining releases the Enter into PS2",
            any(row.strip() == ">" for row in session.rows()),
            session.text()[-400:],
        )
        session.send("\x03")  # Ctrl+C aborts PS2
        session.pump(0.8)
        session.send("\x15")  # clear any leftover line
        session.pump(0.3)
        # Ctrl+C/Ctrl+U disarm the conservative mirror: submit an empty line
        # to re-arm it (the ghost tier requires an armed mirror).
        session.send("\r")
        session.pump(0.6)

        # ---- Defect 5 (ghost renders, stub) + clean row-edge clipping ----
        session.type_slow("what is my current folder")
        ghost_seen = session.wait_for(
            lambda s: "pwd" in s.text(), timeout=6
        )
        check(checks, "ghost (stub): a suggestion renders after the debounce", ghost_seen, session.text()[-300:])
        session.send("\x15")
        session.pump(0.5)
        session.send("\r")
        session.pump(0.6)
        session.type_slow("what edge")
        session.pump(2.5)
        edge_rows = session.rows()
        long_row = next((row for row in edge_rows if "what edge" in row), "")
        clipped = GHOST_LONG[: max(1, width - len("user@host:~ $ what edge ") - 1)]
        check(
            checks,
            "ghost: long suggestions clip at the row edge without wrapping",
            len(long_row) <= width and clipped[:8] in long_row and not any(
                GHOST_LONG[8:] in row for row in edge_rows
            ),
            f"row={long_row!r} width={width}",
        )
        session.send("\x15")
        session.pump(0.3)
    finally:
        session.quit()
        shutil.rmtree(config_home, ignore_errors=True)
    return checks


def run_ai_off_matrix(width, height):
    """Defect 6 with AI disabled: plain shell errors, no Basher UI."""
    checks = []
    config_home = tempfile.mkdtemp(prefix=f"basher-off-{width}-")
    write_config(
        config_home,
        {
            "mode": "disabled",
            "base_url": "http://127.0.0.1:9",
            "api_key": "",
            "model": "stub",
            "context_size": 0,
        },
    )
    session = Session(width, height, config_home)
    try:
        session.wait_for(lambda s: "user@host" in s.text(), timeout=10)
        session.send("nonsensecmd\r")
        session.pump(1.5)
        off_text = session.text()
        check(
            checks,
            "ai off: the plain shell error is visible",
            "command not found" in off_text and "nonsensecmd" in off_text,
            off_text[-400:],
        )
        check(
            checks,
            "ai off: no AI UI (no badge, no [y/N])",
            "(AI active)" not in off_text and "[y/N]" not in off_text,
            off_text[-400:],
        )
        session.send("what's the time\r")
        session.pump(1.0)
        quote_off = session.text()
        check(
            checks,
            "ai off: the quote path is not intercepted",
            "unterminated quote" not in quote_off and "(AI active)" not in quote_off,
            quote_off[-400:],
        )
        check(
            checks,
            "ai off: the Enter reaches PS2",
            any(row.strip() == ">" for row in session.rows()),
            quote_off[-400:],
        )
        session.send("\x03")
        session.pump(0.6)
        # The ring is hidden when no conversation/context exists.
        strip = session.row(height - 1)
        check(checks, "ai off: the strip keeps mode/tokens/cwd without a ring", "ctx " not in strip, strip)
        session.send("\x15")
        session.pump(0.3)
    finally:
        session.quit()
        shutil.rmtree(config_home, ignore_errors=True)
    return checks


def run_real_ghost(width, height):
    """The owner's live 44-column confirmation: ONE real ghost call."""
    checks = []
    real = os.path.expanduser("~/.config/basher/config.json")
    if not os.path.exists(real):
        check(checks, "ghost (real): config present", False, real)
        return checks
    with open(real) as f:
        config = json.load(f)
    llm = config.get("llm", {})
    if not llm.get("api_key"):
        check(checks, "ghost (real): API key configured", False, "no key in ~/.config/basher/config.json")
        return checks
    config_home = tempfile.mkdtemp(prefix="basher-real-ghost-")
    write_config(config_home, llm)  # a copy: the real settings, isolated dir
    session = Session(width, height, config_home)
    try:
        session.wait_for(lambda s: "user@host" in s.text(), timeout=10)
        started = time.time()
        session.type_slow("what is my current folder")
        # The typed phrase wraps at 44: the continuation row is exactly "er"
        # (plus any ghost text after the cursor).
        def ghost_appeared(s):
            for row in s.rows():
                stripped = row.lstrip()
                if stripped.startswith("er"):
                    rest = stripped[2:]
                    for frame in SPINNER_FRAMES:
                        rest = rest.replace(frame, "")
                    if rest.strip():
                        return True
            return False

        seen = session.wait_for(ghost_appeared, timeout=40, interval=0.5)
        latency = time.time() - started
        check(
            checks,
            f"ghost (real, {llm.get('model')}): the suggestion renders",
            seen,
            f"latency={latency:.1f}s screen={session.text()[-400:]}",
        )
        print(f"[info] real ghost latency at {width} cols: {latency:.1f}s")
        session.send("\x15")
        session.pump(0.3)
    finally:
        session.quit()
        shutil.rmtree(config_home, ignore_errors=True)
    return checks


def main():
    stub = StubServer()
    all_checks = []
    try:
        sizes = [(44, 24), (80, 24)]
        for width, height in sizes:
            print(f"\n=== {width}x{height} ===")
            all_checks.extend(run_stub_matrix(width, height, stub))
        # The live ghost confirmation: the owner's 44-column size (one real
        # LLM call). The 80-column ghost rendering is covered by the stub.
        # SMOKE_NO_REAL=1 skips it for zero-cost repeat runs (CI).
        if os.environ.get("SMOKE_NO_REAL"):
            print("[info] SMOKE_NO_REAL set: skipping the live ghost call")
        else:
            all_checks.extend(run_real_ghost(44, 24))
        for width, height in sizes:
            print(f"\n=== {width}x{height} (AI disabled) ===")
            all_checks.extend(run_ai_off_matrix(width, height))
    finally:
        stub.stop()

    ok = True
    for name, passed, detail in all_checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed and detail:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(all_checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()