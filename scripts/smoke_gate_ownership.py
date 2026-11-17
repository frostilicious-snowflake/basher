#!/usr/bin/env python3
"""PTY E2E: a Basher gate owns its keys, scroll is Basher's, a flood never
takes the viewport, and `:reset` recovers a dead full-screen app (task 108,
DC-093).

The incident (owner, live): *"after pressing `y` to confirm a command, the
screen was filled with `y` and I can't scroll anymore."* Two facts in the code
made that reachable — the gate was classified *after* the `app_owns_screen` /
`!shell_foreground` passthrough branches (so a `y` meant for an approval went
into whatever program owned the tty), and the scrollback chords were forwarded
there too. A third: nothing pinned the viewport when a command flooded it.

This drives the real binary over a PTY with a stub LLM and reproduces each fact
on its own:

  (a) a stub turn raises an approval while a *foreground program* owns the tty
      → `y` must not reach the program; `Ctrl+C` still does; once the program
      exits the same gate is answerable;
  (b) the same while an *alt-screen app* owns the screen with the panel
      unfocused → `y` must not reach the app;
  (c) a command that prints 5 000 lines while the viewport is scrolled back
      → the viewport stays put and the strip shows `↓ N new lines`;
  (d) a program that dies *inside* the alternate screen → `Ctrl+Alt+X`
      (`:reset`) gives Basher's screen back.

The mocks are stdlib Python programs that put the tty in raw mode and report
every chunk they read as `EV:<hex>`. Raw mode turns the PTY's own echo off, so
"did the key reach the program" is a byte-level question with a byte-level
answer — a plain substring search over the screen could not tell the two apart
(the line discipline would echo the `y` either way). Everything the harness
reads off the screen goes through pyte, because Basher's renderer repaints
changed cells individually and the raw byte stream is therefore not a reliable
place to look for a word. Stub LLM only: no real calls.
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

BIN = os.environ.get("BASHER_BIN") or os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

# A destructive command is always gated, whatever the approval policy
# (`needs_approval(ConfirmRiskyOnly, ..)` → `is_destructive`). The path is a
# fixed nonexistent name, so nothing is ever deleted.
GATED_COMMAND = "rm -rf /tmp/basher-smoke-108-nonexistent"
# Only a line carrying this marker asks the stub for a gated tool call, so the
# warm-up turn (and every other turn) stays a plain answer.
TRIGGER = "GATE-NOW"
PANEL_LINE = "run the gated command %s" % TRIGGER
FINAL_ANSWER = "DONE-108"
# The stub holds its tool call back for a moment: that is the window the card
# describes — the panel turn starts, `Esc` hands the keyboard back to the app,
# and only *then* does the gate arrive.
GATE_DELAY = 3.0

# crossterm parses ESC + 0x02 as Ctrl+Alt+B and ESC + 0x18 as Ctrl+Alt+X (the
# ESC prefix sets ALT on the control byte it precedes).
CTRL_ALT_B = "\x1b\x02"
CTRL_ALT_X = "\x1b\x18"
ESC = "\x1b"
CTRL_C = "\x03"
CTRL_X = "\x18"
PAGE_UP = "\x1b[5~"
END = "\x1b[F"
ENTER = "\r"

Y_HEX = "EV:79"
CTRL_C_HEX = "EV:03"

APP_READY = "APP-READY"
FG_READY = "FG-READY"
PANEL_HEADER = "AI · side panel"
APP_MODE_HEADER = "AI · app mode"
APP_NO_SCROLLBACK = "app owns the screen · no scrollback"
SHIFT_WHEEL = "Shift+wheel to scroll"
APPROVAL_ANSWERABLE = "allow? [y/N/d/a]"
APPROVAL_WAITS = "approval waits for the program to exit"


# --- The mock programs ------------------------------------------------------
#
# Both are raw-mode readers that report what they received. `!` makes the app
# die *without* leaving the alternate screen — the stuck state of Fact 4; `m`
# makes it start tracking the mouse, so the strip has to name the Shift+wheel
# escape instead of the missing scrollback (requirement 4).

FG_MOCK = r'''
import os
import sys
import termios
import tty

fd = 0
saved = termios.tcgetattr(fd)
tty.setraw(fd)
sys.stdout.write("FG-READY\r\n")
sys.stdout.flush()
try:
    while True:
        data = os.read(fd, 64)
        if not data:
            break
        sys.stdout.write("\r\nEV:%s\r\n" % data.hex())
        sys.stdout.flush()
        if b"\x18" in data:
            break
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, saved)
'''

APP_MOCK = r'''
import os
import sys
import termios
import tty

fd = 0
saved = termios.tcgetattr(fd)
tty.setraw(fd)
sys.stdout.write("\x1b[?1049h")
sys.stdout.flush()

def paint():
    sys.stdout.write("\x1b[?25l\x1b[2J\x1b[HAPP-READY")
    sys.stdout.flush()

paint()
while True:
    data = os.read(fd, 64)
    if not data:
        break
    sys.stdout.write("\x1b[10;1HEV:%s" % data.hex())
    sys.stdout.flush()
    if b"m" in data:
        # Mouse tracking, like nano/htop/vim: the wheel becomes the app's.
        sys.stdout.write("\x1b[?1000h\x1b[?1006h")
        sys.stdout.flush()
    if b"!" in data:
        # Die inside the alternate screen: no ESC[?1049l ever reaches Basher.
        os._exit(7)
    if b"\x18" in data:
        break
sys.stdout.write("\x1b[?1049l")
sys.stdout.flush()
termios.tcsetattr(fd, termios.TCSADRAIN, saved)
'''


# --- The stub LLM -----------------------------------------------------------


class Recorder(BaseHTTPRequestHandler):
    """A stub OpenAI-compatible endpoint: a gated `run_command` for a line
    carrying `TRIGGER`, a plain answer for everything else."""

    calls = []
    lock = threading.Lock()

    def log_message(self, *args):  # noqa: A003
        pass

    def _sse(self, chunks):
        payload = "".join("data: %s\n\n" % json.dumps(c) for c in chunks)
        payload += "data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(payload.encode())
        self.wfile.flush()

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", 0))
        body = self.rfile.read(length).decode("utf-8", "replace")
        try:
            parsed = json.loads(body or "{}")
        except ValueError:
            parsed = {}
        messages = parsed.get("messages", [])
        tool_results = sum(1 for m in messages if m.get("role") == "tool")
        # The trigger is the *last* message, so a turn's own follow-up (whose
        # last message is the tool result) gets the answer, and a later turn
        # with the same marker still gets its tool call — the conversation's
        # earlier tool results must not turn every later turn into an answer.
        last = messages[-1] if messages else {}
        triggered = last.get("role") == "user" and TRIGGER in (last.get("content") or "")
        with type(self).lock:
            type(self).calls.append(tool_results)
        if triggered:
            time.sleep(GATE_DELAY)
            self._sse(
                [
                    {
                        "choices": [
                            {
                                "delta": {
                                    "tool_calls": [
                                        {
                                            "index": 0,
                                            "id": "call_1",
                                            "function": {
                                                "name": "run_command",
                                                "arguments": json.dumps(
                                                    {"command": GATED_COMMAND}
                                                ),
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
            return
        self._sse(
            [
                {
                    "choices": [
                        {"delta": {"content": FINAL_ANSWER}, "finish_reason": None}
                    ]
                },
                {"choices": [{"delta": {}, "finish_reason": "stop"}]},
            ]
        )

    @classmethod
    def reset(cls):
        with cls.lock:
            cls.calls = []

    @classmethod
    def count(cls):
        with cls.lock:
            return len(cls.calls)


class Stub:
    def __init__(self):
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Recorder)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def count(self):
        return Recorder.count()

    def stop(self):
        self.httpd.shutdown()


# --- The PTY session --------------------------------------------------------


class Session:
    """A Basher process on a PTY, plus a pyte screen of what it drew."""

    def __init__(self, root, config, cols=110, rows=32):
        self.raw = bytearray()
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.ByteStream(self.screen)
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
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.proc = subprocess.Popen(
            [BIN],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            cwd=root,
            close_fds=True,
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
            self.stream.feed(chunk)

    def text(self):
        """The screen as pyte sees it — cursor-addressed paints resolved to
        real text, which is what the user (and every assertion here) reads."""
        return "\n".join(self.screen.display)

    def strip_row(self):
        rows = self.screen.display
        return rows[-1] if rows else ""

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


def ai_config(stub):
    return {
        "llm": {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 5_000,
        },
        "ui": {"splash": "never"},
    }


def no_ai_config():
    """AI off: the 127 filter is a byte pass-through and no turn can start, so
    (c) and (d) exercise the shell path alone."""
    return {"ui": {"splash": "never"}}


def check(checks, name, passed, detail=""):
    checks.append((name, passed, detail))


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-108-")
    stub = Stub()
    error = None
    try:
        fg_mock = os.path.join(root, "fg_mock.py")
        app_mock = os.path.join(root, "app_mock.py")
        with open(fg_mock, "w") as f:
            f.write(FG_MOCK)
        with open(app_mock, "w") as f:
            f.write(APP_MOCK)

        # ---- (a) and (b): a pending gate over a program, then over an app. --
        session = Session(root, ai_config(stub))
        try:
            session.wait_for("PROMPT>", timeout=15)
            # Warm the terminal-service sidecar (the first turn bootstraps it);
            # the answer also proves the stub is reachable.
            session.send("hello there%s" % ENTER)
            session.wait_for(FINAL_ANSWER, timeout=90)
            session.wait_for("PROMPT>", timeout=30)
            session.pump(1.0)

            # --- (a) a foreground program owns the tty. ---
            Recorder.reset()
            session.send("python3 %s%s" % (fg_mock, ENTER))
            fg_ready = session.wait_for(FG_READY, timeout=20)
            # The behavioural proof that the *program* (not the shell) owns the
            # keyboard: a key reaches it.
            session.send("z")
            session.pump(1.0)
            check(
                checks,
                "(a) a foreground program owns the tty and the keyboard",
                fg_ready and "EV:7a" in session.text(),
                session.text()[-300:],
            )
            # The panel is Basher's over a foreground program (DC-083), and a
            # panel turn is how an approval is raised while the program still
            # holds the tty (card 108, Fact 1).
            session.send(CTRL_ALT_B)
            check(
                checks,
                "(a) the panel opens over the foreground program",
                session.wait_for(PANEL_HEADER, timeout=15),
                session.text()[-300:],
            )
            session.send(PANEL_LINE + ENTER)
            # `Esc` hands the keyboard back to the program *before* the gate
            # arrives: the exact window the incident happened in.
            session.send(ESC)
            session.pump(0.5)
            gated = session.wait_for(APPROVAL_WAITS, timeout=45)
            screen = session.text()
            check(
                checks,
                "(a) the gate is raised, deferred, and says why",
                gated and APPROVAL_ANSWERABLE not in screen,
                "calls=%d screen=%r" % (stub.count(), screen[-400:]),
            )
            check(
                checks,
                "(a) the strip carries the deferral notice",
                APPROVAL_WAITS in session.strip_row(),
                "strip=%r" % session.strip_row(),
            )
            session.send("y")
            session.pump(2.5)
            check(
                checks,
                "(a) `y` at a pending gate never reaches the foreground program",
                Y_HEX not in session.text(),
                "the program reported the y: %r" % session.text()[-400:],
            )
            # The control: Ctrl+C *is* forwarded, so the program can always be
            # interrupted and the shell (and the gate) regained.
            session.send(CTRL_C)
            session.pump(1.5)
            check(
                checks,
                "(a) Ctrl+C is still forwarded to the foreground program",
                CTRL_C_HEX in session.text(),
                session.text()[-400:],
            )
            # End the program: the shell takes the tty back and the same gate
            # is answerable again — the deferral is a queue, not a loss.
            session.send(CTRL_X)
            session.pump(2.0)
            before = stub.count()
            session.send("y")
            answered = session.wait_for(FINAL_ANSWER, timeout=45)
            check(
                checks,
                "(a) after the program exits the same gate is answerable",
                answered and stub.count() > before,
                "calls %d → %d screen=%r" % (before, stub.count(), session.text()[-300:]),
            )
            session.wait_for("PROMPT>", timeout=30)
            session.pump(1.0)

            # --- (b) a full-screen app owns the screen, panel unfocused. ---
            Recorder.reset()
            session.send(CTRL_ALT_B)  # close the panel again
            session.pump(1.5)
            session.send("python3 %s%s" % (app_mock, ENTER))
            app_ready = session.wait_for(APP_READY, timeout=20)
            # The behavioural proof that the app owns the keyboard: a key
            # reaches it (the mock reports every chunk it reads as `EV:<hex>`).
            session.send("z")
            session.pump(1.0)
            check(
                checks,
                "(b) an alt-screen app owns the screen and the keyboard",
                app_ready and "EV:7a" in session.text(),
                session.text()[-300:],
            )
            session.send(CTRL_ALT_B)
            check(
                checks,
                "(b) the panel opens over the app",
                session.wait_for(APP_MODE_HEADER, timeout=15),
                session.text()[-300:],
            )
            session.send(PANEL_LINE + ENTER)
            session.send(ESC)
            session.pump(0.5)
            gated = session.wait_for(APPROVAL_WAITS, timeout=45)
            screen = session.text()
            check(
                checks,
                "(b) the gate is raised, deferred, and says why",
                gated and APPROVAL_ANSWERABLE not in screen,
                "calls=%d screen=%r" % (stub.count(), screen[-400:]),
            )
            session.send("y")
            session.pump(2.5)
            check(
                checks,
                "(b) `y` at a pending gate never reaches the app",
                Y_HEX not in session.text(),
                "the app reported the y: %r" % session.text()[-400:],
            )
            session.send(CTRL_C)
            session.pump(1.5)
            check(
                checks,
                "(b) Ctrl+C is still forwarded to the app",
                CTRL_C_HEX in session.text(),
                session.text()[-400:],
            )
            session.send(CTRL_X)  # the app leaves the alt screen
            session.pump(2.0)
        except OSError as err:
            error = f"I/O error in (a)/(b) (did Basher exit?): {err}"
        finally:
            session.quit()

        # ---- (c) a flood must not drag a scrolled-back viewport. ------------
        if error is None:
            session = Session(root, no_ai_config())
            try:
                session.wait_for("PROMPT>", timeout=15)
                session.send("seq 1000 1100%s" % ENTER)
                session.wait_for("1100", timeout=20)
                session.wait_for("PROMPT>", timeout=20)
                session.pump(0.5)
                # Scroll back into the history: `PageUp` is Basher's in every
                # mode now (task 108, requirement 3).
                for _ in range(2):
                    session.send(PAGE_UP)
                session.pump(1.5)
                before = session.text()
                anchor = next(
                    (
                        line.strip()
                        for line in before.splitlines()
                        if len(line.strip()) == 4 and line.strip().isdigit()
                    ),
                    "",
                )
                check(
                    checks,
                    "(c) PageUp scrolls Basher's viewport into the history",
                    anchor != "" and "1100" not in before,
                    "anchor=%r screen=%r" % (anchor, before[-400:]),
                )
                session.send("seq 1 5000%s" % ENTER)
                session.pump(6.0)
                after = session.text()
                check(
                    checks,
                    "(c) 5 000 lines of output do not drag the viewport",
                    anchor != "" and anchor in after,
                    "anchor=%r screen=%r" % (anchor, after[-400:]),
                )
                check(
                    checks,
                    "(c) the strip says what arrived (`↓ N new lines`)",
                    "new lines" in session.strip_row() and "↓" in session.strip_row(),
                    "strip=%r" % session.strip_row(),
                )
                # `End` is the explicit way back — never an automatic yank.
                session.send(END)
                session.pump(1.5)
                live = session.text()
                check(
                    checks,
                    "(c) `End` returns to the live output",
                    "5000" in live and "new lines" not in session.strip_row(),
                    "screen=%r strip=%r" % (live[-300:], session.strip_row()),
                )
            except OSError as err:
                error = f"I/O error in (c) (did Basher exit?): {err}"
            finally:
                session.quit()

        # ---- (d) a dead alt-screen app, recovered by the reset chord. -------
        if error is None:
            session = Session(root, no_ai_config())
            try:
                session.wait_for("PROMPT>", timeout=15)
                session.send("python3 %s%s" % (app_mock, ENTER))
                check(
                    checks,
                    "(d) the app takes the alternate screen, with no scrollback",
                    session.wait_for(APP_READY, timeout=20)
                    and session.wait_for(APP_NO_SCROLLBACK, timeout=10),
                    session.text()[-300:],
                )
                # A mouse-tracking app: the wheel is the app's, so the strip
                # names the one gesture it never receives (requirement 4).
                session.send("m")
                check(
                    checks,
                    "(d) a mouse-tracking app is told about Shift+wheel",
                    session.wait_for(SHIFT_WHEEL, timeout=10),
                    session.text()[-300:],
                )
                # `!` makes the app die without leaving the alt screen: Basher
                # still believes an app owns the screen (card 108, Fact 4).
                session.send("!")
                session.pump(2.5)
                # The behavioural probe: while Basher believes an app owns the
                # screen, the panel opens as an *app-mode* split.
                session.send(CTRL_ALT_B)
                stuck = session.wait_for(APP_MODE_HEADER, timeout=15)
                session.send(CTRL_ALT_B)
                session.pump(1.5)
                check(
                    checks,
                    "(d) a program that dies inside the alt screen strands app mode",
                    stuck,
                    session.text()[-300:],
                )
                # The escape: Ctrl+Alt+X (`:reset`).
                session.send(CTRL_ALT_X)
                session.pump(3.0)
                recovered = session.wait_for("PROMPT>", timeout=20)
                screen = session.text()
                check(
                    checks,
                    "(d) the reset chord clears app mode and the shell answers",
                    recovered
                    and APP_NO_SCROLLBACK not in screen
                    and SHIFT_WHEEL not in screen,
                    "screen=%r" % screen[-400:],
                )
                # The behavioural proof the mode really cleared: the same panel
                # chord now opens the *shell prompt's* panel, not an app split.
                session.send(CTRL_ALT_B)
                shell_panel = session.wait_for(PANEL_HEADER, timeout=15)
                session.send(CTRL_ALT_B)
                session.pump(1.5)
                check(
                    checks,
                    "(d) the panel is the shell's again after the reset",
                    shell_panel and APP_MODE_HEADER not in session.text(),
                    session.text()[-300:],
                )
                # And Basher is usable again: a command runs.
                session.send("echo AFTER-RESET%s" % ENTER)
                check(
                    checks,
                    "(d) Basher's keyboard works again after the reset",
                    session.wait_for("AFTER-RESET", timeout=15),
                    session.text()[-300:],
                )
            except OSError as err:
                error = f"I/O error in (d) (did Basher exit?): {err}"
            finally:
                session.quit()
    finally:
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)

    if error is not None:
        check(checks, "every session stayed alive for its whole script", False, error)

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nGATE-OWNERSHIP SMOKE TEST PASSED")


if __name__ == "__main__":
    main()
