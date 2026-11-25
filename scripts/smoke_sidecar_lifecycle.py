#!/usr/bin/env python3
"""PTY E2E for the sidecar's parent-death lifecycle (BR-027).

The owner's report: "Basher constantly leaves processes behind even when I do
not have Basher open anywhere." The Open Terminal sidecar — a `uvx` wrapper
plus the Python grandchild that holds the port — outlived its Basher and piled
up (23 of them, `ppid 1`, days old). This harness proves the fix end to end,
against the real pinned service:

  1. A session with the tools on (the default) brings the sidecar up.
  2. `SIGKILL` the Basher — the case no shutdown hook can catch — and the
     detached guard reaps the whole process group: no `open-terminal` process
     of this session's world survives, and the port stops answering.
  3. A planted registry entry whose owning Basher is gone is swept on the next
     start: the stand-in process is killed and the registry is pruned.

Stub LLM only: no model calls. The pinned service is installed or reused in the
session's isolated data dir (network on the very first run, the uv cache
afterwards).
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402

# No model is needed: the sidecar pre-warms whenever the tools are enabled and
# the AI is on, whether or not the endpoint answers.
LLM = {
    "mode": "openai_compatible",
    "base_url": "http://127.0.0.1:9/v1",
    "api_key": "sk-stub",
}
PIN = "open-terminal@0.16.1"
PLANTED_KEY = "deadbeefcafe"


def paths_for(root):
    return {
        "state": os.path.join(root, "config", "basher", "open-terminal.json"),
        "registry": os.path.join(root, "config", "basher", "sidecars.json"),
        "uv": os.path.join(root, "data", "basher", "uv"),
    }


def alive(pid):
    # A zombie still answers signal 0, so reap our own children first: a
    # `waitpid` that returns the pid means it has exited.
    try:
        done, _ = os.waitpid(pid, os.WNOHANG)
        if done == pid:
            return False
    except ChildProcessError:
        pass
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def health(port, timeout=0.5):
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=timeout) as resp:
            return resp.status == 200
    except Exception:
        return False


def sidecar_pids(key):
    """Pids of the sidecar tree: the `uvx` wrapper and its Python grandchild.

    Both carry the random API key we generated (the wrapper as
    `--api-key <key>`, the Python child likewise), so the key identifies the
    tree without matching any other `open-terminal` a developer may run.
    """
    return [pid for pid, _, command in ps_triples() if "open-terminal" in command and key in command]


def ps_triples():
    """`(pid, ppid, command)` for every process, from `ps`."""
    listing = subprocess.run(
        ["ps", "-Ao", "pid=,ppid=,command="], capture_output=True, text=True, check=False
    ).stdout
    for line in listing.splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3 and fields[0].isdigit() and fields[1].isdigit():
            yield int(fields[0]), int(fields[1]), fields[2]


def plant_reparented(uv_dir, key):
    """A process that runs from our uv dir and names the pinned package, then
    is orphaned to `ppid 1` — the shape of a leak from an older build that
    never wrote a registry entry (`sweep_orphan_processes`'s target)."""
    subprocess.run(
        ["sh", "-c", f"nohup sh -c 'sleep 300 & wait' {uv_dir} {PIN} {key} >/dev/null 2>&1 &"],
        check=False,
    )
    deadline = time.time() + 5
    while time.time() < deadline:
        for pid, ppid, command in ps_triples():
            if ppid == 1 and uv_dir in command and PIN in command and key in command:
                return pid
        time.sleep(0.2)
    return None


def wait_for_state(paths, timeout=240):
    """The state file, once the recorded instance answers `/health`."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if os.path.isfile(paths["state"]):
            try:
                with open(paths["state"]) as fh:
                    state = json.load(fh)
                if health(state["port"]):
                    return state
            except (OSError, ValueError, KeyError):
                pass
        time.sleep(0.5)
    return None


def wait_gone(pids, timeout=25):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not any(alive(pid) for pid in pids):
            return True
        time.sleep(0.3)
    return not any(alive(pid) for pid in pids)


def report(checks):
    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    return 0 if ok else 1


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-sidecar-lifecycle-")
    planted = None
    reparented = None
    session = None
    session2 = None
    try:
        paths = paths_for(root)
        session = Session(root, 100, 32, LLM)
        state = wait_for_state(paths)
        checks.append(
            (
                "the sidecar comes up (state file + /health)",
                state is not None,
                f"no healthy instance; state file: {paths['state']}",
            )
        )
        if state is None:
            return report(checks)

        pids = sidecar_pids(state["api_key"])
        checks.append(
            ("the sidecar tree is running (wrapper + python)", len(pids) >= 2, f"pids: {pids}")
        )

        # ---- the decisive hard kill: SIGKILL, no teardown hook can catch it ----
        session.proc.kill()
        session.proc.wait(timeout=10)
        gone = wait_gone(pids, timeout=25)
        checks.append(
            (
                "a SIGKILLed Basher leaves no open-terminal process",
                gone,
                f"still alive: {[pid for pid in pids if alive(pid)]}",
            )
        )
        checks.append(
            (
                "the sidecar's port stops answering after the kill",
                not health(state["port"], timeout=1.0),
                f"port {state['port']} still healthy",
            )
        )

        # ---- the sweep: an orphan whose owning Basher is gone ----
        # A grouped stand-in whose argv carries the pinned package and the
        # recorded key — the ownership proof the sweep checks.
        planted = subprocess.Popen(
            ["sh", "-c", "sleep 300 & wait", PIN, PLANTED_KEY],
            start_new_session=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        dead_owner = subprocess.Popen(["true"])
        dead_owner.wait()
        with open(paths["registry"], "w") as fh:
            json.dump(
                [
                    {
                        "owner_pid": dead_owner.pid,
                        "pid": planted.pid,
                        "port": 1,
                        "api_key": PLANTED_KEY,
                        "started_at": "now",
                    }
                ],
                fh,
            )
        time.sleep(0.5)
        checks.append(
            ("the planted orphan is running before the sweep", alive(planted.pid), "not up")
        )

        # An "old version" leak: no registry entry, but a reparented process
        # from our own data dir naming the pinned package.
        reparented = plant_reparented(paths["uv"], PLANTED_KEY)
        checks.append(
            (
                "a reparented (old-version) leak from our data dir is planted",
                reparented is not None,
                f"pid {reparented} is not ppid 1 in our data dir",
            )
        )

        session2 = Session(root, 100, 32, LLM)
        swept = wait_gone([planted.pid], timeout=60)
        checks.append(
            (
                "the next start sweeps the planted registry orphan",
                swept,
                f"pid {planted.pid} alive",
            )
        )
        checks.append(
            (
                "the next start sweeps the reparented (old-version) orphan",
                reparented is None or wait_gone([reparented], timeout=60),
                f"pid {reparented} alive",
            )
        )
        try:
            with open(paths["registry"]) as fh:
                registry = json.load(fh)
        except (OSError, ValueError):
            registry = []
        checks.append(
            (
                "the registry is pruned of the dead entry",
                all(entry.get("pid") != planted.pid for entry in registry),
                f"registry: {registry}",
            )
        )
    finally:
        for current in (session2, session):
            if current is not None:
                try:
                    current.quit()
                except OSError:
                    pass
        if planted is not None and alive(planted.pid):
            try:
                os.killpg(planted.pid, signal.SIGTERM)
            except OSError:
                pass
        if reparented is not None and alive(reparented):
            try:
                os.kill(reparented, signal.SIGKILL)
            except OSError:
                pass
        shutil.rmtree(root, ignore_errors=True)

    return report(checks)


if __name__ == "__main__":
    try:
        sys.exit(main())
    finally:
        reap_children()
