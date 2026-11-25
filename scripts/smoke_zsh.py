#!/usr/bin/env python3
"""PTY smoke test for zsh as Basher's shell (task 061, DC-056).

macOS defaults to zsh, so the PTY seam is exercised with a real zsh:
`$SHELL` is honored, `-i -l` starts, the prompt is rendered, `cwd()` tracks
`cd` through libproc, a full-screen app (vim) enters and leaves the
alternate screen, a resize keeps the session alive, the shell's
`zsh: command not found: x` line is detected and filtered when a turn starts,
and prose composed with a cursor move is *routed* rather than executed (task
083, DC-070: the mirror must survive the arrows, or zsh answers with its
glob-qualifier error).

The prompt is a markerless `❯ ` (task 159, BR-029): it carries none of
`$`/`%`/`>`/`#`, so the stale-line marker fallback matches nothing and a
`Tab`-completed line can only be read back through the *settled* prompt
captured in every mode. The `ech<Tab>o HELLO` case is the regression the
marker-only suite was blind to.

No network: the LLM endpoint is dead (http://127.0.0.1:9). The turn the
seam starts may fail or stop at the sidecar-consent screen; the assertion
is that the *line was detected*, not that a model answered.

Assertions run against an emulated screen (pyte): the app re-renders its
inner PTY, so the master carries ratatui diffs whose glyphs cursor moves can
split.

Run with the smoke venv:
    <venv>/bin/python scripts/smoke_zsh.py
"""
import codecs
import fcntl
import os
import pty
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time

import pyte

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")
SCREEN = pyte.Screen(160, 40)
STREAM = pyte.Stream(SCREEN)
DECODER = codecs.getincrementaldecoder("utf-8")("replace")


def screen_text():
    return "\n".join(SCREEN.display)


def read_available(fd, duration):
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                # macOS select can report a pty master readable and then a
                # blocking read waits for data; non-blocking keeps the
                # deadline authoritative.
                continue
            except OSError:
                break
            if not chunk:
                break
            data += chunk
            STREAM.feed(DECODER.decode(chunk))
    return data


def send(fd, text):
    os.write(fd, text.encode())


def type_slow(fd, text, settle=0.06):
    for ch in text:
        send(fd, ch)
        read_available(fd, settle)


def wait_for(fd, predicate, total=15.0, interval=0.4):
    start = time.time()
    while time.time() - start < total:
        read_available(fd, interval)
        if predicate():
            return True
    return False


def seed_config(config_home):
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(
            '{"llm": {"base_url": "http://127.0.0.1:9", "api_key": "sk-dead"}}'
        )


def make_zsh_rc(config_home):
    zdotdir = os.path.join(config_home, "zdotdir")
    os.makedirs(zdotdir)
    with open(os.path.join(zdotdir, ".zshrc"), "w") as f:
        # A zsh-like prompt with *no* `$`/`%`/`>`/`#` marker (task 159,
        # BR-029): the marker fallback matches nothing, so the stale-line read
        # can only succeed through the settled prompt captured in every mode.
        f.write("PROMPT='❯ '\n")
        f.write("setopt NO_BEEP\n")
    with open(os.path.join(zdotdir, ".zprofile"), "w") as f:
        f.write("# empty: keep the login shell out of the user's dotfiles\n")
    return zdotdir


def set_size(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def spawn(config_home, zdotdir, rows=40, cols=160):
    """Start a fresh Basher driven by the harness zsh (task 061)."""
    env = dict(os.environ)
    env["SHELL"] = "/bin/zsh"
    env["ZDOTDIR"] = zdotdir
    env["XDG_CONFIG_HOME"] = config_home
    master, slave = pty.openpty()
    os.set_blocking(master, False)
    set_size(slave, rows, cols)
    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)
    return master, proc


def stop(master, proc):
    send(master, "exit 0\r")
    read_available(master, 0.8)
    send(master, "\x11")
    time.sleep(0.4)
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)
    os.close(master)


def prompt_ready():
    line = SCREEN.display[SCREEN.cursor.y]
    return line.startswith("❯") and not line[len("❯ "):].strip()


def main():
    config_home = tempfile.mkdtemp(prefix="basher-smoke-zsh-")
    zdotdir = make_zsh_rc(config_home)
    seed_config(config_home)

    master, proc = spawn(config_home, zdotdir)

    checks = {}
    try:
        # Splash plays with no keys; a key would be forwarded as type-ahead.
        read_available(master, 4.5)
        checks["zsh starts and the prompt renders"] = wait_for(
            master, prompt_ready, total=15.0
        )

        # cwd seam: a real `cd`, then `pwd` proves the shell moved, and the
        # status strip (the `ai:` line) shows the new directory.
        type_slow(master, "cd /tmp\r")
        wait_for(master, prompt_ready, total=10.0)
        type_slow(master, "pwd\r")
        wait_for(master, prompt_ready, total=10.0)
        screen = screen_text()
        checks["cd + pwd land in /tmp"] = "❯ pwd" in screen and "/tmp" in screen
        hud_lines = [ln for ln in screen.splitlines() if "ai:" in ln]
        checks["status strip shows the shell cwd"] = any("/tmp" in ln for ln in hud_lines)

        # A full-screen app enters and leaves the alternate screen.
        type_slow(master, "vim -c 'q!'\r")
        read_available(master, 2.5)
        type_slow(master, "echo AFTER_VIM\r")
        checks["vim enters and exits cleanly"] = wait_for(
            master, lambda: "AFTER_VIM" in screen_text(), total=10.0
        )

        # Resize in the middle of a session: the app must survive.
        set_size(master, 50, 120)
        read_available(master, 0.8)
        set_size(master, 40, 160)
        read_available(master, 0.8)
        type_slow(master, "echo AFTER_RESIZE\r")
        checks["resize keeps the session alive"] = wait_for(
            master, lambda: "AFTER_RESIZE" in screen_text(), total=10.0
        )

        # ---- A `Tab` inside a command must reach zsh (task 159, BR-029).
        # The `❯ ` prompt carries none of `$`/`%`/`>`/`#`, so the marker
        # fallback matches nothing: the line is only recoverable through the
        # *settled* prompt, which the old build captured in AI mode alone. A
        # `Tab` degrades the mirror to `Stale`; without the settled anchor the
        # Enter raised the "could not be read back" gate instead of running the
        # line. `ech<Tab>o HELLO` is a command however zsh completes `ech`.
        type_slow(master, "ech\to HELLO\r")
        ran = wait_for(master, lambda: "HELLO" in screen_text(), total=10.0)
        no_gate = "could not be read back" not in screen_text()
        checks["a Tab-completed line runs in the shell (BR-029)"] = ran
        checks["the stale line is read back, not gated (BR-029)"] = no_gate

        # command-not-found seam (DC-016/DC-032): zsh's line is detected and
        # filtered, and a turn starts. Run last: with a dead endpoint the
        # turn may end in a consent/error overlay that owns the keyboard.
        type_slow(master, "definitelynotacommand\r")
        time.sleep(3)
        read_available(master, 1.0)
        seam = screen_text()
        checks["zsh command-not-found line is filtered"] = "command not found" not in seam
        checks["a turn starts on command not found"] = any(
            marker in seam
            for marker in ("Reasoning", "thinking", "install", "error", "Error", "failed")
        )

        # ---- Prose composed with a cursor move is routed, not executed
        # (task 083, DC-070). The line mirror used to disarm on any key it did
        # not model — including a *pure* cursor move — so the Enter ran the
        # prose in zsh, which read the unquoted `(...)` as a glob qualifier and
        # answered `zsh: unknown file attribute:` (exit 1, so the 127 seam
        # never fired). A fresh process: a running turn owns the keyboard.
        SCREEN.reset()
        master2, proc2 = spawn(config_home, zdotdir)
        try:
            read_available(master2, 4.5)
            ready = wait_for(master2, prompt_ready, total=15.0)
            prose = (
                "kan du kolla min .zshrc. Jag har en färgad prompt men du vore "
                "nice att ha färgad output när jag t ex kör ls -lh också. Och "
                "några aliases som är vettiga (som ll för ls -lh) osv. Avgör du "
                "vad som är användbart. Rapportera sen vad du har lagt till!"
            )
            type_slow(master2, prose, settle=0.01)
            send(master2, "\x1b[D")  # Left: move the cursor back one cell
            read_available(master2, 0.3)
            send(master2, "\r")
            detected = wait_for(
                master2,
                lambda: any(
                    marker in screen_text()
                    for marker in ("Reasoning", "thinking", "install", "error", "Error", "failed")
                ),
                total=15.0,
            )
            after = screen_text()
            checks["prose + a cursor key is routed, not run (DC-070)"] = (
                ready
                and detected
                and "unknown file attribute" not in after
                and "no matches found" not in after
            )
        finally:
            stop(master2, proc2)
    finally:
        stop(master, proc)
        shutil.rmtree(config_home, ignore_errors=True)

    print()
    for name, ok in checks.items():
        print(("[PASS] " if ok else "[FAIL] ") + name)
    passed = all(checks.values())
    print(f"\n{len(checks)} checks, " + ("ALL PASSED" if passed else "FAILURES"))
    if not passed:
        print("\n=== last screen ===\n" + screen_text()[-1500:])
        return 1
    print("\nZSH SMOKE TEST PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
