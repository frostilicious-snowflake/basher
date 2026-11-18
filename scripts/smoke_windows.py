#!/usr/bin/env python3
"""scripts/smoke_windows.py — Basher's Windows PTY smoke test (task 062).

The POSIX harnesses drive Basher through `pty.openpty`. Windows has no `pty`
module, so this is their counterpart: it runs the built `basher.exe` inside a
real ConPTY (pywinpty) and checks the things unit tests cannot see — that the
app starts in the alternate screen, that the embedded PowerShell prompt
arrives, that typed input reaches the shell and its output comes back, that a
resize does not break the session, that a full-screen app (Git for Windows'
`vim`) receives keys and writes its file, and that quitting restores the
console.

    uv run --with pywinpty python scripts/smoke_windows.py

Exit status 0 means every step passed. It is not part of `cargo test`: it needs
a built binary, a console, and Git for Windows for the full-screen step.
"""

import json
import os
import shutil
import sys
import tempfile
import threading
import time

try:
    from winpty import PtyProcess
except ImportError:  # pragma: no cover - the docstring says how to get it
    sys.exit("pywinpty is required: uv run --with pywinpty python scripts/smoke_windows.py")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VIM = r"C:\Program Files\Git\usr\bin\vim.exe"

# The escape sequences the app must send, and the ones its inner shell sends.
ALT_SCREEN_ON = "\x1b[?1049h"
ALT_SCREEN_OFF = "\x1b[?1049l"
CURSOR_SHOW = "\x1b[?25h"

FAILURES = []
OUTPUT = []
LOCK = threading.Lock()


def binary():
    """The freshest built binary: release when present, else debug."""
    for candidate in ("release", "debug"):
        path = os.path.join(ROOT, "target", candidate, "basher.exe")
        if os.path.exists(path):
            return path
    sys.exit("no basher.exe found: run `cargo build` first")


def pump(proc):
    """Read the ConPTY until EOF, appending to OUTPUT (the reader thread)."""
    while True:
        try:
            chunk = proc.read(8192)
        except EOFError:
            break
        except Exception:  # noqa: BLE001 - a dead console is not a test failure
            break
        if not chunk:
            break
        with LOCK:
            OUTPUT.append(chunk)


def seen():
    with LOCK:
        return "".join(OUTPUT)


def wait_for(needle, timeout, what):
    """Wait until `needle` appears in the output. Returns True on success."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if needle in seen():
            return True
        time.sleep(0.1)
    return False


def check(ok, step, detail=""):
    print(f"{'PASS' if ok else 'FAIL'}  {step}")
    if not ok:
        FAILURES.append(step)
        if detail:
            print(f"      {detail}")


def main():
    exe = binary()
    config_home = tempfile.mkdtemp(prefix="basher-smoke-windows-")
    cfg_dir = os.path.join(config_home, "basher")
    os.makedirs(cfg_dir, exist_ok=True)
    with open(os.path.join(cfg_dir, "config.json"), "w") as handle:
        json.dump({"llm": {"mode": "disabled"}, "ui": {"splash": False}}, handle, indent=2)

    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = config_home
    env["XDG_DATA_HOME"] = os.path.join(config_home, "data")
    env["XDG_STATE_HOME"] = os.path.join(config_home, "state")

    target_file = os.path.join(config_home, "smoke.txt")

    print(f"binary: {exe}")
    proc = PtyProcess.spawn([exe], cwd=config_home, env=env, dimensions=(30, 100))
    reader = threading.Thread(target=pump, args=(proc,), daemon=True)
    reader.start()
    try:
        # 1) The app takes the screen and paints the embedded shell's prompt.
        #    The OSC 7 report itself is *not* checked here: it is emitted by the
        #    inner PowerShell and consumed by Basher's own parser, so it never
        #    reaches this stream. The cwd path it drives is asserted by
        #    `cwd_tracks_set_location_in_powershell` in `terminal::pty`.
        check(
            wait_for(ALT_SCREEN_ON, 20, "alt screen"),
            "starts in the alternate screen",
            f"output so far: {seen()[-300:]!r}",
        )
        check(
            wait_for("PS ", 30, "prompt"),
            "the embedded PowerShell prompt renders",
            f"output so far: {seen()[-300:]!r}",
        )

        # 2) Typed input reaches the shell and its output comes back.
        proc.write("echo basher-smoke-ok\r")
        check(
            wait_for("basher-smoke-ok", 20, "echo"),
            "typed command runs and its output arrives",
            f"output so far: {seen()[-300:]!r}",
        )

        # 3) A resize must not break the session.
        proc.setwinsize(40, 120)
        time.sleep(1.0)
        proc.write("echo after-resize\r")
        check(
            wait_for("after-resize", 20, "resize"),
            "the session survives a resize",
            f"output so far: {seen()[-300:]!r}",
        )

        # 4) A full-screen app receives keys and writes its file. This is the
        #    strongest available check: `vim` only writes the file if the keys
        #    actually reached it through Basher's app-mode forwarding.
        if os.path.exists(VIM):
            proc.write(f"& '{VIM}' '{target_file}'\r")
            time.sleep(4.0)
            proc.write("ihello from vim\x1b:wq\r")
            deadline = time.time() + 30
            written = ""
            while time.time() < deadline:
                if os.path.exists(target_file):
                    with open(target_file) as handle:
                        written = handle.read()
                    if "hello from vim" in written:
                        break
                time.sleep(0.25)
            check(
                "hello from vim" in written,
                "a full-screen app (vim) receives keys and writes its file",
                f"file contains: {written!r}",
            )
        else:
            print(f"SKIP  full-screen app: {VIM} is not installed")

        # 5) Quitting restores the console: leave the alternate screen, show
        #    the cursor again.
        proc.write("\x11")  # Ctrl+Q quits Basher
        deadline = time.time() + 15
        while proc.isalive() and time.time() < deadline:
            time.sleep(0.1)
        check(not proc.isalive(), "Ctrl+Q quits the app", f"exitstatus={proc.exitstatus}")
        check(
            ALT_SCREEN_OFF in seen() and CURSOR_SHOW in seen(),
            "quitting restores the console (leave alt screen, show cursor)",
            f"tail: {seen()[-200:]!r}",
        )
    finally:
        if proc.isalive():
            proc.terminate(force=True)
        shutil.rmtree(config_home, ignore_errors=True)

    print()
    if FAILURES:
        print(f"{len(FAILURES)} step(s) failed: {', '.join(FAILURES)}")
        return 1
    print("all steps passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
