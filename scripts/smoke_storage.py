#!/usr/bin/env python3
"""PTY smoke test for storage hygiene (task 030).

No LLM is involved: the config is pre-seeded (so the first-launch wizard
is skipped) with a *dead* LLM endpoint (`http://127.0.0.1:9`), so any
model fall-through dies with a local connection refusal.

Two scenarios share one session:

1. **Memory compaction at startup.** `journal/memory.jsonl` is seeded
   with 10 051 records — far past the 10 000-record threshold — where
   10 000 records are successive remembered commands under one phrase (a
   single live entry after last-record-wins), one healthy `pwd` entry,
   and one delete tombstone. Basher must compact the file on `load`
   (before the prompt) down to the live entries, dropping the tombstone,
   while `:memory` still lists both live phrases.

2. **Reference-aware snapshot budget.** The snapshots dir is seeded with
   one 4 KiB blob referenced by a fresh `commands.jsonl` record (the
   `:undo` path) plus five unreferenced 4 KiB blobs backdated by hours.
   `tools.journal.retention_bytes` is 1 KiB, so the referenced blob alone
   is over budget: every unreferenced blob must be evicted, the
   referenced one kept, and `:journal` must report the overage. A
   referenced restore must still work afterwards.

Protocol notes (learned the hard way, see smoke_memory.py):
- The splash plays out with NO keys: a key typed after the grace window
  skips the splash but its bytes are forwarded as shell type-ahead.
- Each typed character is followed by a master read so the PTY buffers
  do not fill and drop input.
"""
import datetime
import hashlib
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


PHRASE_REPEAT = "the repeating phrase"
PHRASE_PWD = "where am i"
PHRASE_GONE = "a forgotten phrase"
REPEAT_COUNT = 10_050  # plus 1 + 1 = 10 052 records > 10 000 threshold

BUDGET_BYTES = 1024
PRECIOUS = b"precious content\n" * 256  # 4096 bytes, exact restore payload
CHURN_BYTES = b"churn churn churn\n" * 200  # 3600 bytes each

all_data = bytearray()


def read_available(fd, duration):
    """Read whatever is available on fd for up to `duration` seconds."""
    data = b""
    deadline = time.time() + duration
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            data += chunk
            all_data.extend(chunk)
    return data


ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07")


def strip_ansi(text):
    return ANSI_RE.sub("", text)


def send(fd, text):
    os.write(fd, text.encode())


def type_slow(fd, text, settle=0.08):
    typed = b""
    for ch in text:
        send(fd, ch)
        typed += read_available(fd, settle)
    return typed


def wait_for(fd, marker, total=12.0, interval=0.8):
    buf = b""
    deadline = time.time() + total
    while time.time() < deadline:
        buf += read_available(fd, interval)
        if marker in strip_ansi(buf.decode("utf-8", errors="replace")):
            break
    return buf


def drive_until(fd, text, marker, total=20.0, interval=0.8):
    """Re-send `text` until `marker` appears (resilient to a keystroke
    landing while the app is briefly not ready)."""
    buf = b""
    start = time.time()
    while time.time() - start < total:
        send(fd, text)
        buf += read_available(fd, interval)
        if marker in strip_ansi(buf.decode("utf-8", errors="replace")):
            break
    return buf


def seed_config(config_home):
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    cfg = {
        "llm": {"base_url": "http://127.0.0.1:9", "api_key": "sk-dead"},
        "tools": {"journal": {"retention_bytes": BUDGET_BYTES}},
    }
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps(cfg))


def make_clean_shell(config_home):
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\n")
    wrapper = os.path.join(config_home, "clean.sh")
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


def seed_memory(config_home, home):
    """Seed > 10 000 records: many overwrites of one phrase, one live pair,
    and a tombstone that compaction must drop."""
    journal = os.path.join(config_home, "basher", "journal")
    os.makedirs(journal, exist_ok=True)
    now_ms = int(time.time() * 1000)
    path = os.path.join(journal, "memory.jsonl")
    with open(path, "w") as f:
        for i in range(REPEAT_COUNT):
            f.write(json.dumps({
                "kind": "remember",
                "phrase": PHRASE_REPEAT,
                "command": f"echo {i}",
                "cwd": home,
                "ts": now_ms - 7_200_000 + i,
                "last_used": now_ms - 7_200_000 + i,
            }) + "\n")
        f.write(json.dumps({
            "kind": "remember",
            "phrase": PHRASE_PWD,
            "command": "pwd",
            "cwd": home,
            "ts": now_ms - 3_600_000,
            "last_used": now_ms - 3_600_000,
        }) + "\n")
        f.write(json.dumps({
            "kind": "delete",
            "phrase": PHRASE_GONE,
            "ts": now_ms - 1_800_000,
        }) + "\n")
    return path


def blob_path(snapshots, digest):
    return os.path.join(snapshots, digest[:2], digest[2:])


def seed_snapshots(config_home, work):
    """One fresh referenced blob (restorable) + five old unreferenced ones.

    The referenced record is the only commands.jsonl line, so `:undo` has
    exactly one operation: recreate <work>/target.txt from its blob.
    """
    basher = os.path.join(config_home, "basher")
    snaps = os.path.join(basher, "snapshots")
    journal = os.path.join(basher, "journal")
    os.makedirs(snaps, exist_ok=True)
    os.makedirs(journal, exist_ok=True)

    precious_hash = hashlib.sha256(PRECIOUS).hexdigest()
    precious = blob_path(snaps, precious_hash)
    os.makedirs(os.path.dirname(precious), exist_ok=True)
    with open(precious, "wb") as f:
        f.write(PRECIOUS)
    ten_min_ago = time.time() - 600
    os.utime(precious, (ten_min_ago, ten_min_ago))

    churn = []
    for i in range(5):
        data = CHURN_BYTES + bytes([i]) * 96  # still unreferenced
        digest = hashlib.sha256(data).hexdigest()
        path = blob_path(snaps, digest)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        age = time.time() - (i + 1) * 3600  # each older than the previous
        os.utime(path, (age, age))
        churn.append(path)

    target = os.path.join(work, "target.txt")
    now = datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z")
    record = {
        "ts": now,
        "session": "smoke",
        "line": f"rm {target}",
        "author": "human",
        "tracked": [{"path": target, "hash": precious_hash}],
        "partial": False,
    }
    # The journal's retention parser reads `ts` by its exact compact
    # prefix (`{"ts":"`), so the seed must be machine-shaped: no spaces.
    with open(os.path.join(journal, "commands.jsonl"), "w") as f:
        f.write(json.dumps(record, separators=(",", ":")) + "\n")
    return precious, churn, target


def snake_files(root):
    out = []
    for dirpath, _dirnames, filenames in os.walk(root):
        for name in filenames:
            out.append(os.path.join(dirpath, name))
    return out


def main():
    config_home = tempfile.mkdtemp(prefix="basher-smoke-storage-")
    work = tempfile.mkdtemp(prefix="basher-smoke-storage-work-")
    home = os.path.expanduser("~")
    seed_config(config_home)
    memory_path = seed_memory(config_home, home)
    precious, churn, target = seed_snapshots(config_home, work)
    shell = make_clean_shell(config_home)

    env = dict(os.environ)
    env["SHELL"] = shell
    env["XDG_CONFIG_HOME"] = config_home

    master, slave = pty.openpty()
    import fcntl
    import struct
    import termios

    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0))
    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)
    _LIVE_PROCS.append(proc)

    # Splash with no keys, then the shell prompt.
    seen = read_available(master, 4.5)
    for _ in range(15):
        seen += read_available(master, 0.8)
        if b"PROMPT> " in seen:
            break

    # Startup compaction must already have happened by the time the app is
    # up (the short settle covers app init racing the shell's first prompt).
    time.sleep(1.0)
    startup_lines = [
        line for line in open(memory_path, encoding="utf-8") if line.strip()
    ]

    # `:journal` reports the snapshot overage (referenced blob > 1 KiB budget).
    journal_phase = drive_until(master, ":journal\r", "over budget")
    journal_text = strip_ansi(journal_phase.decode("utf-8", errors="replace"))

    # `:memory` still lists the compacted live entries. (Ratatui's diff
    # rendering drops unchanged cells, so whole rendered lines are not
    # guaranteed contiguous in the raw stream — assert the stable parts.)
    memory_phase = drive_until(master, ":memory\r", "memory (2)", total=12.0)
    memory_text = strip_ansi(memory_phase.decode("utf-8", errors="replace"))
    # BR-017: the listing overlay owns the keyboard — close it before `:undo`.
    send(master, "\x1b")
    read_available(master, 0.4)

    # `:undo` lists the rm operation, `r` restores the referenced blob.
    send(master, ":undo\r")
    list_phase = wait_for(master, "operation(s)")
    list_text = strip_ansi(list_phase.decode("utf-8", errors="replace"))
    restore_phase = type_slow(master, "r") + wait_for(master, "restored")
    restore_text = strip_ansi(restore_phase.decode("utf-8", errors="replace"))
    time.sleep(0.4)
    restored = open(target, "rb").read() if os.path.exists(target) else b""
    overage = len(PRECIOUS) - BUDGET_BYTES

    send(master, "exit 0\r")
    read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
    read_available(master, 0.5)
    os.close(master)

    try:
        os.makedirs("/tmp/opencode", exist_ok=True)
        with open("/tmp/opencode/storage_raw.bin", "wb") as f:
            f.write(all_data)
    except OSError:
        pass

    final_lines = [
        line for line in open(memory_path, encoding="utf-8") if line.strip()
    ]
    remaining_blobs = snake_files(os.path.join(config_home, "basher", "snapshots"))

    print("=== startup memory lines (first 6) ===")
    for line in startup_lines[:6]:
        print(line.rstrip()[:120])
    print("=== journal notice (last 500 chars) ===")
    print(journal_text[-500:])
    print("=== memory notice (last 500 chars) ===")
    print(memory_text[-500:])
    print("=== undo list (last 500 chars) ===")
    print(list_text[-500:])
    print("=== restore (last 400 chars) ===")
    print(restore_text[-400:])

    startup_blob = (
        json.loads(startup_lines[0]).get("phrase") if startup_lines else None
    )
    checks = {
        "compaction fired at startup (<= 4 lines)": len(startup_lines) <= 4,
        "compaction left exactly the live entries": startup_blob == PHRASE_REPEAT,
        "repeat phrase survived with its last command": any(
            json.loads(line).get("phrase") == PHRASE_REPEAT
            and json.loads(line).get("command") == f"echo {REPEAT_COUNT - 1}"
            for line in startup_lines
        ),
        "second live entry survived": any(
            json.loads(line).get("phrase") == PHRASE_PWD
            for line in startup_lines
        ),
        "tombstoned phrase dropped": all(
            PHRASE_GONE not in line for line in startup_lines
        ),
        ":memory reports the two live entries": "memory (2)" in memory_text,
        ":memory shows the repeat entry's last command": "echo 10049" in memory_text,
        ":memory shows the pwd entry": "pwd" in memory_text,
        ":journal reports the overage": "over budget — referenced by recent history" in journal_text,
        ":journal overage amount matches the referenced excess": (
            f"{overage / 1024:.1f} KiB over budget" in journal_text
        ),
        ":undo lists the rm operation": "operation(s)" in list_text,
        ":undo list names the target": "target.txt" in list_text,
        "restored bytes equal the referenced blob": restored == PRECIOUS,
        "memory file stayed compacted after the session": len(final_lines) == len(startup_lines),
        "unreferenced blobs pruned": not any(os.path.exists(p) for p in churn),
        "referenced blob kept": os.path.exists(precious),
        "snapshots dir holds only the referenced blob": (
            len(remaining_blobs) == 1 and remaining_blobs[0] == precious
        ),
    }

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    shutil.rmtree(config_home, ignore_errors=True)
    shutil.rmtree(work, ignore_errors=True)

    if not ok:
        print("\nSTORAGE SMOKE TEST FAILED")
        sys.exit(1)
    print("\nSTORAGE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
