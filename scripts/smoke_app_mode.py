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

Task 085 (DC-072) adds a second session. The defect: the assistant's surfaces
did not know about app mode, so an app's own output could start a turn and a
turn's transcript could paint over the app.

  8. The app's own `command not found` line stays visible on its screen — the
     127-output filter must not eat a full-screen app's output.
  9. The app's output starts no assistant turn (zero new LLM calls, no
     `Reasoning`/answer over the app).
 10. A turn that is running when a full-screen app takes the screen never
     paints over it: a turn is started in the side panel during the app's
     startup window (the one Basher surface DC-083 keeps live over a
     foreground program — the shell's `Ctrl+X` explain no longer reaches
     Basher there, it is the program's key), the panel is closed again, and
     the app takes the screen with the turn still running; its transcript
     can then only land in the panel and must never paint over the app
     (task 085 / DC-072).
 11. The deferred answer is in the side panel (Ctrl+Alt+B), and the app is
     intact when the panel closes.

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
# Task 091 (DC-078): the topbar names the platform's own chord —
# `Panel(F12)` on macOS (where a default terminal cannot send ⌃⌥), the
# `Ctrl+Alt+B` form everywhere else.
MACOS = sys.platform == "darwin"
PANEL_ITEM = "Panel(F12)" if MACOS else "Panel(Ctrl+Alt+B)"

# The mock program: enter the alt screen, paint the marker + a rolling event
# log with cursor addressing, and exit on Ctrl+X. No dependencies beyond the
# stdlib, no timing sensitivity: every read is painted before the next.
MOCK_SOURCE = r'''
import os
import sys
import termios
import time
import tty

# An optional startup delay (seconds) before the alternate screen: this is the
# window opencode spends probing capabilities, during which Basher is still at
# its own prompt (task 085).
delay = float(sys.argv[1]) if len(sys.argv) > 1 else 0.0

fd = 0
saved = termios.tcgetattr(fd)
tty.setraw(fd)
if delay:
    # A little pre-alt-screen output, like a TUI's capability queries.
    sys.stdout.write("\x1b[?25l\x1b[?2031h")
    sys.stdout.flush()
    time.sleep(delay)
sys.stdout.write("\x1b[?1049h")
sys.stdout.flush()
log = []

# The app's own error line: a full-screen app may print anything, including a
# phrase the 127 filter looks for. `!` asks the mock to print it (task 085).
NEEDLE = "\x1b[20;1Hbash: frobnicate: command not found\r\n"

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
        if b"!" in data:
            sys.stdout.write(NEEDLE)
            sys.stdout.flush()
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

    def __init__(self, chunks, **overrides):
        calls = []
        self.calls = calls

        class Handler(StubHandler):
            def do_POST(self):  # noqa: N802
                calls.append(1)
                super().do_POST()

        attrs = {"chunks": chunks, "delay": 0.0, "pause_before_done": 0.0}
        attrs.update(overrides)
        handler = type("H", (Handler,), attrs)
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
        text = session.text()
        checks.append(
            (
                "after exit the shell is back, the panel closed, and its item stays (DC-076)",
                back and "AI · app mode" not in text and PANEL_ITEM in text,
                text[-300:],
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

        # ---- Task 085 (DC-072): the AI never paints over a full-screen app. ----
        # A fresh session: its own stub, held open (`pause_before_done`) so the
        # turn is still streaming when the app takes the screen.
        stub2 = CountingStub([ANSWER], pause_before_done=14.0)
        session2 = Session(
            os.path.join(root, "p2"),
            120,
            40,
            {
                "mode": "openai_compatible",
                "base_url": stub2.base_url(),
                "api_key": "sk-stub",
                "model": "stub",
                "context_size": 5_000,
            },
        )
        try:
            session2.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            # Something for the capture, so Ctrl+X has output to explain.
            session2.send("printf 'line one\\nline two\\n'\r")
            session2.wait_for(lambda s: "line two" in s.text(), timeout=10)

            # (a) The app's own output — no turn anywhere near. Its
            # `command not found` line must survive the 127 filter and must
            # not start a turn of its own.
            session2.send("python3 %s\r" % mock_path)
            session2.wait_for(lambda s: APP_MARKER in s.text(), timeout=20)
            session2.send("!")
            session2.wait_for(lambda s: "command not found" in s.text(), timeout=8)
            session2.pump(1.5)
            text = session2.text()
            checks.append(
                (
                    "the app's own `command not found` line stays visible",
                    "command not found" in text and APP_MARKER in text,
                    text[-400:],
                )
            )
            checks.append(
                (
                    "the app's output starts no turn (zero LLM calls, no paint)",
                    not stub2.calls
                    and ANSWER not in text
                    and "Reasoning" not in text,
                    f"llm calls: {len(stub2.calls)}; {text[-400:]}",
                )
            )
            # Ctrl+X is still the app's key: it exits the mock (0x18).
            session2.send(CTRL_X)
            session2.wait_for(
                lambda s: "PROMPT>" in s.text() and APP_MARKER not in s.text(),
                timeout=10,
            )
            session2.pump(0.5)

            # (b) The task-085 invariant (DC-072), set up the one way it can
            # still happen under DC-083. The app spends `delay` seconds probing
            # before `ESC[?1049h`; in that window it is a *foreground program*
            # and owns every key byte-for-byte (DC-083), so a turn cannot be
            # started at the shell — the old `Ctrl+X` explain never reaches
            # Basher there, it is forwarded to the program (which is the
            # mock's own exit key). The one Basher surface that stays live over
            # a foreground program is the panel (DC-083's reserved chord), so
            # the turn is started there and the panel is closed again *before*
            # the app takes the grid: the app then takes the screen with the
            # turn still running and no panel to hold it, so the transcript has
            # nowhere to go but the panel — it must never paint over the app.
            session2.send("python3 %s 7.0\r" % mock_path)
            session2.pump(0.9)
            session2.send(CTRL_ALT_B)  # the one Basher chord, per DC-083
            session2.wait_for(
                lambda s: "AI · side panel" in s.text()
                or "AI · app mode" in s.text(),
                timeout=8,
            )
            session2.pump(0.3)
            session2.send("explain the widget\r")
            started = session2.wait_for(
                lambda s: "Reasoning" in s.text() or "> explain" in s.text(),
                timeout=10,
            )
            # Close the panel again: the running turn has no surface on screen
            # when the app takes the grid.
            session2.send(CTRL_ALT_B)
            session2.wait_for(
                lambda s: "AI · side panel" not in s.text()
                and "AI · app mode" not in s.text(),
                timeout=8,
            )
            session2.pump(0.5)
            # The app takes the alternate screen while the turn still streams;
            # a running turn's transcript must not paint over it.
            session2.wait_for(lambda s: APP_MARKER in s.text(), timeout=20)
            session2.pump(1.5)
            text = session2.text()
            checks.append(
                (
                    "a turn running when the app takes the screen never paints over it",
                    started
                    and bool(stub2.calls)
                    and APP_MARKER in text
                    and ANSWER not in text
                    and "Reasoning" not in text,
                    f"llm calls: {len(stub2.calls)}; {text[-500:]}",
                )
            )

            # The answer the app hid is in the side panel (task 058, DC-072).
            # Wait for the turn to finish first (the strip shows a token count
            # once the outcome landed), so the panel shows a recorded turn.
            session2.wait_for(lambda s: " tok" in s.text(), timeout=25)
            session2.send(CTRL_ALT_B)
            session2.wait_for(lambda s: "AI · app mode" in s.text(), timeout=8)
            session2.pump(1.0)
            panel_text = session2.text()
            checks.append(
                (
                    "the deferred answer is in the side panel",
                    ANSWER in panel_text and APP_MARKER in panel_text,
                    panel_text[-500:],
                )
            )
            session2.send(CTRL_ALT_B)
            session2.wait_for(lambda s: "AI · app mode" not in s.text(), timeout=5)
            session2.pump(0.5)
            checks.append(
                (
                    "closing the panel leaves the app intact and focused",
                    APP_MARKER in session2.text(),
                    session2.text()[-300:],
                )
            )

            # A clean teardown: `Ctrl+X` is the mock's own exit key (as in
            # phase (a)), so the app leaves the alternate screen and the shell
            # is back before `quit` runs.
            session2.send(CTRL_X)
            session2.wait_for(
                lambda s: "PROMPT>" in s.text() and APP_MARKER not in s.text(),
                timeout=15,
            )
        finally:
            try:
                session2.quit()
            except OSError:
                pass
            stub2.stop()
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