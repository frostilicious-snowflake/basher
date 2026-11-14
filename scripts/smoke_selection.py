#!/usr/bin/env python3
"""PTY E2E for Basher's own text selection and copy (task 088, DC-075).

The defect: Basher turns the hosting terminal's mouse reporting on for the whole
session and had no selection of its own, so selecting text was the *terminal's*
job — which only works while its bypass modifier is held (`⌥` in Terminal.app
and iTerm2, `Shift` in kitty/WezTerm/Ghostty, and tmux has its own). "Sometimes
I can select and copy, sometimes not" was exactly "sometimes I happened to hold
the right modifier, or the session had been left with the capture on by a
dropped window" (SIGHUP was unguarded, so the host could stay in raw mode with
`?1000h` + the alternate screen forever).

The checks drive real SGR mouse reports (`ESC [ < b ; x ; y M`) into Basher's
PTY and read both the drawn screen (pyte) and Basher's raw output (the OSC 52
clipboard payload is an escape, never a drawn cell):

  1. a drag over the grid selects, and the release copies (an OSC 52 payload
     reaches the outer terminal);
  2. the payload carries exactly the dragged text;
  3. the notice reports what was copied;
  4. the selected cells are highlighted (reverse video) on screen;
  5. `:copy` copies the same selection again (the typed path);
  6. `Ctrl+Shift+C` (the CSI-u form a terminal would send) copies too;
  7. over an app that tracks the mouse, a plain drag is the *app's* (no copy);
  8. `Shift`+drag is Basher's even then — the escape hatch — and copies;
  9. a stray click does not overwrite the clipboard;
 10. SIGHUP restores the host terminal before exiting 129.

Stub LLM only: no real calls.
"""
import base64
import os
import shutil
import signal
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

ESC = "\x1b"
# SGR mouse reports: press / drag / release, 1-based x/y. A press carries
# button 0, a drag adds the motion bit (32), a release is the same button with
# the final `m`.
def press(x, y):
    return f"{ESC}[<0;{x};{y}M"


def drag(x, y):
    return f"{ESC}[<32;{x};{y}M"


def release(x, y):
    return f"{ESC}[<0;{x};{y}m"


# Ctrl+Shift+C in the CSI-u keyboard encoding (modifiers 6 = ctrl|shift, the
# 1-based encoding plus one).
CTRL_SHIFT_C = f"{ESC}[99;6u"
# The app-tracking request a full-screen program makes (clicks + drag + SGR).
TRACK_MOUSE = f"{ESC}[?1000h{ESC}[?1002h{ESC}[?1006h"
UNTRACK_MOUSE = f"{ESC}[?1000l{ESC}[?1002l{ESC}[?1006l"


def cell(session, row, col):
    """The character and the reverse-video flag at a screen cell."""
    ch = session.screen.buffer[row][col]
    return ch.data, ch.reverse


def find_row(session, text):
    """The screen row whose content is exactly `text` (rstripped)."""
    for row, line in enumerate(session.screen.display):
        if line.rstrip() == text:
            return row
    return None


def copied_payload(session, text):
    """Whether an OSC 52 clipboard payload for `text` was written."""
    payload = ESC + "]52;c;" + base64.b64encode(text.encode()).decode() + "\x07"
    return payload.encode() in session.raw


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-selection-")
    # A stub that never answers: the checks are about the mouse, and an AI mode
    # off config keeps the seam and the sidecar out of the picture.
    stub = StubServer(["never sent"], 0.0)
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
        # Two lines of output to select (short enough to stay on one row each
        # at 100 columns).
        session.send("printf 'alpha bravo\\ncharlie delta\\n'\r")
        session.wait_for(lambda s: "charlie delta" in s.text(), timeout=10)
        session.pump(0.5)

        first = find_row(session, "alpha bravo")
        second = find_row(session, "charlie delta")
        assert first is not None and second is not None, session.text()
        # Drag from the first output row's first cell to the *twelfth* cell of
        # the second row: the SGR report is 1-based in both axes, and its end is
        # inclusive — so 1..12 covers columns 0..11, i.e. "alpha bravo" and
        # "charlie delt" (the twelfth cell of "charlie delta" is the `t`).
        x0 = session.screen.display[first].index("alpha") + 1
        x1 = session.screen.display[second].index("charlie") + 12
        expected = "alpha bravo\ncharlie delt"

        # ---- 1-5. A drag over the grid selects and copies. ----
        session.send(press(x0, first + 1))
        session.pump(0.3)
        session.send(drag(x1, second + 1))
        session.pump(0.3)
        session.send(release(x1, second + 1))
        copied = session.wait_for(lambda s: "copied" in s.text(), timeout=5)
        session.pump(0.5)
        checks.append(
            (
                "a drag over the grid copies on release (OSC 52)",
                copied and copied_payload(session, expected),
                f"notice={copied}; {session.text()[-200:]}",
            )
        )
        checks.append(
            (
                "the copied text is exactly the dragged cells",
                copied_payload(session, expected),
                repr(expected),
            )
        )
        text = session.text()
        checks.append(
            (
                "the notice says how much was copied",
                f"copied {len(expected)} chars" in text and "2 lines" in text,
                text[-200:],
            )
        )
        # The highlight covers the dragged range and nothing else. (pyte's
        # per-cell `reverse` flag is the SGR 7 Basher's renderer emitted.)
        _, rev_start = cell(session, first, x0 - 1)
        _, rev_mid = cell(session, second, 6)
        _, rev_after = cell(session, second, x1)
        checks.append(
            (
                "the selected cells are highlighted, the rest are not",
                rev_start and rev_mid and not rev_after,
                f"start={rev_start} mid={rev_mid} after={rev_after}",
            )
        )

        # ---- 6. `:copy` copies the same selection again. ----
        before = bytes(session.raw).count(base64.b64encode(expected.encode()))
        session.send(":copy\r")
        session.pump(1.0)
        after = bytes(session.raw).count(base64.b64encode(expected.encode()))
        checks.append(
            (
                "`:copy` copies the selection (the typed path)",
                after > before and "copied" in session.text(),
                f"payloads before={before} after={after}; {session.text()[-200:]}",
            )
        )

        # ---- 7. Ctrl+Shift+C (CSI-u) copies too. ----
        before = bytes(session.raw).count(base64.b64encode(expected.encode()))
        session.send(CTRL_SHIFT_C)
        session.pump(1.0)
        after = bytes(session.raw).count(base64.b64encode(expected.encode()))
        checks.append(
            (
                "Ctrl+Shift+C copies the selection",
                after > before,
                f"payloads before={before} after={after}",
            )
        )

        # ---- 8. A stray click copies nothing (the clipboard is not clobbered). ----
        raw_before = bytes(session.raw)
        session.send(press(1, first + 1))
        session.pump(0.2)
        session.send(release(1, first + 1))
        session.pump(0.5)
        checks.append(
            (
                "a bare click selects one cell but copies nothing",
                b"]52;c;" not in bytes(session.raw)[len(raw_before):],
                session.text()[-150:],
            )
        )

        # ---- 9. Over an app that tracks the mouse, a plain drag is the app's. ----
        # The *shell* prints the tracking request (Basher learns it from its
        # output, which is what a full-screen program does).
        session.send("printf '\\033[?1000h\\033[?1002h\\033[?1006h'\r")
        session.pump(0.8)
        raw_before = bytes(session.raw)
        session.send(press(x0, first + 1))
        session.pump(0.2)
        session.send(drag(x1, second + 1))
        session.pump(0.2)
        session.send(release(x1, second + 1))
        session.pump(0.8)
        checks.append(
            (
                "a plain drag over a mouse-tracking app is not Basher's",
                b"]52;c;" not in bytes(session.raw)[len(raw_before):],
                f"new output: {len(bytes(session.raw)) - len(raw_before)} bytes",
            )
        )

        # ---- 10. `Shift`+drag is Basher's escape hatch and copies. ----
        # Shift is modifier bit 4 in the SGR encoding: button 0 + 4 (shift),
        # then motion + 4.
        shift_press = f"{ESC}[<4;{x0};{first + 1}M"
        shift_drag = f"{ESC}[<36;{x1};{second + 1}M"
        shift_release = f"{ESC}[<4;{x1};{second + 1}m"
        session.send(shift_press)
        session.pump(0.2)
        session.send(shift_drag)
        session.pump(0.2)
        session.send(shift_release)
        session.pump(1.0)
        checks.append(
            (
                "Shift+drag selects and copies even over a tracking app",
                copied_payload(session, expected),
                session.text()[-200:],
            )
        )
        session.send("printf '\\033[?1000l\\033[?1002l\\033[?1006l'\r")
        session.pump(0.5)

        # ---- 11. SIGHUP restores the host terminal, then exits 129. ----
        session.proc.send_signal(signal.SIGHUP)
        try:
            session.proc.wait(timeout=10)
            code = session.proc.returncode
        except Exception:  # subprocess.TimeoutExpired
            code = None
        session.pump(0.5)
        restored = b"\x1b[?1000l" in session.raw and b"\x1b[?1049l" in session.raw
        checks.append(
            (
                "SIGHUP restores the terminal (mouse capture off, alt screen left) and exits 129",
                code == 129 and restored,
                f"exit={code} restored={restored}",
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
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
    print("\nSELECTION SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
