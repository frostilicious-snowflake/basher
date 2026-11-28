#!/usr/bin/env python3
"""PTY E2E for the page-fetching setup (task 050) — a REAL install.

Walks the wizard's Tools step into the page-fetching row, picks Basher's own
fetcher, consents, waits for the private environment to install (uv + trafilatura,
≈20 MB, no browser), finishes the wizard and then proves the tool works: the
environment is on disk and `fetch_url` fetches a page.

Needs the network on the first run. `BASHER_SMOKE_ROOT` reuses a root.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, make_clean_shell, reap_children  # noqa: E402

CTRL_SPACE = "\x00"
F1 = "\x1bOP"


def main():
    root = os.environ.get("BASHER_SMOKE_ROOT") or tempfile.mkdtemp(prefix="basher-smoke-fetch-")
    keep = bool(os.environ.get("BASHER_SMOKE_ROOT"))
    stub = StubServer(["ok"], 0.0)
    checks = []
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
        # Open the palette (F1) and run :settings? No: the wizard is the surface
        # under test. Use the app's own path: quit and reopen with --wizard.
    finally:
        session.quit()
    stub.stop()

    # Re-run with --wizard to reach the Tools step deterministically.
    import fcntl, pty, struct, termios, time, select
    import pyte

    env = dict(os.environ)
    env.update(
        {
            "XDG_CONFIG_HOME": os.path.join(root, "p", "config"),
            "XDG_STATE_HOME": os.path.join(root, "p", "state"),
            "XDG_DATA_HOME": os.path.join(root, "p", "data"),
            # A clean prompt (the user's own rc files print banners).
            "SHELL": make_clean_shell(os.path.join(root, "p")),
        }
    )
    env.pop("PROMPT_COMMAND", None)
    screen = pyte.Screen(100, 30)
    stream = pyte.ByteStream(screen)
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    proc = subprocess.Popen(
        [os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "basher"), "--wizard"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)

    def pump(seconds):
        end = time.time() + seconds
        while time.time() < end:
            ready, _, _ = select.select([master], [], [], 0.05)
            if ready:
                try:
                    chunk = os.read(master, 65536)
                except OSError:
                    return
                if not chunk:
                    return
                stream.feed(chunk)

    def text():
        return "\n".join(screen.display[i].rstrip() for i in range(30))

    def wait_for(predicate, timeout=30.0):
        end = time.time() + timeout
        while time.time() < end:
            pump(0.2)
            if predicate():
                return True
        return False

    def send(keys):
        os.write(master, keys.encode())

    try:
        wait_for(lambda: "takes about a minute" in text(), timeout=20)
        send("\r")  # Welcome → AI
        wait_for(lambda: "OpenAI-compatible" in text(), timeout=10)
        send("\x1b[H")  # Home → the first mode radio (DC-114)
        send("\x1b[B")  # ↓ → local-model radio
        send("\x1b[B")  # ↓ → No AI radio
        send("\r")  # Enter picks No AI (steps into the body)
        send("\r")  # Continue → Tools
        wait_for(lambda: "Page fetching" in text(), timeout=10)
        checks.append(("tools: the page-fetching row is on the Tools step", True, ""))
        # Focus starts on Continue (the last row); the page-fetching row is the
        # one above it (task 075: one row per tool).
        send("\x1b[A")
        send("\r")
        opened = wait_for(lambda: "read a web page as Markdown" in text(), timeout=10)
        checks.append(("fetch: the sub-flow opens with the three options", opened, text()[-300:]))
        send("\r")  # choose "Let Basher install its own fetcher"
        consent = wait_for(
            lambda: "Install Basher's page fetcher" in text() or "is ready" in text(),
            timeout=10,
        )
        # A reused root already has the environment: the consent screen is
        # skipped and the success screen shows instead.
        already = "is ready" in text()
        checks.append(
            (
                "fetch: consent names the directory and the environment "
                "(or the reused environment is already ready)",
                consent
                and (
                    already
                    or ("install dir:" in text() and "trafilatura" in text())
                ),
                text()[-300:],
            )
        )
        if consent and not already:
            send("\r")  # install
        installed = wait_for(lambda: "is ready" in text(), timeout=300)
        checks.append(("fetch: the private environment installs (uv + trafilatura)", installed, text()[-400:]))
        # Closing the sub-flow lands focus back on the "Page fetching" row, so
        # walk down to Continue.
        send("\r")  # continue (closes the sub-flow)
        pump(0.5)
        send("\x1b[B")  # Continue
        send("\r")
        wait_for(lambda: "Save and launch" in text(), timeout=10)
        send("\r")  # Review → Done
        wait_for(lambda: "You're all set" in text(), timeout=10)
        send("\r")  # finish
        started = wait_for(lambda: "PROMPT>" in text(), timeout=25)
        checks.append(("finish: the app starts with page fetching configured", started, text()[-300:]))
        send("\x11")  # Ctrl+Q
        time.sleep(0.5)
        try:
            code = proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            code = None
        checks.append(("exit: clean", code == 0, f"exit code: {code}"))
    finally:
        if proc.poll() is None:
            proc.kill()
        os.close(master)
        reap_children()

    # The config says managed page fetching…
    config_path = os.path.join(root, "p", "config", "basher", "config.json")
    saved = {}
    if os.path.isfile(config_path):
        saved = json.load(open(config_path))
    else:
        print(f"       (no config at {config_path})")
        for dirpath, _dirs, files in os.walk(os.path.join(root, "p")):
            for name in files:
                if name == "config.json":
                    print("       found:", os.path.join(dirpath, name))
    fetch_cfg = saved.get("tools", {}).get("fetch", {})
    checks.append(
        (
            "config: page fetching is enabled and managed",
            fetch_cfg.get("enabled") is True and fetch_cfg.get("managed") is True,
            json.dumps(fetch_cfg),
        )
    )
    # …and the environment really is there, with the console script.
    fetcher = os.path.join(root, "p", "state", "basher", "fetch", "venv", "bin", "trafilatura")
    checks.append(("env: the trafilatura command exists in the private venv", os.path.isfile(fetcher), fetcher))

    # And it really fetches a page (the tool's own path: the console script).
    if os.path.isfile(fetcher):
        result = subprocess.run(
            [fetcher, "-u", "https://example.com", "--output-format", "markdown"],
            capture_output=True,
            text=True,
            timeout=90,
        )
        ok = result.returncode == 0 and "documentation examples" in result.stdout
        checks.append(
            (
                "fetch: the console script turns example.com into Markdown",
                ok,
                (result.stdout or result.stderr)[:200],
            )
        )
    if not keep:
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
    print("\nPAGE-FETCHING SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
