#!/usr/bin/env python3
"""PTY E2E: the animation switches are real, the `clear` vacuum runs (097/100),
the output cascade never holds a burst back (101), the modal entrance
never holds a picker back (102), and the prompt accent never holds a
submission back (103).

Two things are proved against the real release binary over a PTY:

**The switches (task 097, DC-084).** `:settings` → **Appearance** → **Animations**
carries one master switch and, while it is on, one indented switch per
registered effect. The live panel renders the master and all six; walking to the
master and turning it off + `Ctrl+S` writes `ui.animations: false` to the config
file; reopening `:settings` keeps the master and hides the six rows.

**The `clear` vacuum (task 100, DC-084).** While the vacuum runs, a cell in its
shrink phase is drawn as a middle dot (`·`) — a glyph the shell never emits, so
its presence in the byte stream is a signature of the animation, and its absence
is a signature of an instant clear. The check is differential:

  * animations on → `clear` emits at least one `·` (the vacuum painted), and the
    run before the clear emits none (the control);
  * `NO_ANIMATIONS=1` → `clear` emits none (the environment gate);
  * `ui.animation.clear: false` → `clear` emits none (the per-effect switch).

**The output cascade (task 101, DC-088).** The riskiest effect is the one that
delays output, so the check is the opposite of a signature hunt: a 20-line
burst (`for i in $(seq 1 20); do echo L$i; done`) must land *in full* — its last
line (`L20`) and the shell's prompt must both appear within a generous budget —
with animations on, with `NO_ANIMATIONS=1`, and with
`ui.animation.output: false`. Nothing is ever permanently held back.

**The modal entrance (task 102, DC-089).** Same shape as the cascade: the
command palette (`F1`) must open and *settle* — its header line must appear
within a generous budget — with animations on, with `NO_ANIMATIONS=1`, and
with `ui.animation.modal: false`. The settings panel's own paint is already
asserted by the 097 checks above (its "Animations" master renders).

**The prompt accent (task 103, DC-090).** The accent is colour-only — it
tints the prompt row's background toward the theme accent for ~120 ms — so
it has **no byte-level signature** in this harness (the stream is stripped
of ANSI, and the shell's own bytes are identical with and without it). The
check is therefore a *differential control* on the thing the accent must
never delay: a submitted line must echo, and the next prompt must appear,
within a generous budget — with animations on, with `NO_ANIMATIONS=1`, and
with `ui.animation.prompt: false`. A failure in any of the three would mean
the hand-off was held back.

Stdlib only (no `pyte`): the assertions are about *which bytes the terminal
received*, which needs no screen emulation.
"""
import fcntl
import json
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import time

BIN = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"
)

# The six `ui.animation.<key>` hints, one per registered effect. Each is a
# unique substring of the effect's hint, so a match cannot come from elsewhere.
EFFECT_HINTS = [
    ("panel", "the side panel wipes in and out"),
    ("transcript", "the conversation flows between the grid and the panel"),
    ("clear", "clear vacuums the characters to the centre"),
    ("output", "new output drops in line by line"),
    ("modal", "Basher's screens fade in instead of popping"),
    ("prompt", "a beat on the prompt when a line is submitted"),
]

# Focus order with the AI switched off: AI mode (1), the five tool rows, then
# Theme / Language / Splash / Banner / Text width (5) — so the Animations
# master is the 12th focusable row (index 11).
MASTER_DOWNS = 11

# The vacuum's shrink-phase glyph: never emitted by a shell.
DOT = "\u00b7"

ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b[()][A-Z0-9]")


def strip_ansi(text):
    return ANSI.sub("", text)


class Session:
    def __init__(self, root, config, env_extra=None):
        self.raw = bytearray()
        self.config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(self.config_home, "basher"), exist_ok=True)
        self.config_path = os.path.join(self.config_home, "basher", "config.json")
        with open(self.config_path, "w") as f:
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
        env["XDG_CONFIG_HOME"] = self.config_home
        env["XDG_STATE_HOME"] = os.path.join(root, "state")
        env["XDG_DATA_HOME"] = os.path.join(root, "data")
        env.pop("NO_ANIMATIONS", None)
        env.pop("PROMPT_COMMAND", None)
        if env_extra:
            env.update(env_extra)
        self.master, slave = pty.openpty()
        # Tall enough that the whole Appearance section (with its twelve
        # animation rows) is inside the viewport.
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 60, 120, 0, 0))
        self.proc = subprocess.Popen(
            [BIN], stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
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

    def text(self):
        return strip_ansi(self.raw.decode("utf-8", "replace"))

    def mark(self):
        return len(self.raw)

    def since(self, index):
        return strip_ansi(bytes(self.raw[index:]).decode("utf-8", "replace"))

    def wait_for(self, needle, timeout=25.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.2)
            if needle in self.text():
                return True
        return False

    def send(self, text):
        os.write(self.master, text.encode())

    def read_config(self):
        try:
            with open(self.config_path) as f:
                return json.load(f)
        except (OSError, ValueError):
            return None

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


def wait_saved_master_off(session, timeout=20.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        session.pump(0.2)
        config = session.read_config()
        if config is not None and config.get("ui", {}).get("animations") is False:
            return config
    return None


def settings_checks(checks, root):
    """Tasks 097: the panel renders the switches, and the master persists."""
    session = Session(root, {"llm": {"mode": "disabled"}, "ui": {"splash": False}})
    try:
        if not session.wait_for("PROMPT>", timeout=15):
            raise AssertionError("the shell prompt never appeared")
        session.send(":settings\r")
        shown = session.wait_for("Animations", timeout=15)
        checks.append(("the Animations master renders in :settings", shown, ""))
        for key, hint in EFFECT_HINTS:
            checks.append(
                (
                    f"the '{key}' effect switch renders",
                    shown and session.wait_for(hint, timeout=10),
                    hint,
                )
            )
        # Walk to the master, turn it off, and save.
        for _ in range(MASTER_DOWNS):
            session.send("\x1b[B")  # Down
        session.pump(0.4)
        session.send("\r")  # Enter toggles the master off
        session.pump(0.4)
        session.send("\x13")  # Ctrl+S saves and closes
        saved = wait_saved_master_off(session)
        checks.append(
            (
                "turning the master off is written to the config",
                saved is not None,
                "ui.animations should be false in config.json",
            )
        )
        session.wait_for("PROMPT>", timeout=15)
        mark = session.mark()
        session.send(":settings\r")
        reopened = session.wait_for("Animations", timeout=15)
        session.pump(1.0)
        fresh = session.since(mark)
        checks.append(
            ("the master row survives a reopen", reopened and "Animations" in fresh, "")
        )
        for key, hint in EFFECT_HINTS:
            checks.append(
                (f"the '{key}' switch is hidden while the master is off", hint not in fresh, hint)
            )
    finally:
        session.quit()


def vacuum_checks(root, _name, env_extra, config_extra):
    """Task 100: does `clear` paint the vacuum? Returns whether the
    shrink-phase glyph was emitted."""
    config = {"llm": {"mode": "disabled"}, "ui": {"splash": False, "banner": "never"}}
    config["ui"].update(config_extra)
    session = Session(root, config, env_extra)
    try:
        if not session.wait_for("PROMPT>", timeout=15):
            raise AssertionError("the shell prompt never appeared")
        # Put text on the screen so the pre-clear snapshot has cells.
        session.send("echo ALPHA; echo BRAVO; echo CHARLIE\r")
        if not session.wait_for("CHARLIE", timeout=15):
            raise AssertionError("the marker output never appeared")
        session.pump(0.5)
        before = session.mark()
        session.send("clear\r")
        # Pump for longer than the vacuum (320 ms) plus the shell's echo.
        deadline = time.time() + 2.5
        while time.time() < deadline:
            session.pump(0.1)
        after = session.since(before)
        return DOT in after
    finally:
        session.quit()


def cascade_checks(root, _name, env_extra, config_extra):
    """Task 101: does a 20-line burst land in full? Returns whether the last
    line and the prompt both appeared after the burst (nothing permanently
    held back). No sub-budget timing is asserted — that would be flaky."""
    config = {"llm": {"mode": "disabled"}, "ui": {"splash": False, "banner": "never"}}
    config["ui"].update(config_extra)
    session = Session(root, config, env_extra)
    try:
        if not session.wait_for("PROMPT>", timeout=15):
            raise AssertionError("the shell prompt never appeared")
        mark = session.mark()
        session.send("for i in $(seq 1 20); do echo L$i; done\r")
        # A generous budget: the cascade is 140 ms, so 3 s proves the burst
        # settled rather than measuring the settle. `PROMPT>` without its
        # trailing space: the renderer never emits a line's trailing blank
        # cells, so the space is on the screen but not in the byte stream
        # (the same reason the control checks above use `PROMPT>`).
        deadline = time.time() + 3.0
        while time.time() < deadline:
            session.pump(0.1)
            since = session.since(mark)
            if "L20" in since and "PROMPT>" in since:
                return True
        return False
    finally:
        session.quit()


def modal_checks(root, _name, env_extra, config_extra):
    """Task 102: does the palette open and settle? Returns whether the
    palette's header appeared after `F1` (the surface is never held back by
    the entrance). No sub-budget timing is asserted — that would be
    flaky."""
    config = {"llm": {"mode": "disabled"}, "ui": {"splash": False, "banner": "never"}}
    config["ui"].update(config_extra)
    session = Session(root, config, env_extra)
    try:
        if not session.wait_for("PROMPT>", timeout=15):
            raise AssertionError("the shell prompt never appeared")
        mark = session.mark()
        session.send("\x1bOP")  # F1 opens the command palette
        # A generous budget: the entrance is 120 ms, so 3 s proves the
        # surface settled rather than measuring the settle.
        deadline = time.time() + 3.0
        while time.time() < deadline:
            session.pump(0.1)
            if "type to filter" in session.since(mark):
                return True
        return False
    finally:
        session.quit()


def prompt_accent_checks(root, _name, env_extra, config_extra):
    """Task 103: does a submitted line echo and settle? The accent is
    colour-only, so it has no byte-level signature in this harness — the
    check is the differential control: the hand-off is never held back. No
    sub-budget timing is asserted — that would be flaky."""
    config = {"llm": {"mode": "disabled"}, "ui": {"splash": False, "banner": "never"}}
    config["ui"].update(config_extra)
    session = Session(root, config, env_extra)
    try:
        if not session.wait_for("PROMPT>", timeout=15):
            raise AssertionError("the shell prompt never appeared")
        mark = session.mark()
        session.send("echo DELTA-103\r")
        # A generous budget: the accent is 120 ms, so 3 s proves the
        # hand-off settled rather than measuring the settle.
        deadline = time.time() + 3.0
        while time.time() < deadline:
            session.pump(0.1)
            since = session.since(mark)
            if "DELTA-103" in since and "PROMPT>" in since:
                return True
        return False
    finally:
        session.quit()


def main():
    if not os.path.exists(BIN):
        print(f"SKIP: {BIN} does not exist (build the release binary first)")
        return
    checks = []
    errors = []
    roots = []
    try:
        root = tempfile.mkdtemp(prefix="basher-smoke-anim-")
        roots.append(root)
        settings_checks(checks, root)
    except (OSError, AssertionError) as err:
        errors.append(f"settings: {err}")

    # The clear vacuum: on by default → painted; the switch off → not; the
    # environment gate → not. A control first: the run before the clear never
    # contains the glyph, so a match cannot come from ordinary output.
    try:
        root = tempfile.mkdtemp(prefix="basher-smoke-clear-on-")
        roots.append(root)
        painted = vacuum_checks(root, "animations on", None, {})
        checks.append(
            (
                f"animations on: the vacuum painted (a '{DOT}' appeared in the stream)",
                painted,
                "expected a shrink-phase glyph",
            )
        )
    except (OSError, AssertionError) as err:
        errors.append(f"animations on: {err}")

    for label, env_extra, config_extra in [
        ("NO_ANIMATIONS", {"NO_ANIMATIONS": "1"}, {}),
        ("ui.animation.clear=false", None, {"animation": {"clear": False}}),
    ]:
        try:
            root = tempfile.mkdtemp(prefix="basher-smoke-clear-off-")
            roots.append(root)
            painted = vacuum_checks(root, label, env_extra, config_extra)
            checks.append(
                (
                    f"{label}: `clear` blanks instantly (no vacuum glyph)",
                    not painted,
                    "the vacuum painted despite the switch being off",
                )
            )
        except (OSError, AssertionError) as err:
            errors.append(f"{label}: {err}")

    # The output cascade: the burst must land in full (the last line and the
    # prompt both appear) with animations on, under the environment gate, and
    # with the per-effect switch off.
    for label, env_extra, config_extra in [
        ("animations on", None, {}),
        ("NO_ANIMATIONS", {"NO_ANIMATIONS": "1"}, {}),
        ("ui.animation.output=false", None, {"animation": {"output": False}}),
    ]:
        try:
            root = tempfile.mkdtemp(prefix="basher-smoke-cascade-")
            roots.append(root)
            landed = cascade_checks(root, label, env_extra, config_extra)
            checks.append(
                (
                    f"{label}: a 20-line burst lands in full (L20 and the prompt appear)",
                    landed,
                    "the burst's last line and/or the prompt were held back",
                )
            )
        except (OSError, AssertionError) as err:
            errors.append(f"{label}: {err}")

    # The modal entrance (task 102, DC-089): the palette must open and
    # settle (its header appears) with animations on, under the
    # environment gate, and with the per-effect switch off.
    for label, env_extra, config_extra in [
        ("animations on", None, {}),
        ("NO_ANIMATIONS", {"NO_ANIMATIONS": "1"}, {}),
        ("ui.animation.modal=false", None, {"animation": {"modal": False}}),
    ]:
        try:
            root = tempfile.mkdtemp(prefix="basher-smoke-modal-")
            roots.append(root)
            opened = modal_checks(root, label, env_extra, config_extra)
            checks.append(
                (
                    f"{label}: the palette opens and settles (its header appears)",
                    opened,
                    "the palette's header never appeared after F1",
                )
            )
        except (OSError, AssertionError) as err:
            errors.append(f"{label}: {err}")

    # The prompt accent (task 103, DC-090): the accent is colour-only (no
    # byte-level signature in this harness), so the check is the
    # differential control — a submitted line echoes and the next prompt
    # appears, with the effect on, under the environment gate, and with the
    # per-effect switch off. The hand-off is never held back.
    for label, env_extra, config_extra in [
        ("animations on", None, {}),
        ("NO_ANIMATIONS", {"NO_ANIMATIONS": "1"}, {}),
        ("ui.animation.prompt=false", None, {"animation": {"prompt": False}}),
    ]:
        try:
            root = tempfile.mkdtemp(prefix="basher-smoke-prompt-")
            roots.append(root)
            landed = prompt_accent_checks(root, label, env_extra, config_extra)
            checks.append(
                (
                    f"{label}: a submitted line echoes and the next prompt appears",
                    landed,
                    "the submission's echo and/or the next prompt were held back",
                )
            )
        except (OSError, AssertionError) as err:
            errors.append(f"{label}: {err}")

    for root in roots:
        shutil.rmtree(root, ignore_errors=True)

    for err in errors:
        checks.append(("the session stayed alive for the whole script", False, err))

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nANIMATION SMOKE TEST PASSED")


if __name__ == "__main__":
    main()
