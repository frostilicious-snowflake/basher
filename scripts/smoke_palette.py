#!/usr/bin/env python3
"""PTY E2E for the command palette and AI-mode `:`-commands (task 046).

Checks:
  1. Clicking the topbar's `Commands(F1)` segment opens the palette (task 056:
     the bar item is a real click target, not just a hint).
  2. `F1` opens the palette: the header and `:compress` are listed.
  3. Typing filters it (a subsequence match), and `Esc` closes it.
  4. `Enter` on a typed command runs it (via the same dispatch the prompt
     uses).
  5. In AI mode a `:`-line runs as a built-in instead of being sent to the
     model — the exact defect that made `:compress` "answer with a summary of
     the conversation and evict nothing".
  6. `:help` opens the same list in AI mode.

Stub LLM only: no real calls.
"""
import json
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402
import tempfile  # noqa: E402
import shutil  # noqa: E402

F1 = "\x1bOP"
CTRL_SPACE = "\x00"


def click_topbar_segment(session, label):
    """Press+release on a topbar segment, at the column it is drawn at.

    The bar's layout depends on the state (task 089 put the always-present
    platform's `Panel(...)` segment first), so the column is read from the rendered
    row instead of being assumed.
    """
    column = session.screen.display[0].index(label) + 1  # SGR is 1-based
    return f"\x1b[<0;{column};1M\x1b[<0;{column};1m"


ANSWER = "I have answered your question."


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-palette-")
    stub = StubServer([ANSWER], 0.0)
    session = Session(
        os.path.join(root, "p"),
        100,
        30,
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

        # ---- 1. The topbar's `Commands(F1)` segment opens it (task 056). ----
        # The column comes from the rendered row (the bar's layout depends on
        # the state), so the click lands inside the segment itself. This is the
        # click path; `F1` itself is checked next.
        labelled = "Commands(F1)" in session.text()
        session.send(click_topbar_segment(session, "Commands(F1)"))
        clicked = session.wait_for(
            lambda s: "commands — type to filter" in s.text(), timeout=8
        )
        checks.append(
            ("clicking the topbar's Commands(F1) segment opens the palette",
             labelled and clicked, session.text()[:300])
        )
        session.send("\x1b")
        session.wait_for(lambda s: "commands — " not in s.text(), timeout=5)

        # ---- 2. F1 opens the palette. ----
        session.send(F1)
        opened = session.wait_for(
            lambda s: "commands — type to filter" in s.text(), timeout=8
        )
        text = session.text()
        checks.append(
            ("F1 opens the palette (header + command list)",
             opened and ":compress" in text,
             text[-400:])
        )

        # ---- 3. Typing filters; Esc closes. ----
        session.send("res")
        filtered = session.wait_for(
            lambda s: "filter: res" in s.text() and ":resume" in s.text(),
            timeout=5,
        )
        # The list narrows: a command that cannot match `res` is gone.
        narrowed = filtered and ":journal" not in session.text()
        checks.append(
            ("typing filters the list (matching commands only)",
             narrowed, session.text()[-300:])
        )
        session.send("\x1b")
        closed = session.wait_for(
            lambda s: "commands — " not in s.text(), timeout=5
        )
        checks.append(("Esc closes the palette", closed, session.text()[-200:]))

        # ---- 4. Enter runs the selected typed command. ----
        # A conversation is needed for `:new`'s notice, so start one with a
        # 404 phrase (a turn against the stub) first.
        session.send("explain the widget\r")
        session.wait_for(lambda s: ANSWER in s.text(), timeout=20)
        session.pump(1.0)
        session.send(F1)
        session.wait_for(lambda s: "commands — " in s.text(), timeout=5)
        session.send("new")  # filters to :new
        session.pump(0.4)
        session.send("\r")
        ran = session.wait_for(
            lambda s: "new conversation started" in s.text(), timeout=8
        )
        checks.append(
            ("Enter runs the selected command (:new clears the conversation)",
             ran, session.text()[-300:])
        )

        # ---- 5. AI mode: a `:`-line runs as a built-in, not as chat. ----
        # Another turn first, so there is a conversation to clear.
        session.send("explain the widget\r")
        session.wait_for(lambda s: ANSWER in s.text(), timeout=20)
        session.pump(1.0)
        session.send(CTRL_SPACE)  # AI mode on
        ai_on = session.wait_for(lambda s: "ai:ON" in s.text(), timeout=5)
        session.pump(0.5)
        session.send(":new")
        session.pump(0.3)
        session.send("\r")
        # The notice lives 1.5 s, so poll fast; the token counter resetting to
        # its empty form is the second proof the state really was cleared.
        noticed = session.wait_for(
            lambda s: "new conversation started" in s.text(), timeout=1.4, interval=0.08
        )
        session.pump(0.8)
        cleared = noticed or "\u0024\u2014" in session.text()
        # The strip's token segment is the live proof: a real turn reports
        # provider tokens ("… tok"), while a cleared conversation reports the
        # empty form. If the line had been sent to the model, that segment
        # would be there.
        no_tokens = " tok" not in session.text()
        checks.append(
            ("AI mode runs `:`-commands as built-ins (no model call, state cleared)",
             ai_on and cleared and no_tokens,
             session.text()[-400:])
        )

        # ---- 6. `:help` in AI mode opens the palette too. ----
        session.send(":help")
        session.pump(0.3)
        session.send("\r")
        help_opened = session.wait_for(
            lambda s: "commands — " in s.text(), timeout=8
        )
        checks.append(
            (":help opens the same list in AI mode", help_opened,
             session.text()[-300:])
        )
    finally:
        session.quit()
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
    print("\nPALETTE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
