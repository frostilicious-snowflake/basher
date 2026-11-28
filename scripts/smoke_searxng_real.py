#!/usr/bin/env python3
"""Opt-in REAL end-to-end test of the private SearXNG instance (task 038/039).

Unlike every other smoke script this one is not hermetic: it downloads the
pinned SearXNG source, a private CPython and the dependency set (~165 MB) and
actually starts the server — no git needed, nothing installed system-wide. Run it
to prove the real recipe still works:

    python3 scripts/smoke_searxng_real.py

It drives the *wizard* (not the module API), so it covers the whole chain:
detection → decision screen → consent → install (streamed stages) → success →
config wiring → the app starting the instance → `/healthz` and the JSON search
API answering → Ctrl+Q → the instance dying with Basher.

Everything lands in a temp directory tree (`HOME`, `XDG_*`), so the real
machine's config, state and uv cache stay untouched.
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

# The engines a plain (category-less) search may query: the curated set's
# general-category engines (DC-037).
KEPT_GENERAL = {"brave", "duckduckgo", "wikipedia", "wikidata", "startpage"}

_LIVE_PROCS = []


def reap_children():
    for proc in _LIVE_PROCS:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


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
    """One Basher instance at 80x24 in a throwaway home directory."""

    def __init__(self, root, wrapper):
        width, height = 80, 24
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.ByteStream(self.screen)
        self.root = root
        env = dict(os.environ)
        env.update(
            {
                "HOME": os.path.join(root, "home"),
                "XDG_CONFIG_HOME": os.path.join(root, "config"),
                "XDG_STATE_HOME": os.path.join(root, "state"),
                "XDG_DATA_HOME": os.path.join(root, "data"),
                "SHELL": wrapper,
            }
        )
        env.pop("PROMPT_COMMAND", None)
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME"):
            os.makedirs(env[key], exist_ok=True)
        self.config_home = env["XDG_CONFIG_HOME"]
        self.state_home = env["XDG_STATE_HOME"]
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.proc = subprocess.Popen(
            [BIN, "--wizard"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            close_fds=True,
        )
        os.close(slave)
        _LIVE_PROCS.append(self.proc)
        self.pump(6.0)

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

    def text(self):
        return "\n".join(self.screen.display[i].rstrip() for i in range(24))

    def wait_for(self, predicate, timeout=20.0, interval=0.25):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(interval)
            if predicate(self):
                return True
        return False

    def state_file(self):
        return os.path.join(self.config_home, "basher", "searxng.json")

    def config_file(self):
        return os.path.join(self.config_home, "basher", "config.json")

    def install_root(self):
        return os.path.join(self.state_home, "basher", "searxng")


def http_get(url, timeout=10):
    """A tiny HTTP GET (no third-party deps): returns (status, body)."""
    import urllib.error
    import urllib.request

    try:
        with urllib.request.urlopen(url, timeout=timeout) as response:
            return response.status, response.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as err:  # a 403 IS the JSON-blocked case
        return err.code, err.read().decode("utf-8", "replace")
    except Exception as err:  # noqa: BLE001 - any transport failure is "down"
        return None, str(err)


def report(checks):
    """Print every check; returns True when they all passed."""
    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}", flush=True)
        if not passed:
            print(f"       {detail}", flush=True)
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}", flush=True)
    return ok


def dump_screen(session, label):
    print(f"      !! {label}; screen follows:", flush=True)
    for line in session.text().splitlines():
        if line.strip():
            print(f"      | {line}", flush=True)


def main():
    # A fixed root (BASHER_SMOKE_ROOT) makes re-runs cheap: the install root
    # and the uv cache survive, so the instance is already installed.
    keep_root = os.environ.get("BASHER_SMOKE_ROOT")
    if keep_root:
        root = keep_root
        os.makedirs(root, exist_ok=True)
    else:
        root = tempfile.mkdtemp(prefix="basher-smoke-searxng-real-")
    wrapper = make_clean_shell(root)
    session = Session(root, wrapper)
    checks = []
    port = None
    try:
        # ---- The wizard: Welcome → LLM (No AI) → Tools. ----
        session.wait_for(lambda s: "takes about a minute" in s.text(), timeout=20)
        session.send("\r")
        session.wait_for(lambda s: "OpenAI-compatible" in s.text(), timeout=10)
        # Select "No AI" — a re-run against a root whose saved config is
        # already "No AI" is fine: `Home` normalizes to the first radio, then
        # `↓`/`↓` walk to No AI and `Enter` picks it (DC-114; no `←/→`).
        if "( ) No AI" in session.text():
            session.send("\x1b[H")  # Home → first mode radio
            session.pump(0.2)
            session.send("\x1b[B")  # ↓ → local-model radio
            session.pump(0.2)
            session.send("\x1b[B")  # ↓ → No AI radio
            session.pump(0.3)
            session.send("\r")  # Enter picks No AI (steps into the body)
            session.pump(0.3)
        session.send("\r")  # Continue (or the already-active radio) → Tools
        tools_up = session.wait_for(lambda s: "Web search" in s.text(), timeout=10)
        checks.append(("wizard: reached the Tools screen", tools_up, session.text()[-300:]))

        # ---- Open the web-search sub-flow and walk to the private install. ----
        session.send("\x1b[B")  # Down → the setup row
        session.pump(0.3)
        session.send("\r")
        decided = session.wait_for(
            lambda s: "Where should web search come from?" in s.text(), timeout=30
        )
        checks.append(
            ("setup: detection finished on the decision screen",
             decided, session.text()[-300:])
        )
        # The "install" option sits after "use the found instance" (if any).
        for _ in range(3):
            if "> Let Basher install and run its own SearXNG" in session.text():
                break
            session.send("\x1b[B")
            session.pump(0.3)
        focused = "> Let Basher install and run its own SearXNG" in session.text()
        checks.append(
            ("setup: the private install option is focused and described",
             focused and "MB on disk" in session.text(),
             session.text()[-400:])
        )

        # ---- Consent, then the real install (streamed stages). ----
        session.send("\r")
        consent = session.wait_for(lambda s: "Install Basher's private SearXNG" in s.text(),
                                   timeout=10)
        if consent:
            # Confirm the plan. (An already-installed instance starts the
            # install straight away — a second Enter there would land on the
            # success screen and *close* the sub-flow.)
            session.send("\r")
        # An already-installed instance skips the consent screen and starts
        # the install immediately — the plan was shown on the previous run.
        already_installed = "Installing SearXNG" in session.text() or (
            "Basher's private SearXNG is running" in session.text()
        )
        checks.append(
            ("consent: the plan names the path, the size and both ways forward",
             (consent and "MB on disk" in session.text()
              and "Install and continue" in session.text()
              and "Continue without web search" in session.text()) or already_installed,
             session.text()[-400:])
        )
        streaming = session.wait_for(
            lambda s: "Installing SearXNG" in s.text(), timeout=30
        )
        # With an already-installed root the install takes seconds, so the
        # success screen is equally valid proof that nothing froze.
        checks.append(
            ("install: the wizard streams the install (not a freeze)",
             streaming or "Basher's private SearXNG is running" in session.text(),
             session.text()[-400:])
        )
        # The real download + venv + dependencies take a couple of minutes.
        success = session.wait_for(
            lambda s: "Basher's private SearXNG is running" in s.text(), timeout=600
        )
        checks.append(
            ("install: the private instance came up (success screen)",
             success, session.text()[-500:])
        )
        if not success:
            dump_screen(session, "the wizard never showed the success screen")
            report(checks)
            raise SystemExit(1)

        # ---- Finish the wizard; the app starts with the managed instance. ----
        # Tools is three rows now (web search, page fetching, Continue), and
        # closing the sub-flow returns focus to the web-search row (task 075).
        session.send("\r")  # close the sub-flow
        session.wait_for(lambda s: "Web search" in s.text(), timeout=10)
        session.send("\x1b[B")  # → page-fetching row
        session.pump(0.2)
        session.send("\x1b[B")  # → Continue
        session.pump(0.2)
        session.send("\r")  # → Review
        session.wait_for(lambda s: "Save and launch" in s.text(), timeout=10)
        session.send("\r")  # → Done
        session.wait_for(lambda s: "You're all set" in s.text(), timeout=10)
        session.send("\r")  # finish → the app starts

        # The config must say "managed" (the port is dynamic by design).
        config_ok = False
        saved = {}
        for _ in range(40):
            session.pump(0.5)
            if os.path.isfile(session.config_file()):
                with open(session.config_file()) as f:
                    saved = json.load(f)
                searxng = saved.get("tools", {}).get("searxng", {})
                config_ok = (
                    searxng.get("enabled") is True
                    and searxng.get("managed") is True
                    and not searxng.get("base_url")
                )
                if config_ok:
                    break
        checks.append(
            ("config: web search is enabled and managed (no fixed URL)",
             config_ok,
             json.dumps(saved.get("tools", {}).get("searxng", {})) if os.path.isfile(session.config_file()) else "no config")
        )

        # The app pre-warms the instance at launch.
        up = session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=30)
        checks.append(("app: the shell started after the wizard", up, session.text()[-300:]))

        state = None
        for _ in range(120):
            session.pump(0.5)
            if os.path.isfile(session.state_file()):
                with open(session.state_file()) as f:
                    state = json.load(f)
                if state.get("port"):
                    break
        checks.append(
            ("app: the sidecar recorded a running instance (state file)",
             bool(state and state.get("port")),
             json.dumps(state) if state else "no state file")
        )
        if state and state.get("port"):
            port = state["port"]
            status, body = http_get(f"http://127.0.0.1:{port}/healthz")
            checks.append(
                ("instance: /healthz answers OK",
                 status == 200 and body.strip() == "OK",
                 f"status={status} body={body[:120]!r}")
            )
            status, body = http_get(f"http://127.0.0.1:{port}/search?q=basher&format=json")
            results_ok = False
            if status == 200:
                try:
                    results_ok = isinstance(json.loads(body).get("results"), list)
                except ValueError:
                    results_ok = False
            checks.append(
                ("instance: the JSON search API answers with results",
                 results_ok,
                 f"status={status} body={body[:160]!r}")
            )

            # ---- The settings contract, audited on the LIVE instance the
            # agent talks to (DC-037): JSON, a curated engine set, bounded
            # latency, no autocomplete/metrics, and the plugin block left to
            # upstream (a partial `plugins:` block would replace it whole).
            settings_path = os.path.join(session.install_root(), "etc", "settings.yml")
            settings = ""
            if os.path.isfile(settings_path):
                with open(settings_path) as f:
                    settings = f.read()
            wanted = [
                ("json format", "    - json"),
                ("no autocomplete calls", 'autocomplete: ""'),
                ("no metrics endpoint", "enable_metrics: false"),
                ("an engine allow-list", "keep_only:"),
                ("bounded engine timeout", "request_timeout: 2.5"),
                ("bounded worst case", "max_request_timeout: 5.0"),
                ("no limiter", "limiter: false"),
                ("private bind", 'bind_address: "127.0.0.1"'),
                ("a secret is set", 'secret_key: "'),
            ]
            missing = [name for name, needle in wanted if needle not in settings]
            if "ultrasecretkey" in settings:
                missing.append("the secret is not upstream's placeholder")
            if "instead of merging it" not in settings:
                missing.append("the file is the current template")
            checks.append(
                ("settings: the managed instance runs Basher's tuned settings.yml",
                 not missing,
                 ("missing: " + ", ".join(missing)) if missing else "all present")
            )
            checks.append(
                ("settings: `plugins:` is never written (upstream's block is kept)",
                 not any(
                     line.startswith("plugins:") for line in settings.splitlines()
                 ),
                 settings[-200:])
            )

            # Which engines does a plain, category-less search actually query?
            status, body = http_get(f"http://127.0.0.1:{port}/config")
            configured = []
            if status == 200:
                try:
                    configured = [
                        e.get("name")
                        for e in json.loads(body).get("engines", [])
                        if "general" in (e.get("categories") or [])
                    ]
                except ValueError:
                    configured = []
            checks.append(
                ("engines: only curated general engines are configured",
                 bool(configured) and all(n in KEPT_GENERAL for n in configured),
                 f"/config general engines: {sorted(configured)}")
            )

            # A real search: how long it takes and who answered.
            start = time.time()
            status, body = http_get(
                f"http://127.0.0.1:{port}/search?q=rust+ownership+model&format=json",
                timeout=30,
            )
            elapsed = time.time() - start
            answered, unresponsive = [], []
            if status == 200:
                try:
                    data = json.loads(body)
                    for result in data.get("results", []):
                        for name in result.get("engines") or []:
                            if name not in answered:
                                answered.append(name)
                    unresponsive = [e[0] for e in (data.get("unresponsive_engines") or [])]
                except ValueError:
                    pass
            print(
                f"      live search: {elapsed:.1f}s, "
                f"answered={sorted(answered)}, unresponsive={sorted(unresponsive)}"
            )
            checks.append(
                ("latency: a real search answers well inside the tool's 30 s timeout",
                 status == 200 and elapsed < 15,
                 f"status={status} elapsed={elapsed:.1f}s")
            )

        # ---- Quit: the instance dies with Basher. ----
        session.send("\x11")
        try:
            code = session.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            session.proc.kill()
            code = None
        checks.append(("exit: Ctrl+Q exits with status 0", code == 0, f"exit code: {code}"))

        if port:
            deadline = time.time() + 15
            while time.time() < deadline:
                status, _ = http_get(f"http://127.0.0.1:{port}/healthz", timeout=2)
                if status is None:
                    break
                time.sleep(0.5)
            status, _ = http_get(f"http://127.0.0.1:{port}/healthz", timeout=2)
            checks.append(
                ("teardown: the instance stopped when Basher exited",
                 status is None,
                 f"port {port} still answering (status {status})")
            )
    finally:
        if session.proc.poll() is None:
            session.proc.kill()
        try:
            os.close(session.master)
        except OSError:
            pass

    install_root = os.path.join(root, "state", "basher", "searxng")
    size = 0
    for dirpath, _, filenames in os.walk(install_root):
        for name in filenames:
            try:
                size += os.path.getsize(os.path.join(dirpath, name))
            except OSError:
                pass
    print(f"      install footprint: {size / 1e6:.0f} MB in {install_root}", flush=True)
    if not keep_root:
        shutil.rmtree(root, ignore_errors=True)

    if not report(checks):
        sys.exit(1)
    print("\nREAL SearXNG SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
