#!/usr/bin/env python3
"""PTY smoke test for the NL→command memory (task 023).

No LLM is involved: a config file is pre-seeded (so the first-launch wizard
is skipped) and a phrase→command pair is pre-seeded into
<config_home>/basher/journal/memory.jsonl (the same isolation trick as the
unit tests' temp dirs). Typing the phrase must produce the remembered
command as ghost text *instantly* (no spinner, no model request — the
memory tier short-circuits before the debounce), Tab accepts it, and the
`:memory` / `:memory rm` built-ins list and delete the entry.

Protocol notes (learned the hard way):
- The splash plays out with NO keys: a key typed after the grace window
  skips the splash, but its bytes are forwarded to the shell as type-ahead
  (they would contaminate the first line).
- Each typed character is followed by a master read: an undrained PTY
  fills the kernel's line-discipline buffers and drops the excess input.
"""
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

PHRASE = "what is my current folder"
COMMAND = "pwd"

SPINNER_FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"


all_data = bytearray()
phase_marks = []


def mark_phase(name):
    phase_marks.append((name, len(all_data)))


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
    """Remove ANSI escape sequences (SGR codes land *between* the
    characters of a rendered line, so plain substring checks on the raw
    stream would miss the text)."""
    return ANSI_RE.sub("", text)


def send(fd, text):
    os.write(fd, text.encode())


def type_slow(fd, text, settle=0.08):
    """Type character by character, draining the master after each key.

    Each character is a keystroke the line watcher must mirror; the
    remembered ghost can already appear mid-phrase (the fuzzy tier hits
    on a growing prefix), so the drained bytes are returned for
    inspection. The per-key drain keeps the PTY buffers from filling up
    and dropping input.
    """
    typed = b""
    for ch in text:
        send(fd, ch)
        typed += read_available(fd, settle)
    return typed


def drive_until(fd, text, marker, total=20.0, interval=0.8):
    """Re-send `text` every `interval` until `marker` appears in the stream.

    Resending makes the test resilient to a keystroke landing while the
    shell is briefly not ready (the same trick as smoke_test.py). Returns
    the accumulated raw bytes.
    """
    buf = b""
    start = time.time()
    while time.time() - start < total:
        send(fd, text)
        buf += read_available(fd, interval)
        if marker in strip_ansi(buf.decode("utf-8", errors="replace")):
            break
    return buf


def seed_config(config_home):
    """A minimal config (all defaults): skips the first-launch wizard and
    leaves the LLM mode at `openai_compatible`, so the ghost pipeline —
    and with it the memory tier — is armed."""
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write("{}")


def make_clean_shell(config_home):
    """A wrapper shell: `bash --norc --noprofile --rcfile <rc>` with a
    fixed `PROMPT> ` prompt. The user's real .bashrc would print a
    paginated MOTD in the small test terminal (the pager swallows the
    test's keystrokes) and override the prompt, so both are excluded.

    Basher appends its own `-i -l` to `$SHELL`; the `-l` would make the
    shell a *login* shell, and login shells ignore `--rcfile` (they read
    the profile files instead) — so the wrapper drops the appended args
    and always starts an interactive non-login shell."""
    rc = os.path.join(config_home, "clean.rc")
    with open(rc, "w") as f:
        f.write("PS1='PROMPT> '\n")
    wrapper = os.path.join(config_home, "clean.sh")
    # NB: no `--norc` here — it suppresses `--rcfile` (bash reads neither
    # rc file then); `--rcfile` alone already excludes every other
    # startup file.
    with open(wrapper, "w") as f:
        f.write(f"#!/bin/bash\nexec bash --noprofile --rcfile {rc} -i\n")
    os.chmod(wrapper, 0o755)
    return wrapper


def seed_memory(config_home):
    """Write one remembered pair into <config_home>/basher/journal/."""
    journal = os.path.join(config_home, "basher", "journal")
    os.makedirs(journal, exist_ok=True)
    now_ms = int(time.time() * 1000)
    record = {
        "kind": "remember",
        "phrase": PHRASE,
        "command": COMMAND,
        "cwd": os.path.expanduser("~/dev/nl-memory"),
        "ts": now_ms - 3_600_000,
        "last_used": now_ms - 3_600_000,
    }
    with open(os.path.join(journal, "memory.jsonl"), "w") as f:
        f.write(json.dumps(record) + "\n")


def main():
    config_home = tempfile.mkdtemp(prefix="basher-smoke-memory-")
    seed_config(config_home)
    seed_memory(config_home)
    shell = make_clean_shell(config_home)
    home = os.path.expanduser("~")

    env = dict(os.environ)
    env["SHELL"] = shell
    env["XDG_CONFIG_HOME"] = config_home

    master, slave = pty.openpty()
    import fcntl
    import struct
    import termios

    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))

    proc = subprocess.Popen(
        [BIN, "--splash"],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
    )
    os.close(slave)

    # 1) Let the splash play out (3.5 s) with no keys (a skip key would be
    #    forwarded to the shell as type-ahead), then wait for the shell's
    #    first prompt.
    seen = read_available(master, 4.5)
    for _ in range(15):
        seen += read_available(master, 0.8)
        if b"PROMPT> " in seen:
            break

    # 2) Type the phrase: the remembered command must ghost instantly —
    #    no spinner, no model request (the memory tier hits before the
    #    debounce even starts). The ghost can appear mid-phrase (the
    #    fuzzy tier matches a growing prefix), so the bytes drained while
    #    typing are part of the ghost window.
    mark_phase("typing")
    typed = type_slow(master, PHRASE)
    ghost_phase = typed + read_available(master, 2.5)
    ghost_text = strip_ansi(ghost_phase.decode("utf-8", errors="replace"))

    # 3) Tab accepts the ghost, Enter runs it: `pwd` prints the shell's
    #    starting directory ($HOME — Basher's PTY spawn starts there).
    mark_phase("accept")
    send(master, "\t")
    read_available(master, 0.6)
    send(master, "\r")
    ran = read_available(master, 2.0)
    ran_text = strip_ansi(ran.decode("utf-8", errors="replace"))

    # 4) `:memory` lists the entry (the re-accepted pair stays a single
    #    entry — the acceptance refreshed last_used, not a duplicate).
    mark_phase("listing")
    listing = drive_until(master, ":memory\r", "what is my current folder")
    listing_text = strip_ansi(listing.decode("utf-8", errors="replace"))

    # 5) `:memory rm 1` deletes it … (markers are single words: ratatui
    # diff-renders the notice line, so only the *changed* cells of a
    # replaced notice are re-emitted — "memory: " shared with the
    # previous notice never re-appears in the raw stream)
    mark_phase("removed")
    removed = drive_until(master, ":memory rm 1\r", "removed")
    removed_text = strip_ansi(removed.decode("utf-8", errors="replace"))
    # … 6) a second `:memory` shows it gone.
    mark_phase("gone")
    gone = drive_until(master, ":memory\r", "empty")
    gone_text = strip_ansi(gone.decode("utf-8", errors="replace"))

    # 7) Exit the shell with status 0, then quit Basher.
    send(master, "exit 0\r")
    read_available(master, 1.0)
    send(master, "\x11")  # Ctrl+Q quits Basher
    time.sleep(0.5)

    proc.wait(timeout=10)
    read_available(master, 0.5)
    os.close(master)

    with open("/tmp/opencode/memory_raw.bin", "wb") as f:
        f.write(all_data)

    print("=== phase offsets ===")
    for name, off in phase_marks:
        print(f"{name}: {off}")
    for word in ("· remembered", "removed", "empty"):
        print(word, "->", [m.start() for m in re.finditer(re.escape(word), all_data.decode("utf-8", "replace"))])
    shutil.rmtree(config_home, ignore_errors=True)

    print("=== ghost phase (last 600 chars) ===\n" + ghost_text[-600:] + "\n")
    print("=== run phase (last 400 chars) ===\n" + ran_text[-400:] + "\n")
    print("=== listing (last 400 chars) ===\n" + listing_text[-400:] + "\n")
    print("=== remove (last 400 chars) ===\n" + removed_text[-400:] + "\n")
    print("=== gone (last 400 chars) ===\n" + gone_text[-400:] + "\n")

    checks = {
        "ghost shows the remembered command": COMMAND in ghost_text,
        "ghost is tagged '· remembered'": "· remembered" in ghost_text,
        "no spinner in the ghost phase (no model call)": not any(
            frame in ghost_text for frame in SPINNER_FRAMES
        ),
        "pwd ran (shell's starting dir printed)": home in ran_text,
        "listing shows the entry": "what is my current folder → pwd" in listing_text,
        "listing shows the delete hint": "memory rm" in listing_text,
        "rm removed the entry": "removed" in removed_text,
        "second listing is empty": "empty" in gone_text,
    }

    ok = True
    for name, passed in checks.items():
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        ok = ok and passed

    print(f"\nexit code: {proc.returncode}")
    if proc.returncode != 0:
        ok = False

    if not ok:
        print("\nMEMORY SMOKE TEST FAILED")
        sys.exit(1)
    print("\nMEMORY SMOKE TEST PASSED")


if __name__ == "__main__":
    main()
