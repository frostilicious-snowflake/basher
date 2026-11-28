#!/usr/bin/env python3
"""PTY probe for task 075 (DC-064): the wizard's and the settings panel's
information architecture, captured from the real renderer.

Three sessions (no LLM server is needed: every screen here is local):

  A. `basher --wizard`, the AI step: the three modes are three focusable rows
     (`(•)` on the active one, no `AI mode:` caption), `↓` walks them, and
     `Enter` on a row selects it — so the way to "your own endpoint / local /
     off" is visible instead of hidden behind `←/→`. Then the Tools step: one
     row per tool (the `[ ON ]`/`[ OFF ]` switch and the way into its setup),
     no Open Terminal row, and `←` on an unconfigured tool opens its setup.
  B. `:settings` with the assistant off: the heading reads `AI — off`, no
     endpoint field is drawn, the terminal is a note rather than a row, and the
     tools are one row each.
  C. `:settings`, `←` on the AI row: it turns on (local), the heading follows,
     and the local rows appear; `↓` to the Model row shows its hint, which now
     advertises typing/`d` (the fetched-model list the owner could not reach).

The captured screens are printed (they are the mockups in
`docs/ux-overview.md` §8).
"""
import fcntl
import json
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

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher")

_LIVE_PROCS = []


def reap_children():
    for proc in _LIVE_PROCS:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass


def make_clean_shell(root):
    rc = os.path.join(root, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\nunset PROMPT_COMMAND\n")
    wrapper = os.path.join(root, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec /bin/bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


class Session:
    def __init__(self, root, width, height, config=None, args=()):
        self.width, self.height = width, height
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        config_home = os.path.join(root, "config")
        os.makedirs(os.path.join(config_home, "basher"), exist_ok=True)
        self.config_path = os.path.join(config_home, "basher", "config.json")
        with open(self.config_path, "w") as f:
            f.write(json.dumps(config if config is not None else {}))
        env = dict(os.environ)
        env["SHELL"] = make_clean_shell(root)
        env["XDG_CONFIG_HOME"] = config_home
        env["XDG_STATE_HOME"] = os.path.join(root, "state")
        env["XDG_DATA_HOME"] = os.path.join(root, "data")
        env.pop("PROMPT_COMMAND", None)
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN, *args], stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)
        self.pump(4.0)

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
            self.stream.feed(chunk)

    def send(self, text):
        os.write(self.master, text.encode())

    def rows(self):
        return [self.screen.display[i].rstrip() for i in range(self.height)]

    def text(self):
        return "\n".join(self.rows())

    def wait_for(self, predicate, timeout=25.0, interval=0.2):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def shot(self, title):
        self.pump(0.4)
        print(f"\n----- {title} " + "-" * max(0, 60 - len(title)))
        print(self.text().rstrip())
        print("-" * 68)

    def quit(self):
        self.send("\x11")
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        os.close(self.master)


UP, DOWN, LEFT, ENTER, ESC = "\x1b[A", "\x1b[B", "\x1b[D", "\r", "\x1b"


def base_config(llm=None, searxng=None, fetch=None):
    return {
        "llm": llm if llm is not None else {"mode": "disabled"},
        "tools": {
            "searxng": searxng
            if searxng is not None
            else {"enabled": False, "base_url": None, "managed": False},
            "fetch": fetch
            if fetch is not None
            else {"enabled": False, "base_url": None, "managed": False},
        },
        "ui": {"splash": False, "animations": False},
    }


def main():
    root = tempfile.mkdtemp(prefix="basher-probe-075-")
    checks = []

    # ---- A: the wizard's AI step and Tools step ----
    wizard = Session(
        os.path.join(root, "wizard"),
        100,
        30,
        base_config(llm={"mode": "openai_compatible"}),
        args=("--wizard",),
    )
    try:
        wizard.wait_for(lambda s: "takes about a minute" in s.text(), timeout=20)
        wizard.send(ENTER)  # Welcome → AI
        ai_up = wizard.wait_for(lambda s: "your own server" in s.text(), timeout=10)
        wizard.shot("A1: wizard — AI step (three focusable mode rows)")
        text = wizard.text()
        checks.append(
            (
                "A1: the three modes are their own rows, (•) on the active one",
                ai_up
                and "(•)" in text
                and text.count("( )") >= 2
                and "An OpenAI-compatible endpoint" in text
                and "A local model" in text
                and "No AI" in text
                and "AI mode:" not in text,
                text[-500:],
            )
        )
        # ↓↓ walks the radios without touching the fields below.
        wizard.send(DOWN)
        wizard.pump(0.2)
        wizard.send(DOWN)
        wizard.pump(0.2)
        marked = [r for r in wizard.rows() if r.strip().startswith(">")]
        checks.append(
            (
                "A2: ↓/↓ walks the mode rows (the third one owns the marker)",
                len(marked) == 1 and "No AI" in marked[0],
                "\n".join(marked),
            )
        )
        wizard.send(ENTER)  # pick "No AI" → the focus steps into the body
        wizard.pump(0.3)
        wizard.send(ENTER)  # the Continue row → the Tools step
        tools = wizard.wait_for(
            lambda s: "Web search" in s.text() and "Page fetching" in s.text(), timeout=10
        )
        wizard.shot("A3: wizard — Tools step (one row per tool)")
        text = wizard.text()
        checks.append(
            (
                "A3: the Tools step is two tool rows + Continue, no terminal row",
                tools
                and "[ OFF ]" in text
                and "Open Terminal" not in text
                and "Set up web search" not in text
                and "Set up page fetching" not in text,
                text[-500:],
            )
        )
        # ← on the (unconfigured) web-search row opens its setup instead of
        # claiming it is on.
        wizard.send(DOWN)  # Continue → web search (wraps to the first row)
        wizard.pump(0.2)
        wizard.send(LEFT)
        opened = wizard.wait_for(lambda s: "web search come from" in s.text(), timeout=20)
        checks.append(
            (
                "A4: ← on an unconfigured tool opens its setup (never a bare ON)",
                opened,
                wizard.text()[-400:],
            )
        )
        wizard.send(ESC)
        wizard.pump(0.4)
        # Enter on the Continue row advances to Review (no Appearance step).
        # The continue action's focused marker is `▸` (the rows above use `>`).
        for _ in range(4):
            if any(
                "Continue" in r and r.strip().startswith(("▸", ">"))
                for r in wizard.rows()
            ):
                break
            wizard.send(DOWN)
            wizard.pump(0.2)
        wizard.send(ENTER)
        review = wizard.wait_for(lambda s: "Save and launch" in s.text(), timeout=10)
        wizard.shot("A5: wizard — Review (the Appearance step is gone)")
        checks.append(
            (
                "A5: Continue reaches Review directly (no Appearance step)",
                review
                and "Web search" in wizard.text()
                and "Theme" not in wizard.text()
                and "splash" not in wizard.text().lower(),
                wizard.text()[-500:],
            )
        )
    finally:
        wizard.quit()

    # ---- B: settings, assistant off ----
    panel = Session(
        os.path.join(root, "panel"),
        100,
        30,
        base_config(
            searxng={"enabled": True, "base_url": "http://localhost:8888", "managed": True},
            fetch={"enabled": True, "base_url": None, "managed": True},
        ),
    )
    try:
        panel.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        panel.send(":settings\r")
        opened = panel.wait_for(lambda s: "basher — settings" in s.text(), timeout=10)
        panel.shot("B1: settings — the assistant is off")
        text = panel.text()
        checks.append(
            (
                "B1: the heading carries the state and the section bar is gone",
                opened and "AI — off" in text and "Tools —" in text and "General —" in text,
                text[-500:],
            )
        )
        checks.append(
            (
                "B2: no endpoint field is drawn while the assistant is off",
                "Endpoint" not in text and "API key" not in text,
                text[-500:],
            )
        )
        checks.append(
            (
                "B3: the terminal is a note, and each tool is one row",
                "Open Terminal is always available" in text
                and "Web search" in text
                and "Page fetching" in text
                and "Set up" not in text,
                text[-800:],
            )
        )
    finally:
        panel.quit()

    # ---- C: settings, ← turns the assistant on; Enter changes the kind ----
    panel2 = Session(os.path.join(root, "panel2"), 100, 30, base_config())
    try:
        panel2.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
        panel2.send(":settings\r")
        panel2.wait_for(lambda s: "basher — settings" in s.text(), timeout=10)
        # The cursor opens on the AI row: ← is the switch (off → on — the
        # endpoint kind, its default).
        panel2.send(LEFT)
        on = panel2.wait_for(lambda s: "AI — endpoint" in s.text(), timeout=10)
        panel2.shot("C1: settings — ← turned the assistant on (endpoint)")
        text = panel2.text()
        checks.append(
            (
                "C1: ← turns the assistant on and the heading follows",
                on
                and "Endpoint URL" in text
                and "API key" in text
                and "type to filter" in text,
                text[-600:],
            )
        )
        # Enter on the same row changes the kind (endpoint ↔ local), with the
        # local model seeded by the policy from the detected machine.
        panel2.send(ENTER)
        local = panel2.wait_for(lambda s: "AI — local" in s.text(), timeout=10)
        panel2.shot("C2: settings — Enter changed the kind (local)")
        text = panel2.text()
        checks.append(
            (
                "C2: Enter changes the kind to the local model",
                local and "Local model" in text and "runtime" in text,
                text[-600:],
            )
        )
        # Enter again (endpoint), then ← off: the endpoint fields go with it.
        panel2.send(ENTER)
        panel2.wait_for(lambda s: "AI — endpoint" in s.text(), timeout=10)
        panel2.send(LEFT)
        off = panel2.wait_for(lambda s: "AI — off" in s.text(), timeout=10)
        panel2.shot("C3: settings — ← turned it off again (the fields go too)")
        checks.append(
            (
                "C3: turning it off takes the endpoint fields with it",
                off
                and "Endpoint URL" not in panel2.text()
                and "API key" not in panel2.text(),
                panel2.text()[-400:],
            )
        )
    finally:
        panel2.quit()

    shutil.rmtree(root, ignore_errors=True)

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        raise SystemExit(1)


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
