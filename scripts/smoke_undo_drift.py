#!/usr/bin/env python3
"""PTY smoke test for the undo external-change guard (task 029).

No LLM is involved: the config is pre-seeded (so the first-launch wizard is
skipped) with a *dead* LLM endpoint (`http://127.0.0.1:9`); nothing in this
scenario asks for a model anyway.

Three isolated runs, each in its own HOME / XDG_CONFIG_HOME / work dir:

A. Drift while the undo list is open (the guard's target case):
   f.txt is seeded to `v1` outside the PTY; the user runs
   `echo v1 > f.txt` (idempotent: the op's pre-state and post-state are
   both `v1`); `:undo` opens the list, which is also the observation
   point — the post-command fingerprint is taken there (`v1`). The driver
   then writes `v1.5` directly to the file (outside the PTY) while the
   list is open. The first `r` must open the warning view (file still
   `v1.5`, warning names the drift and shows the diff); the second `r`
   restores `v1`. The safety snapshot taken before that restore lets a
   subsequent `:undo` (the journaled `undo: …` op) recover `v1.5`.

B. External edit *before* the observation: the same command, then the
   external `v1.5` write, then `:undo`. Opening the list is the
   observation point, so the fingerprint absorbs `v1.5` (documented
   semantics: "what the file looked like when we last could observe it")
   → no warning, and a single `r` restores the pre-state silently.

C. Clean path: no external edit at all → a single `r` restores the
   pre-state, no warning.

D. The in-place edit (task 076): `sed -i '' 's/v1/v2/' f.txt` is undoable
   and restores the pre-edit content.

E. A command behind a wrapper (task 077): `env FOO=1 rm f.txt` deletes the
   file and the op reaches the undo list, restoring the content.

F. A command in a `-c` string (task 077): `sh -c 'rm f.txt'` likewise.

Protocol notes (learned the hard way): the splash plays out with NO keys
(a skip key would be forwarded as type-ahead); each typed character is
followed by a master read (an undrained PTY drops input); ratatui only
diff-renders the final screen state.
"""
import codecs
import json
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time

import pyte

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")


_LIVE_PROCS = []


def reap_children():
    """Terminate any basher a failed run left behind (the try/finally guard).

    A driver that raises — a `proc.wait` timeout is the classic — must not
    leave basher running after the pty master closes: the driverless instance
    would spin at 100% CPU forever on the dead tty (see
    `smoke_terminal_loss.py`).
    """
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


all_data = bytearray()

# The master carries ratatui's *diff* output, not the shell's stream (the app
# reads its own inner PTY and re-renders). Glyphs are therefore split by
# cursor moves, so assertions run against an emulated screen, exactly like
# the other PTY smokes.
SCREEN = pyte.Screen(160, 40)
STREAM = pyte.Stream(SCREEN)
DECODER = codecs.getincrementaldecoder("utf-8")("replace")


def screen_text():
    """The current screen as plain text, one display row per line."""
    return "\n".join(SCREEN.display)


def read_available(fd, duration):
    """Read whatever is available on fd for up to `duration` seconds."""
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                # macOS's select can report a pty master readable and then a
                # blocking read waits for data; the master is non-blocking so
                # the loop's deadline (not the kernel) bounds the wait.
                continue
            except OSError:
                break
            if not chunk:
                break
            data += chunk
            all_data.extend(chunk)
            STREAM.feed(DECODER.decode(chunk))
    return data


ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07")


def strip_ansi(text):
    return ANSI_RE.sub("", text)


def send(fd, text):
    os.write(fd, text.encode())


def type_slow(fd, text, settle=0.08):
    """Type character by character, draining the master after each key."""
    typed = b""
    for ch in text:
        send(fd, ch)
        typed += read_available(fd, settle)
    return typed


def prompt_ready():
    """True when the shell cursor sits on a fresh, empty `PROMPT> ` line."""
    line = SCREEN.display[SCREEN.cursor.y]
    return line.startswith("PROMPT>") and not line[len("PROMPT> "):].strip()


def wait_prompt(fd, total=10.0, interval=0.4):
    """Read until the shell shows its next empty prompt."""
    buf = b""
    start = time.time()
    while time.time() - start < total:
        buf += read_available(fd, interval)
        if prompt_ready():
            break
    return buf


def wait_for(fd, marker, total=12.0, interval=0.5):
    """Read until `marker` appears on the emulated screen."""
    buf = b""
    start = time.time()
    while time.time() - start < total:
        buf += read_available(fd, interval)
        if marker in screen_text():
            break
    return buf


def seed_config(config_home):
    """Skip the wizard; dead LLM endpoint so no real call is possible."""
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps({"llm": {"base_url": "http://127.0.0.1:9",
                                    "api_key": "sk-dead"}}))


def make_clean_shell(config_home):
    """A wrapper shell with a fixed `PROMPT> ` prompt (see smoke_memory)."""
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    """One isolated Basher PTY session in its own HOME/config/work dir."""

    def __init__(self, name):
        # One screen model per session: scenarios must not see each other.
        SCREEN.reset()
        DECODER.reset()
        self.config_home = tempfile.mkdtemp(prefix=f"basher-smoke-undo-{name}-")
        self.home = os.path.join(self.config_home, "home")
        self.work = os.path.join(self.config_home, "work")
        os.makedirs(self.home)
        os.makedirs(self.work)
        seed_config(self.config_home)
        shell = make_clean_shell(self.config_home)

        env = dict(os.environ)
        env["SHELL"] = shell
        env["XDG_CONFIG_HOME"] = self.config_home
        env["HOME"] = self.home

        self.master, slave = pty.openpty()
        os.set_blocking(self.master, False)
        import fcntl
        import struct
        import termios

        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0))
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

        # The splash plays out with no keys, then the shell prompt appears.
        seen = read_available(self.master, 4.5)
        for _ in range(15):
            seen += read_available(self.master, 0.8)
            if prompt_ready():
                break
        # Pin the shell's cwd explicitly (the test must never touch the
        # real home, whatever cwd the PTY started in).
        type_slow(self.master, f"cd {self.work}\r")
        wait_prompt(self.master)

    def file(self, name="f.txt"):
        return os.path.join(self.work, name)

    def seed_file(self, content):
        """Write the file outside the PTY, before the session runs."""
        with open(self.file(), "w") as f:
            f.write(content)

    def read_file(self):
        with open(self.file()) as f:
            return f.read()

    def external_write(self, content):
        """A hostile edit made outside Basher (the driver writes directly)."""
        with open(self.file(), "w") as f:
            f.write(content)

    def run_line(self, text, total=10.0):
        typed = type_slow(self.master, text + "\r")
        return typed + wait_prompt(self.master, total=total)

    def open_undo(self):
        typed = type_slow(self.master, ":undo\r")
        return typed + wait_for(self.master, "operation(s)", total=12.0)

    def close(self):
        send(self.master, "exit 0\r")
        read_available(self.master, 1.0)
        send(self.master, "\x11")  # Ctrl+Q quits Basher
        time.sleep(0.5)
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        read_available(self.master, 0.5)
        os.close(self.master)
        shutil.rmtree(self.config_home, ignore_errors=True)
        return self.proc.returncode


def phase_text(_raw):
    """The emulated screen at this point (the raw diff is not greppable)."""
    return screen_text()


def main():
    checks = {}
    codes = []

    # --- Scenario A: drift detected on the open list --------------------
    print("=== A: drift while the undo list is open ===")
    a = Session("drift")
    a.seed_file("v1\n")  # the op's pre-state == its post-state
    a.run_line("echo v1 > f.txt")
    checks["A: command produced v1"] = a.read_file() == "v1\n"

    listing = phase_text(a.open_undo())
    checks["A: undo list shows the op"] = "echo v1 > f.txt" in listing

    # The fingerprint is taken when :undo opens (current == v1). The
    # hostile edit lands *after* that observation, while the list is open.
    a.external_write("v1.5\n")

    first = phase_text(type_slow(a.master, "r") + wait_for(a.master, "edited outside basher"))
    checks["A: first r shows the drift warning"] = "⚠ edited outside basher since" in first
    checks["A: warning names the discard"] = "restoring discards those changes" in first
    checks["A: warning names the drifted file"] = "changed outside basher" in first and "f.txt" in first
    checks["A: warning shows the before-vs-current diff"] = "v1.5" in first
    checks["A: first r wrote nothing"] = a.read_file() == "v1.5\n"

    second = phase_text(type_slow(a.master, "r") + wait_for(a.master, "restored"))
    checks["A: second r restores v1"] = a.read_file() == "v1\n"
    checks["A: restore notice"] = "restored" in second

    # The safety snapshot taken before the restore lets the next undo
    # recover the externally-edited v1.5.
    listing2 = phase_text(a.open_undo())
    checks["A: undo of the undo is listed"] = "undo: echo v1 > f.txt" in listing2
    type_slow(a.master, "r")
    wait_for(a.master, "restored")
    checks["A: subsequent undo recovers v1.5"] = a.read_file() == "v1.5\n"
    codes.append(a.close())

    # --- Scenario B: external edit before the observation --------------
    # Documented semantics: the fingerprint means "what the file looked
    # like when we last could observe it", so an edit that landed before
    # :undo opened is part of the baseline → no warning, silent restore of
    # the pre-state.
    print("=== B: external edit absorbed by the observation ===")
    b = Session("absorb")
    b.seed_file("v0\n")
    b.run_line("echo v1 > f.txt")
    b.external_write("v1.5\n")
    b.open_undo()
    single = phase_text(type_slow(b.master, "r") + wait_for(b.master, "restored"))
    checks["B: edit before observation is not drift"] = "edited outside basher" not in single
    checks["B: single r restores the pre-state"] = b.read_file() == "v0\n"
    codes.append(b.close())

    # --- Scenario C: the clean path ------------------------------------
    print("=== C: no external edit ===")
    c = Session("clean")
    c.seed_file("v0\n")
    c.run_line("echo v1 > f.txt")
    c.open_undo()
    clean = phase_text(type_slow(c.master, "r") + wait_for(c.master, "restored"))
    checks["C: no warning on the clean path"] = "edited outside basher" not in clean
    checks["C: single r restores silently"] = c.read_file() == "v0\n"
    codes.append(c.close())

    # --- Scenario D: the in-place edit (the owner's report, task 076) ---
    # `sed -i` writes without a redirect, so the classifier used to track
    # nothing and the op never reached the undo list. (`-i.bak` is the
    # portable in-place form: BSD sed's `-i ''` is a no-op under GNU sed,
    # which reads the empty '' as the *script* — the classification of the
    # BSD form is covered by a unit test.)
    print("=== D: sed -i is undoable ===")
    d = Session("sed")
    d.seed_file("v1\n")
    d.run_line("sed -i.bak 's/v1/v2/' f.txt")
    checks["D: the sed edit landed"] = d.read_file() == "v2\n"
    listing = phase_text(d.open_undo())
    checks["D: the undo list shows the sed op"] = "sed -i" in listing
    restored = phase_text(type_slow(d.master, "r") + wait_for(d.master, "restored"))
    checks["D: r restores the pre-edit content"] = d.read_file() == "v1\n"
    checks["D: restore notice"] = "restored" in restored
    codes.append(d.close())

    # --- Scenario E: a command behind a wrapper (task 077, DC-103) ------
    # `env FOO=1 rm f.txt` used to track nothing (the wrapper hid the
    # command), so the op never reached the undo list.
    print("=== E: a wrapped rm is undoable ===")
    e = Session("wrapper")
    e.seed_file("v1\n")
    e.run_line("env FOO=1 rm f.txt")
    checks["E: the wrapped rm deleted the file"] = not os.path.exists(e.file())
    listing = phase_text(e.open_undo())
    checks["E: the undo list shows the wrapped op"] = "rm f.txt" in listing
    restored = phase_text(type_slow(e.master, "r") + wait_for(e.master, "restored"))
    checks["E: r restores the deleted file"] = e.read_file() == "v1\n"
    checks["E: restore notice"] = "restored" in restored
    codes.append(e.close())

    # --- Scenario F: a command in a `-c` string (task 077, DC-103) ------
    print("=== F: sh -c 'rm …' is undoable ===")
    f = Session("shellc")
    f.seed_file("v1\n")
    f.run_line("sh -c 'rm f.txt'")
    checks["F: the sh -c rm deleted the file"] = not os.path.exists(f.file())
    listing = phase_text(f.open_undo())
    checks["F: the undo list shows the sh -c op"] = "sh -c" in listing
    restored = phase_text(type_slow(f.master, "r") + wait_for(f.master, "restored"))
    checks["F: r restores the deleted file"] = f.read_file() == "v1\n"
    checks["F: restore notice"] = "restored" in restored
    codes.append(f.close())

    with open("/tmp/opencode/undo_drift_raw.bin", "wb") as fh:
        fh.write(all_data)

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit codes: {codes}")
    if any(code != 0 for code in codes):
        ok = False

    if not ok:
        print("\nUNDO DRIFT SMOKE TEST FAILED")
        sys.exit(1)
    print("\nUNDO DRIFT SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
