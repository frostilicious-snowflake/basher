#!/usr/bin/env python3
"""PTY E2E for the clipboard seam on macOS (BR-025, DC-075 + DC-109).

The defect (BR-025): on this Mac, copying text in Basher put nothing on the
system clipboard — pasting elsewhere yielded the old contents, and Basher
reported success. The cause is not in the app's wiring but in the mechanism it
used alone: every copy path wrote an OSC 52 escape to the app's own stdout, and
the owner's terminal is Apple's **Terminal.app**, which implements no OSC 52 —
the escape is parsed as nothing, so the copy silently landed nowhere while
`pbcopy`/`pbpaste` on the same machine worked. DC-109 adds the platform
pasteboard (`pbcopy`) as a second leg of `crate::clipboard::copy`.

The checks drive a real SGR mouse drag into Basher's PTY (as
`smoke_selection.py` does) and read two things that are independent of the
outer terminal:

  1. the OSC 52 payload reaches the outer terminal (portable — the escape is
     never a drawn cell, so it is read from Basher's raw output);
  2. on macOS, `pbpaste` returns *exactly* the dragged text — the BR-025
     regression itself (the pasteboard is process-global, so a PTY harness can
     see it even though the escape above is swallowed by the harness);
  3. on macOS, a stray click leaves the pasteboard untouched (a guard for the
     new `pbcopy` leg: only a real copy drives it, never a click).

Check 2 and 3 are the point of this harness; on a platform with no pasteboard
program they print an explicit SKIP naming what they would assert, and the
harness still passes (nothing silently "passes" a clipboard it cannot reach).

The real pasteboard is a shared resource, so the harness saves its text before
and restores it after (best-effort: only text can be saved through
`pbpaste`/`pbcopy`). Stub LLM only: no real calls.
"""

import base64
import os
import shutil
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

ESC = "\x1b"


def press(x, y):
    return f"{ESC}[<0;{x};{y}M"


def drag(x, y):
    return f"{ESC}[<32;{x};{y}M"


def release(x, y):
    return f"{ESC}[<0;{x};{y}m"


def find_row(session, text):
    for row, line in enumerate(session.screen.display):
        if line.rstrip() == text:
            return row
    return None


def copied_payload(session, text):
    payload = ESC + "]52;c;" + base64.b64encode(text.encode()).decode() + "\x07"
    return payload.encode() in session.raw


def pasteboard_read():
    """The pasteboard's text, or None when the platform has no `pbpaste`."""
    if shutil.which("pbpaste") is None:
        return None
    out = os.popen("pbpaste").read()
    return out


def pasteboard_write(text):
    """Put `text` back on the pasteboard, best-effort."""
    if shutil.which("pbcopy") is None:
        return
    with os.popen("pbcopy", "w") as pipe:
        pipe.write(text)


def main():
    checks = []
    skipped = []
    root = tempfile.mkdtemp(prefix="basher-smoke-clipboard-")
    has_pasteboard = shutil.which("pbpaste") is not None and shutil.which("pbcopy") is not None
    saved = pasteboard_read() if has_pasteboard else None
    stub = StubServer(["never sent"], 0.0)
    session = None
    try:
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
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        session.send("printf 'clip one\\nclip two\\n'\r")
        session.wait_for(lambda s: "clip two" in s.text(), timeout=10)
        session.pump(0.5)

        first = find_row(session, "clip one")
        second = find_row(session, "clip two")
        assert first is not None and second is not None, session.text()
        # The SGR report is 1-based and inclusive at the end, so the range
        # covers both full lines.
        x0 = session.screen.display[first].index("clip one") + 1
        x1 = session.screen.display[second].index("clip two") + len("clip two")
        expected = "clip one\nclip two"

        # ---- 1. A drag over the grid copies (the copy path ran at all). ----
        session.send(press(x0, first + 1))
        session.pump(0.3)
        session.send(drag(x1, second + 1))
        session.pump(0.3)
        session.send(release(x1, second + 1))
        copied = session.wait_for(lambda s: "copied" in s.text(), timeout=5)
        session.pump(0.5)
        checks.append(
            (
                "a drag's release copies, and the OSC 52 escape carries the exact cells",
                copied and copied_payload(session, expected),
                f"notice={copied}; payload={copied_payload(session, expected)}",
            )
        )

        # ---- 2. macOS: the text really landed on the system pasteboard. ----
        if has_pasteboard:
            landed = pasteboard_read()
            checks.append(
                (
                    "the dragged text is on the macOS pasteboard (pbpaste)",
                    landed == expected,
                    f"pbpaste={landed!r} expected={expected!r}",
                )
            )
        else:
            skipped.append(
                "the dragged text is on the system pasteboard (pbpaste) — "
                "skipped: this platform has no pasteboard program"
            )

        # ---- 3. macOS: a stray click does not clobber the pasteboard. ----
        # A guard for the *new* leg (DC-109): `pbcopy` must be driven only by a
        # real copy, never by a bare click. A sentinel proves the click left the
        # pasteboard's contents alone.
        if has_pasteboard:
            sentinel = "basher-clipboard-sentinel"
            pasteboard_write(sentinel)
            raw_before = bytes(session.raw)
            session.send(press(1, first + 1))
            session.pump(0.2)
            session.send(release(1, first + 1))
            session.pump(0.5)
            after = pasteboard_read()
            new_output = bytes(session.raw)[len(raw_before):]
            checks.append(
                (
                    "a bare click leaves the pasteboard untouched and emits no copy",
                    after == sentinel and b"]52;c;" not in new_output,
                    f"after={after!r} sentinel={sentinel!r} "
                    f"osc52_in_new_output={b']52;c;' in new_output}",
                )
            )
        else:
            skipped.append(
                "a bare click leaves the system pasteboard untouched — "
                "skipped: this platform has no pasteboard program"
            )
    finally:
        if session is not None:
            try:
                session.quit()
            except OSError:
                pass
        stub.stop()
        shutil.rmtree(root, ignore_errors=True)
        # Restore the pasteboard the harness borrowed (text only).
        if has_pasteboard and saved:
            pasteboard_write(saved)
            print(f"pasteboard restored ({len(saved)} chars)")

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    for name in skipped:
        print(f"[SKIP] {name}")
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}"
          f"{f' ({len(skipped)} skipped)' if skipped else ''}")
    if not ok:
        sys.exit(1)
    print("\nCLIPBOARD SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
