#!/usr/bin/env python3
"""PTY smoke test for the memory drift guard (task 028).

No LLM is involved: a config file is pre-seeded (so the first-launch
wizard is skipped) with a *dead* LLM endpoint (`http://127.0.0.1:9`) so
any model fall-through fails locally with a connection refusal — zero
real LLM calls. Two phrase→command pairs are pre-seeded into
<config_home>/basher/journal/memory.jsonl, both with cwd = the directory
Basher is launched from (Basher's PTY spawn starts the shell in its own
working directory; `tools.memory.same_cwd_only` defaults to true, so a
cross-cwd seed would never fire):

1. A STALE pair: the command references /tmp/afolder-XXXX which the
   driver creates and then deletes. Typing its phrase must NOT produce an
   instant remembered ghost (all embedded paths missing → miss → the
   model path is tried and dies on the dead endpoint).
2. A HEALTHY pair: `ls -d <tempdir>/basher-smoke-*` (a glob over the run's
   own temp dir — nothing to probe, cwd-only validation → `Fresh`).
   Typing its phrase must produce the remembered command as ghost text
   instantly, tagged `· remembered`, with no spinner (no model call).
   Tab accepts it and the command runs.

`:memory` lists both entries, with exactly one `⚠ stale?` mark on the
stale pair. The terminal is 160 columns so the two-entry listing line is
not truncated by the notice bar.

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
import secrets
import shutil
import subprocess
import sys
import tempfile
import time

import pyte

BIN = os.path.join(os.path.dirname(__file__), "..", "target", "release", "basher")


_LIVE_PROCS = []

# The reconstructed screen (BR-017): ratatui diff-renders, so the raw byte
# stream is not a faithful line-by-line view of an overlay drawn over existing
# grid content. pyte gives the real terminal state, spaces and all.
SCREEN = pyte.Screen(160, 40)
STREAM = pyte.ByteStream(SCREEN)


def screen_text():
    return "\n".join(SCREEN.display[i].rstrip() for i in range(SCREEN.lines))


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


PHRASE_STALE = "open the afolder report"
PHRASE_HEALTHY = "list the tmp files"
# A glob, not a fixed path: the run's own XDG_CONFIG_HOME temp dir is
# what the glob matches, and the output is short (a full `ls /tmp` would
# scroll past the 40-row screen, and ratatui only diff-renders the final
# screen state). The glob is unexpandable for the tokenizer, so the pair
# carries no embedded absolute path to probe (cwd probe only) — still
# `Fresh`. The temp root is created under /tmp (not TMPDIR, which on macOS
# is the long /var/folders/... path) so the `:memory` line fits.
CMD_HEALTHY = "ls -d /tmp/basher-smoke-*"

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
            STREAM.feed(chunk)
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

    The per-key drain keeps the PTY buffers from filling up and dropping
    input. The remembered ghost appears ~350 ms after the last keystroke
    (post-debounce), so the drain after typing is where it lands.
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
    """A minimal config that skips the first-launch wizard and points the
    LLM at a dead endpoint: a model fall-through (the stale pair's miss)
    dies with a local connection refusal — no real LLM call is possible."""
    basher = os.path.join(config_home, "basher")
    os.makedirs(basher, exist_ok=True)
    with open(os.path.join(basher, "config.json"), "w") as f:
        f.write(json.dumps({"llm": {"base_url": "http://127.0.0.1:9",
                                    "api_key": "sk-dead"}}))


def make_clean_shell(config_home):
    """A wrapper shell: `bash --noprofile --rcfile <rc>` with a fixed
    `PROMPT> ` prompt. The user's real .bashrc would print a paginated
    MOTD in the small test terminal (the pager swallows the test's
    keystrokes) and override the prompt, so both are excluded.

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


def seed_memory(config_home, afolder, home):
    """Write the two remembered pairs into <config_home>/basher/journal/.

    Both carry cwd = the directory Basher is launched from (the shell's
    starting directory — under same_cwd_only a cross-cwd seed would never
    fire). The stale pair's target directory is created by the caller and
    deleted before the app starts."""
    journal = os.path.join(config_home, "basher", "journal")
    os.makedirs(journal, exist_ok=True)
    now_ms = int(time.time() * 1000)
    records = [
        {
            "kind": "remember",
            "phrase": PHRASE_STALE,
            "command": f"ls {afolder}",
            "cwd": home,
            "ts": now_ms - 3_600_000,
            "last_used": now_ms - 3_600_000,
        },
        {
            "kind": "remember",
            "phrase": PHRASE_HEALTHY,
            "command": CMD_HEALTHY,
            "cwd": home,
            "ts": now_ms - 1_800_000,
            "last_used": now_ms - 1_800_000,
        },
    ]
    with open(os.path.join(journal, "memory.jsonl"), "w") as f:
        for record in records:
            f.write(json.dumps(record) + "\n")


def main():
    # Keep the temp root short (/tmp, not macOS's long /var/folders TMPDIR):
    # the seeded command embeds it and the `:memory` listing is one line.
    config_home = tempfile.mkdtemp(prefix="basher-smoke-memory-", dir="/tmp")
    # The shell starts in the directory Basher is launched from: this
    # process's cwd (Popen inherits it), which is what the seeded pairs must
    # carry for the same-cwd memory scope to match.
    home = os.getcwd()
    afolder = os.path.join("/tmp", "afolder-" + secrets.token_hex(4))
    os.makedirs(afolder)
    seed_config(config_home)
    seed_memory(config_home, afolder, home)
    os.rmdir(afolder)  # the stale pair's target is now gone
    shell = make_clean_shell(config_home)

    env = dict(os.environ)
    env["SHELL"] = shell
    env["XDG_CONFIG_HOME"] = config_home

    master, slave = pty.openpty()
    import fcntl
    import struct
    import termios

    # 160 columns: the two-entry `:memory` listing line must not be
    # truncated by the notice bar.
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

    # 1) Let the splash play out (3.5 s) with no keys (a skip key would be
    #    forwarded to the shell as type-ahead), then wait for the shell's
    #    first prompt.
    seen = read_available(master, 4.5)
    for _ in range(15):
        seen += read_available(master, 0.8)
        if b"PROMPT> " in seen:
            break

    # 2) Type the STALE phrase: the remembered pair must NOT ghost (all
    #    embedded paths missing → miss). The model fall-through is tried
    #    and dies on the dead endpoint (a spinner may flash — that is the
    #    model path, not the memory tier; no real LLM call happens).
    mark_phase("stale-typing")
    typed_stale = type_slow(master, PHRASE_STALE)
    stale_phase = typed_stale + read_available(master, 3.0)
    stale_text = strip_ansi(stale_phase.decode("utf-8", errors="replace"))
    # Clear the line (backspaces) so the next phrase starts clean.
    send(master, "\x7f" * (len(PHRASE_STALE) + 2))
    read_available(master, 0.6)

    # 3) Type the HEALTHY phrase: the remembered command must ghost
    #    instantly, tagged `· remembered`, with no spinner (no model call).
    mark_phase("healthy-typing")
    typed_healthy = type_slow(master, PHRASE_HEALTHY)
    ghost_phase = typed_healthy + read_available(master, 2.5)
    ghost_text = strip_ansi(ghost_phase.decode("utf-8", errors="replace"))

    # 4) Tab accepts the ghost, Enter runs it: the glob expands to this
    #    run's own XDG_CONFIG_HOME temp dir (basher-smoke-memory-XXXX
    #    under /tmp).
    mark_phase("accept")
    send(master, "\t")
    read_available(master, 0.6)
    send(master, "\r")
    ran = read_available(master, 2.0)
    ran_text = strip_ansi(ran.decode("utf-8", errors="replace"))

    # 5) `:memory` lists both entries; the stale pair carries the
    #    `⚠ stale?` mark, the healthy one does not.
    mark_phase("listing")
    listing = drive_until(master, ":memory\r", "afolder")
    # BR-017: the listing is a scrollable overlay, reconstructed from the
    # screen (not the diff-rendered raw stream) so a spaced line reads whole.
    listing_text = screen_text()
    # BR-017: the listing is a scrollable overlay that owns the keyboard —
    # close it before the shell lines below, or `exit 0` is swallowed.
    send(master, "\x1b")
    read_available(master, 0.5)

    # 6) Exit the shell with status 0, then quit Basher.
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
    for word in ("· remembered", "⚠ stale?"):
        print(word, "->", [m.start() for m in re.finditer(re.escape(word), all_data.decode("utf-8", "replace"))])
    shutil.rmtree(config_home, ignore_errors=True)

    print("=== stale phase (last 600 chars) ===\n" + stale_text[-600:] + "\n")
    print("=== ghost phase (last 600 chars) ===\n" + ghost_text[-600:] + "\n")
    print("=== run phase (last 400 chars) ===\n" + ran_text[-400:] + "\n")
    print("=== listing (last 600 chars) ===\n" + listing_text[-600:] + "\n")

    stale_command = f"ls {afolder}"
    checks = {
        "stale pair: no remembered ghost": "· remembered" not in stale_text,
        "stale pair: no ghost command text": stale_command not in stale_text,
        "healthy pair: ghost shows the remembered command": CMD_HEALTHY in ghost_text,
        "healthy pair: ghost is tagged '· remembered'": "· remembered" in ghost_text,
        "healthy pair: no '⚠ stale?' on the healthy ghost": "⚠ stale?" not in ghost_text,
        "healthy pair: no spinner (no model call)": not any(
            frame in ghost_text for frame in SPINNER_FRAMES
        ),
        "command ran (run's own temp dir listed)": "basher-smoke-memory-" in ran_text,
        "listing shows the stale pair": "open the afolder report" in listing_text,
        "listing shows the healthy pair": "list the tmp files" in listing_text,
        "listing shows the delete hint": "memory rm" in listing_text,
        "listing has exactly one stale mark": listing_text.count("⚠ stale?") == 1,
        "stale mark sits on the stale pair's segment": (
            "⚠ stale?" in listing_text
            and "open the afolder report" in listing_text
            and listing_text.find("⚠ stale?") > listing_text.find("open the afolder report")
            and listing_text.find("⚠ stale?") < listing_text.find("(:memory rm")
        ),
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
    try:
        main()
    finally:
        # No smoke run may leak a basher instance: an exception above (a
        # `proc.wait` timeout is the classic) must still reap the child.
        reap_children()
