#!/usr/bin/env python3
"""PTY E2E for full-screen app ownership of the keyboard (task 057, DC-047).

The defect: Basher applied its hotkeys and its line mirror to every key, even
while nano/vim/less/htop owned the alternate screen. In nano, `Ctrl+X` started
"explain last output", `Ctrl+Q` quit Basher, and typed text + Enter could be
read as a shell line (an AI turn or a `:`-builtin) — the app could not be
driven, and the app's keys polluted the shell log.

The deterministic check uses a mock alt-screen program (never nano): it enters
the alternate screen with `ESC[?1049h`, paints a marker, reports every chunk
it reads as `EV:<hex>` (cursor-addressed, so the byte capture's newline
splitting cannot fake it), and exits on `Ctrl+X` (like nano).

Checks:
  1. Entering the app flips Basher into app mode: the topbar shows the
     clickable `Panel(Ctrl+Alt+B)` item and keeps `Commands(F1)`.
  2. `Ctrl+Q` reaches the app (0x11) and does not quit Basher.
  3. Typed text + Enter reaches the app (0x68..0x0d) and starts no AI turn
     (zero stub LLM calls, no answer on screen, no `command not found`).
  4. `Ctrl+Alt+B` opens the side panel over the app (task 058); `Esc`
     returns the keyboard to the app and keeps the panel visible, and a
     second `Ctrl+Alt+B` closes it.
  5. `Ctrl+X` reaches the app (0x18) and exits it (no explain turn).
  6. After the app exits, Basher keys return: the `APP` hint is gone, `F1`
     and `:help` open the palette again, and `Ctrl+Q` quits Basher.
  7. The app's keys never reached the journal as shell lines.

Stub LLM only: no real calls.
"""
import json
import os
import shutil
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubHandler, reap_children  # noqa: E402

ANSWER = "I have answered your question."

CTRL_Q = "\x11"
CTRL_X = "\x18"
# crossterm parses ESC + 0x02 as Ctrl+Alt+B (the ESC prefix sets ALT on the
# control key it precedes), so this is the wire form of the escape gesture.
CTRL_ALT_B = "\x1b\x02"
F1 = "\x1bOP"

APP_MARKER = "MOCK-APP-READY"
PANEL_ITEM = "Panel(Ctrl+Alt+B)"

# The mock program: enter the alt screen, paint the marker + a rolling event
# log with cursor addressing, and exit on Ctrl+X. No dependencies beyond the
# stdlib, no timing sensitivity: every read is painted before the next.
MOCK_SOURCE = r'''
import os
import sys
import termios
import time
import tty

fd = 0
saved = termios.tcgetattr(fd)
tty.setraw(fd)
sys.stdout.write("\x1b[?1049h")
sys.stdout.flush()
log = []

def paint():
    out = ["\x1b[?25l", "\x1b[2J", "\x1b[H", "MOCK-APP-READY"]
    for i, event in enumerate(log[-8:]):
        out.append("\x1b[%d;1HEV:%s" % (3 + i, event))
    sys.stdout.write("".join(out))
    sys.stdout.flush()

paint()
try:
    while True:
        data = os.read(fd, 64)
        if not data:
            break
        log.append(data.hex())
        paint()
        if b"\x18" in data:
            # Give the harness a moment to observe the report before the alt
            # screen is left (the grid switches back and the row is gone).
            time.sleep(0.8)
            break
finally:
    sys.stdout.write("\x1b[?1049l")
    sys.stdout.flush()
    termios.tcsetattr(fd, termios.TCSADRAIN, saved)
'''


class CountingStub:
    """The smoke stub server, plus a request counter (zero is the assertion)."""

    def __init__(self, chunks):
        calls = []
        self.calls = calls

        class Handler(StubHandler):
            def do_POST(self):  # noqa: N802
                calls.append(1)
                super().do_POST()

        handler = type(
            "H",
            (Handler,),
            {"chunks": chunks, "delay": 0.0, "pause_before_done": 0.0},
        )
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-app-mode-")
    mock_path = os.path.join(root, "mock_app.py")
    with open(mock_path, "w") as f:
        f.write(MOCK_SOURCE)
    stub = CountingStub([ANSWER])
    session = Session(
        os.path.join(root, "p"),
        120,
        32,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 5_000,
        },
    )
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)

        # ---- 1. The mock takes the alternate screen; Basher shows app mode. ----
        session.send("python3 %s\r" % mock_path)
        ready = session.wait_for(lambda s: APP_MARKER in s.text(), timeout=20)
        text = session.text()
        checks.append(
            (
                "the app enters the alternate screen and paints its marker",
                ready,
                text[-300:],
            )
        )
        checks.append(
            (
                "the topbar shows the clickable `Panel(Ctrl+Alt+B)` item and keeps `Commands(F1)`",
                PANEL_ITEM in text and "Commands(F1)" in text and "APP · Ctrl+Alt+B" not in text,
                text[:300],
            )
        )

        # ---- 2. Ctrl+Q is the app's key, not Basher's quit. ----
        session.send(CTRL_Q)
        got_q = session.wait_for(lambda s: "EV:11" in s.text(), timeout=5)
        checks.append(
            (
                "Ctrl+Q reaches the app (0x11) and does not quit Basher",
                got_q and session.proc.poll() is None,
                session.text()[-300:],
            )
        )

        # ---- 3. Typed text + Enter is the app's input, no AI turn. ----
        session.send("hello\r")
        # The app may read the whole line as one chunk (`68656c6c6f0d`) or
        # byte by byte, depending on scheduling; either proves the bytes
        # arrived verbatim and in order.
        arrived = session.wait_for(
            lambda s: "EV:68656c6c6f0d" in s.text()
            or all(x in s.text() for x in ["EV:68", "EV:65", "EV:0d"]),
            timeout=8,
        )
        session.pump(1.0)
        text = session.text()
        checks.append(
            (
                "typed text + Enter reaches the app as raw bytes",
                arrived,
                text[-400:],
            )
        )
        checks.append(
            (
                "no AI turn starts (zero LLM calls, no answer, no shell error)",
                not stub.calls
                and ANSWER not in text
                and "command not found" not in text
                and APP_MARKER in text,
                f"llm calls: {len(stub.calls)}; {text[-300:]}",
            )
        )

        # ---- 4. Ctrl+Alt+B is the one Basher key: it toggles the side panel. ----
        # Task 058 replaced the interim palette menu with the panel; the
        # keyboard policy (this one chord, nothing else) is unchanged.
        session.send(CTRL_ALT_B)
        opened = session.wait_for(
            lambda s: "AI · app mode" in s.text(), timeout=8
        )
        checks.append(
            (
                "Ctrl+Alt+B opens the side panel over the app",
                opened and session.proc.poll() is None,
                session.text()[-400:],
            )
        )
        checks.append(
            (
                "the topbar still shows `Panel(Ctrl+Alt+B)` while the panel is open",
                opened and PANEL_ITEM in session.text(),
                session.text()[:300],
            )
        )
        session.send("\x1b")
        session.pump(0.5)
        checks.append(
            (
                "Esc returns the keyboard to the app and keeps the panel visible",
                APP_MARKER in session.text() and "AI · app mode" in session.text(),
                session.text()[-300:],
            )
        )
        # The app gets its keys back: this typed line reaches it (not the panel).
        session.send("back\r")
        session.pump(0.8)
        checks.append(
            (
                "after Esc the app receives typed keys again",
                "EV:6261636b0d" in session.text()
                or all(x in session.text() for x in ["EV:62", "EV:61", "EV:0d"]),
                session.text()[-300:],
            )
        )
        session.send(CTRL_ALT_B)
        closed = session.wait_for(
            lambda s: "AI · app mode" not in s.text(), timeout=5
        )
        session.pump(0.5)
        checks.append(
            (
                "a second Ctrl+Alt+B closes the panel; the app still owns the screen",
                closed and APP_MARKER in session.text(),
                session.text()[-300:],
            )
        )

        # ---- 5. Ctrl+X reaches the app and exits it (no explain turn). ----
        session.send(CTRL_X)
        exited = session.wait_for(lambda s: "EV:18" in s.text(), timeout=5)
        session.pump(0.8)
        checks.append(
            (
                "Ctrl+X reaches the app (0x18) and exits it; explain never runs",
                exited
                and ANSWER not in session.text()
                and not stub.calls,
                f"llm calls: {len(stub.calls)}; {session.text()[-300:]}",
            )
        )

        # ---- 6. Basher keys return after the app exits. ----
        back = session.wait_for(
            lambda s: "PROMPT>" in s.text() and APP_MARKER not in s.text(),
            timeout=10,
        )
        session.pump(0.5)
        hint_gone = PANEL_ITEM not in session.text()
        checks.append(
            (
                "after exit the shell prompt is back and the panel item is gone",
                back and hint_gone,
                session.text()[-300:],
            )
        )
        session.send(F1)
        f1 = session.wait_for(
            lambda s: "commands — type to filter" in s.text(), timeout=8
        )
        session.send("\x1b")
        session.wait_for(lambda s: "commands — " not in s.text(), timeout=5)
        session.send(":help\r")
        help_opened = session.wait_for(
            lambda s: "commands — type to filter" in s.text(), timeout=8
        )
        session.send("\x1b")
        session.wait_for(lambda s: "commands — " not in s.text(), timeout=5)
        checks.append(
            ("F1 and `:help` work again after the app exits", f1 and help_opened,
             session.text()[-300:])
        )

        # ---- 7. App keys were never journaled as shell lines. ----
        journal = os.path.join(
            root, "p", "config", "basher", "journal", "commands.jsonl"
        )
        journaled = ""
        if os.path.exists(journal):
            with open(journal) as f:
                journaled = f.read()
        checks.append(
            (
                "the app's keys never became shell lines in the journal",
                "hello" not in journaled and "EV:" not in journaled,
                journaled[-300:] if journaled else "(no journal)",
            )
        )

        # ---- 8. Ctrl+Q quits Basher at the shell prompt again. ----
        session.send(CTRL_Q)
        try:
            session.proc.wait(timeout=10)
            quit_ok = True
        except Exception:  # subprocess.TimeoutExpired
            quit_ok = False
        checks.append(
            (
                "Ctrl+Q quits Basher at the prompt after the app exited",
                quit_ok,
                "basher still running" if not quit_ok else "",
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            # The final check may already have quit Basher and closed the pty.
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
    print("\nAPP-MODE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()