#!/usr/bin/env python3
"""PTY E2E for AUTO / go mode and explicit trust (task 109, DC-096).

A stub OpenAI-compatible server stands in for the LLM and answers with
`run_command` tool calls, one scripted step per request. One session, five
phases, each fully settled before the next begins:

  1. A turn asks for a `sudo` command. `a` is *refused* — and the notice names
     the two real escapes (`A` for this command, `:go` for the session) instead
     of dead-ending. The prompt stays up.
  2. `A` trusts that exact command for the session: the step runs, tagged
     `⚙ auto-approved`, and the notice says what was trusted and for how long.
  3. `:go` asks first (one sentence of what AUTO means, `[y/N]`), and `y`
     enables it: the strip carries the warning-coloured `AUTO` segment and the
     next two destructive steps run with **no** approval prompt at all. The
     turn ends announcing what ran on its own, `:trust` tells the whole truth,
     and the journal records `go` as those commands' origin.
  4. `:go off` restores the prompt: the next destructive command asks again.
  5. Back under AUTO (the repeat `:go` is the confirmation), a hard-deny
     command (`rm -rf /`) is still refused — with no prompt, because nobody is
     watching to answer one.

The commands the stub asks for are deliberately harmless when they actually
run (`sudo -n true` fails fast without a password; the `rm` targets are
nonexistent temp paths): this harness proves the *gate*, never a real install.

Every line typed at the prompt is sent only once the previous turn has ended
and the lane is empty — a pending approval owns `y`/`n`/`d`/`a`, so prose
typed under one would be eaten key by key (that is DC-095's rule, not a bug).

Stub LLM only: no real model calls.
"""
import json
import os
import re
import shutil
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402
from smoke_human_lane import LaneStub  # noqa: E402

# The commands the stub asks for, written once so the phases cannot drift.
DANGEROUS = "sudo -n true"
AUTO_ONE = "rm -rf /tmp/basher-go-smoke-a"
# A different sudo command from phase 2's: AUTO must be what runs it, not the
# explicit trust that phase 2 stored.
AUTO_TWO = "sudo -n true --version"
OFF_ONE = "rm -rf /tmp/basher-go-smoke-b"
HARD_DENY = "rm -rf /"

# What the stub answers, in request order: one step per round.
SCRIPT = [
    # Phase 1-2: the sudo command, refused with `a`, trusted with `A`.
    ("tool", "run_command", {"command": DANGEROUS}, "c1"),
    ("text", "ONE-DONE"),
    # Phase 3: two destructive steps under AUTO — no prompts.
    ("tool", "run_command", {"command": AUTO_ONE}, "c2"),
    ("tool", "run_command", {"command": AUTO_TWO}, "c3"),
    ("text", "TWO-DONE"),
    # Phase 4: after `:go off`, one destructive step that must ask again.
    ("tool", "run_command", {"command": OFF_ONE}, "c4"),
    ("text", "THREE-DONE"),
    # Phase 5: back under AUTO, the hard-deny command.
    ("tool", "run_command", {"command": HARD_DENY}, "c5"),
    ("text", "FOUR-DONE"),
]

# The prompts the *user* sends. The first word must not be a known command:
# `install …` and `free …` are coreutils, so the router would hand them to the
# shell (DC-044/DC-080) and no turn would start.
APPROVAL = "allow? [y/N/d/a]"
AUTO_BANNER = "AUTO: runs without asking"
REFUSAL_A = "dangerous commands can't be trusted with `a`"
REFUSAL_ESCAPES = "press `A` to allow this exact command"
REFUSAL_GO = "`:go` to let the session run on its own"
GO_CONFIRM = "AUTO: the assistant runs its commands with no prompt"
EXPLICIT_NOTICE = "explicit trust:"
AUTO_ON = "AUTO on:"
AUTO_OFF = "AUTO off"
TURN_END_AUTO = "commands on its own — AUTO still on"


def stream_text(session):
    """Everything Basher has written, with the CSI escapes stripped.

    Notices live for a few seconds and are drawn with a cursor jump between
    words, so they are read here rather than off the settled screen.
    """
    raw = bytes(session.raw).decode("utf-8", "replace")
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", raw)


def settle(session, timeout=90):
    """Wait until no turn is running and no gate is up.

    The strip's live-turn segment is the honest signal: it is gone exactly
    when the turn has committed and the shell prompt is back.
    """
    return session.wait_for(
        lambda s: "assistant:" not in s.text()
        and APPROVAL not in s.text()
        and "▌ you:" not in s.text(),
        timeout=timeout,
    )


def journal_records(session_root):
    """The (author, line) of every journal record written in this session."""
    path = os.path.join(session_root, "config", "basher", "journal", "commands.jsonl")
    if not os.path.isfile(path):
        return None
    out = []
    with open(path) as handle:
        for raw in handle:
            raw = raw.strip()
            if not raw:
                continue
            try:
                record = json.loads(raw)
            except ValueError:
                continue
            out.append((record.get("author"), record.get("line")))
    return out


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-go-")
    session_root = os.path.join(root, "p")
    stub = LaneStub(SCRIPT)
    session = Session(
        session_root,
        140,
        45,
        {
            "mode": "openai_compatible",
            "base_url": stub.base_url(),
            "api_key": "sk-stub",
            "model": "stub",
            "context_size": 50_000,
        },
    )
    try:
        session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=20)

        # ---- 1. A destructive command asks; `a` is refused with both escapes. ----
        session.send("please install the toolchain\r")
        asked = session.wait_for(
            lambda s: APPROVAL in s.text() and DANGEROUS in s.text(), timeout=60
        )
        checks.append(
            (
                "1: a `sudo` command raises the approval prompt",
                asked,
                session.text()[-600:],
            )
        )
        session.send("a")
        session.pump(1.5)
        stream = stream_text(session)
        checks.append(
            (
                "1: `a` is refused and names `A` for this command",
                REFUSAL_A in stream and REFUSAL_ESCAPES in stream,
                stream[-500:],
            )
        )
        checks.append(
            (
                "1: `a`'s refusal names `:go` for the session",
                REFUSAL_GO in stream,
                stream[-500:],
            )
        )
        checks.append(
            (
                "1: the prompt stays up after the refusal (no dead end, no allow)",
                APPROVAL in session.text(),
                session.text()[-500:],
            )
        )

        # ---- 2. `A` trusts the exact command for this session. ----
        session.send("A")
        allowed = session.wait_for(
            lambda s: f"✓ ran: {DANGEROUS}" in s.text(), timeout=90
        )
        # The notice is a full row of the settled screen: the raw byte stream
        # cannot be used for it, because the renderer only rewrites the cells
        # that differ from the notice it replaces.
        noticed = session.wait_for(
            lambda s: EXPLICIT_NOTICE in s.text()
            and DANGEROUS in s.text()
            and "this session only" in s.text(),
            timeout=10,
        )
        checks.append(
            (
                "2: `A` allows the exact command (it runs)",
                allowed,
                session.text()[-600:],
            )
        )
        checks.append(
            (
                "2: the notice names the command and the session scope",
                noticed,
                session.text()[-600:],
            )
        )
        checks.append(
            (
                "2: the step keeps the head's auto mark",
                f"✓ ran: {DANGEROUS} ⚙ auto-approved" in session.text(),
                session.text()[-600:],
            )
        )
        checks.append(
            (
                "2: the turn finishes",
                session.wait_for(lambda s: "ONE-DONE" in s.text(), timeout=60)
                and settle(session),
                session.text()[-400:],
            )
        )

        # ---- 3. `:go` asks, `y` confirms, AUTO runs two steps unattended. ----
        session.send(":go\r")
        asked = session.wait_for(
            lambda s: GO_CONFIRM in s.text() and "[y/N]" in s.text(), timeout=10
        )
        checks.append(
            (
                "3: `:go` explains what AUTO means and waits for a key",
                asked,
                session.text()[-600:],
            )
        )
        session.send("y")
        enabled = session.wait_for(lambda s: AUTO_ON in stream_text(s), timeout=10)
        session.pump(1.0)
        checks.append(
            (
                "3: `y` enables AUTO (the notice says so)",
                enabled,
                stream_text(session)[-400:],
            )
        )
        checks.append(
            (
                "3: the strip carries the AUTO segment",
                AUTO_BANNER in session.text(),
                session.text()[-500:],
            )
        )

        session.send("clean up the build directory\r")
        ran_two = session.wait_for(
            lambda s: f"ran: {AUTO_ONE}" in s.text() and f"ran: {AUTO_TWO}" in s.text(),
            timeout=120,
        )
        checks.append(
            (
                "3: two destructive steps ran under AUTO",
                ran_two,
                session.text()[-800:],
            )
        )
        checks.append(
            (
                "3: no approval prompt was raised while AUTO was on",
                APPROVAL not in session.text(),
                session.text()[-800:],
            )
        )
        checks.append(
            (
                "3: the turn ends announcing what ran on its own",
                session.wait_for(
                    lambda s: TURN_END_AUTO in s.text(), timeout=10
                ),
                session.text()[-600:],
            )
        )
        checks.append(
            (
                "3: the turn finishes",
                session.wait_for(lambda s: "TWO-DONE" in s.text(), timeout=90)
                and settle(session),
                session.text()[-400:],
            )
        )

        # `:trust` tells the whole truth (requirement 8).
        session.send(":trust\r")
        session.pump(1.5)
        stream = stream_text(session)
        checks.append(
            (
                "3: `:trust` names the policy, AUTO, and the explicit command",
                "policy:" in stream
                and "AUTO on" in stream
                and f"{DANGEROUS} (explicit)" in stream,
                stream[-600:],
            )
        )

        # ---- 4. `:go off` restores the prompt. ----
        session.send(":go off\r")
        session.pump(1.5)
        stream = stream_text(session)
        checks.append(("4: `:go off` says AUTO is off", AUTO_OFF in stream, stream[-400:]))
        checks.append(
            (
                "4: the AUTO segment is gone from the strip",
                AUTO_BANNER not in session.text(),
                session.text()[-500:],
            )
        )
        session.send("clean up the leftovers\r")
        asked_again = session.wait_for(
            lambda s: APPROVAL in s.text() and OFF_ONE in s.text(), timeout=90
        )
        checks.append(
            (
                "4: the next destructive command asks again",
                asked_again,
                session.text()[-600:],
            )
        )
        session.send("n")
        session.pump(2.0)
        checks.append(
            (
                "4: the denial finishes the turn",
                session.wait_for(lambda s: "THREE-DONE" in s.text(), timeout=60)
                and settle(session),
                session.text()[-400:],
            )
        )

        # ---- 5. A hard-deny command stays refused under AUTO. ----
        session.send(":go\r")
        session.wait_for(lambda s: GO_CONFIRM in stream_text(s), timeout=10)
        session.send(":go\r")  # the repeat `:go` is the confirmation
        session.wait_for(lambda s: AUTO_ON in stream_text(s), timeout=10)
        session.send("please free up some space\r")
        finished = session.wait_for(
            lambda s: "FOUR-DONE" in s.text(), timeout=120
        )
        session.pump(1.5)
        screen = session.text()
        checks.append(
            (
                "5: the hard-deny command raises no prompt under AUTO",
                finished and APPROVAL not in screen,
                screen[-800:],
            )
        )
        checks.append(
            (
                "5: the turn still finishes (the refusal is data, not an abort)",
                finished and settle(session),
                screen[-400:],
            )
        )

        # ---- The journal: what ran, and under which origin. ----
        session.pump(1.0)
        records = journal_records(session_root)
        authors = [author for author, _ in records] if records else None
        lines = [line for _, line in records] if records else []
        checks.append(
            (
                "journal: the AUTO-run commands are recorded with the `go` origin",
                authors is not None and authors.count("go") >= 2 and "ai" in authors,
                f"{records!r}",
            )
        )
        checks.append(
            (
                "5: the hard-deny command never reached the shell (not journaled)",
                records is not None and HARD_DENY not in lines,
                f"{records!r}",
            )
        )
    finally:
        try:
            session.quit()
        except OSError:
            pass
        stub.stop()

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    shutil.rmtree(root, ignore_errors=True)
    if not ok:
        sys.exit(1)
    print("\nGO MODE SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
