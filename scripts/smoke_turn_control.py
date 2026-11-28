#!/usr/bin/env python3
"""PTY E2E for the turn's surfaces and keys (task 086, DC-073).

The defects, from the owner's report: opening a modal (F1 / the
`Commands(F1)` click) while the assistant was working left Basher and the
turn fighting over the screen, and closing the modal made it look as if the
assistant had been aborted. Underneath: `Esc` only ever set the stop flag,
which the agent honoured between rounds — a plain answer is one round, so
`Esc` did nothing until the whole answer had arrived, and a turn stopped
before the answer produced *no* marker at all.

Checks:
  1. A long answer streams (the stub's words arrive one by one).
  2. `F1` opens the command list while a turn runs (it used to be a silent
     no-op on the keyboard while the topbar click worked).
  3. The strip shows the live turn and the stop key
     (`assistant: working… · Esc stops`) — the strip is visible even when a
     modal covers the transcript.
  4. `Esc` closes the command list and the turn *keeps running* (the new
     words keep arriving) — closing a modal never aborts the assistant.
  5. `Alt+S` is refused during a turn: the settings pane takes the whole
     terminal, so it would hide the running turn (a notice instead).
  6. `Esc` stops the answer mid-stream: the transcript commits with a dim
     `· stopped` line and the answer never completes.
  7. A stop *before* the first token also says `· stopped` (this used to
     leave a bare head — "the AI was aborted" with no explanation).

Stub LLM only: no real calls.
"""
import os
import re
import shutil
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

PHRASE = "tell me a long story about the sea"
F1 = "\x1bOP"
ESC = "\x1b"
ALT_S = "\x1bs"

PALETTE_HEADER = "commands — type to filter"
SETTINGS_MARKER = "basher — settings"
STOPPED = "· stopped"
STOP_REFUSAL = "Esc stops it first"
TURN_SEGMENT = "assistant: working"
STOP_KEY = "Esc stops"

WORDS = ["word%02d " % i for i in range(90)]


def last_word(text):
    """The highest `wordNN` index on screen (0 when none)."""
    found = [int(m) for m in re.findall(r"word(\d\d)", text)]
    return max(found) if found else -1


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-turn-control-")
    stub = StubServer(WORDS, 0.35, pause_before_done=0.0)
    session = Session(
        os.path.join(root, "p1"),
        120,
        40,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 100_000,
        },
    )
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)

        # ---- 1. A long answer streams. ----
        session.send(PHRASE + "\r")
        streaming = session.wait_for(
            lambda s: last_word(s.text()) >= 2, timeout=25
        )
        checks.append(
            (
                "a long answer streams",
                streaming,
                f"last word: {last_word(session.text())}; {session.text()[-300:]}",
            )
        )

        # ---- 2. F1 opens the command list while the turn runs. ----
        session.send(F1)
        opened = session.wait_for(lambda s: PALETTE_HEADER in s.text(), timeout=6)
        text = session.text()
        checks.append(
            (
                "F1 opens the command list while a turn runs",
                opened and session.proc.poll() is None,
                f"opened={opened}; {text[-400:]}",
            )
        )

        # ---- 3. The strip keeps the turn visible (and says how to stop it). ----
        checks.append(
            (
                "the strip shows the live turn and the stop key",
                TURN_SEGMENT in text and STOP_KEY in text,
                text.splitlines()[-3:],
            )
        )

        # ---- 4. Esc closes the palette; the turn keeps running. ----
        before = last_word(session.text())
        session.send(ESC)
        closed = session.wait_for(
            lambda s: PALETTE_HEADER not in s.text(), timeout=6
        )
        alive = session.wait_for(
            lambda s: last_word(s.text()) > before, timeout=10
        )
        checks.append(
            (
                "Esc closes the palette and the turn keeps running",
                closed and alive,
                f"closed={closed} alive={alive} before={before} "
                f"after={last_word(session.text())}",
            )
        )

        # ---- 5. Alt+S is refused during a turn (a notice, no settings pane). ----
        session.send(ALT_S)
        session.pump(1.0)
        text = session.text()
        checks.append(
            (
                "Alt+S is refused while a turn runs",
                STOP_REFUSAL in text and SETTINGS_MARKER not in text,
                f"{text[-400:]}",
            )
        )

        # ---- 6. Esc stops the streamed answer at once. ----
        session.send(ESC)
        session.pump(2.5)
        text = session.text()
        checks.append(
            (
                "Esc stops the answer mid-stream (`· stopped`)",
                STOPPED in text and "word39" not in text,
                f"last word: {last_word(text)}; {text[-400:]}",
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()

    # ---- 7. A stop before the first token is visible too. ----
    stub2 = StubServer([], 0.0, pause_before_done=3.0)
    session2 = Session(
        os.path.join(root, "p2"),
        120,
        40,
        {
            "mode": "openai_compatible",
            "base_url": stub2.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 100_000,
        },
    )
    try:
        session2.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session2.send(PHRASE + "\r")
        # Before the first token (the turn is in its pre-run/sidecar phase, or
        # waiting on the model): the old build committed a bare head.
        session2.pump(0.6)
        session2.send(ESC)
        stopped = session2.wait_for(lambda s: STOPPED in s.text(), timeout=10)
        session2.pump(1.0)
        checks.append(
            (
                "a stop before the answer says `· stopped`",
                stopped,
                f"{session2.text()[-400:]}",
            )
        )
    finally:
        try:
            session2.quit()
        except OSError:
            pass
        stub2.stop()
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
    print("\nTURN-CONTROL SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
