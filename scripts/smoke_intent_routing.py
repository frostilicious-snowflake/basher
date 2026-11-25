#!/usr/bin/env python3
"""PTY E2E for intent routing (task 051).

Before: every line went to the shell first, so a phrase cost a bash round trip
and flashed `command not found`. Now:

  1. a phrase (first word not a command) goes **straight to the assistant** —
     no shell error line, no round trip;
  2. a real command runs in the shell and starts no turn;
  3. an **alias and a function from the shell's rc file** run in the shell,
     not the assistant (DC-067: those names are part of the router's set);
  4. a command-shaped *sentence* (`ls vi har många filer här`) **asks**:
     `y` sends it to the assistant, `n`/Enter runs it in the shell;
  5. an unterminated quote with a command first word still asks (DC-020);
  6. a **bracketed paste** reaches the assistant as the whole line, not just
     its first word (task 064: the paste must feed the line mirror, or the
     pre-shell router never sees the line and the 127 seam sends the bare
     command name);
  7. **spacey prose whose first word is a command** asks (task 093, DC-080):
     `du kan läsa README.md åt mig och sammanfatta` is Swedish prose whose first
     word is the `du` command and whose file name disqualifies it from the
     sentence test — `y` sends the *whole line* to the assistant, `n` runs it in
     the shell.
  8. **`Tab` is the shell's completion even with a ghost suggestion ready**
     (task 159, DC-112): pressing `Tab` while the ghost is on forwards the key
     to the shell (completion), and only `→` accepts the suggestion — so the
     prose, not the suggestion, is what reaches the assistant.

Stub LLM only: no real calls.
"""
import os
import sys
import tempfile
import shutil

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

ANSWER = "Understood — here is my answer."


def llm_config(base_url):
    return {
        "mode": "openai_compatible",
        "base_url": base_url,
        "api_key": "sk-stub",
        "model": "stub",
        "context_size": 5_000,
    }


def main():
    root = tempfile.mkdtemp(prefix="basher-smoke-intent-")
    checks = []
    try:
        # A harness home: the app parses these rc files for the router's
        # command set (DC-067), and the clean shell sources the same file.
        home = os.path.join(root, "home")
        os.makedirs(home, exist_ok=True)
        with open(os.path.join(home, ".bashrc"), "w") as f:
            f.write(
                "alias zzalias='echo ALIAS_RAN'\n"
                "zzfunc() { echo FUNC_RAN; }\n"
            )
        # ---- The typed-input routing cases (task 051). ----
        stub = StubServer([ANSWER], 0.0)
        session = Session(
            os.path.join(root, "p"), 100, 30, llm_config(stub.base_url()), home=home
        )
        try:
            session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)

            # 1. A phrase: straight to the assistant, no shell error.
            session.send("explain the widget\r")
            answered = session.wait_for(lambda s: ANSWER in s.text(), timeout=20)
            text = session.text()
            checks.append(
                (
                    "a phrase reaches the assistant without `command not found`",
                    answered and "command not found" not in text,
                    text[-300:],
                )
            )

            # 2. A real command: the shell runs it, no turn.
            session.send("seq 1 3\r")
            ran = session.wait_for(lambda s: "\n3" in s.text(), timeout=10)
            session.pump(1.5)
            checks.append(
                (
                    "a real command still runs in the shell (and starts no turn)",
                    ran and ANSWER not in session.text().split("seq 1 3")[-1],
                    session.text()[-300:],
                )
            )

            # 3. An alias from the rc file runs in the shell (DC-067). Before
            # the fix, `zzalias` was an unknown first word and went straight
            # to the assistant, so no alias from .bashrc was ever honored.
            session.send("zzalias\r")
            alias_ran = session.wait_for(
                lambda s: "ALIAS_RAN" in s.text(), timeout=10
            )
            session.pump(0.5)
            checks.append(
                (
                    "an alias from .bashrc runs in the shell, not the assistant",
                    alias_ran
                    and ANSWER not in session.text().split("zzalias")[-1],
                    session.text()[-300:],
                )
            )

            # 4. A function from the rc file runs in the shell too.
            session.send("zzfunc\r")
            func_ran = session.wait_for(lambda s: "FUNC_RAN" in s.text(), timeout=10)
            session.pump(0.5)
            checks.append(
                (
                    "a function from .bashrc runs in the shell, not the assistant",
                    func_ran
                    and ANSWER not in session.text().split("zzfunc")[-1],
                    session.text()[-300:],
                )
            )

            # 5. A command-shaped sentence asks; `n` gives it to the shell.
            session.send("ls vi har många filer här\r")
            asked = session.wait_for(
                lambda s: "reads like a sentence" in s.text(), timeout=10
            )
            session.send("n")
            session.pump(1.5)
            shell_ran = (
                "ls: cannot access" in session.text()
                or "No such file or directory" in session.text()
            )
            checks.append(
                (
                    "a command-shaped sentence asks, and `n` runs it in the shell",
                    asked and shell_ran,
                    session.text()[-400:],
                )
            )

            # 6. The same sentence with `y`: the assistant gets it.
            session.send("ls vi har många filer här\r")
            session.wait_for(lambda s: "reads like a sentence" in s.text(), timeout=10)
            session.send("y")
            answered2 = session.wait_for(lambda s: ANSWER in s.text(), timeout=20)
            checks.append(
                ("`y` on that question sends the line to the assistant", answered2,
                 session.text()[-300:])
            )

            # 7. An unterminated quote with a command first word still asks.
            session.send("echo \"hello\r")
            quoted = session.wait_for(
                lambda s: "unterminated quote" in s.text(), timeout=10
            )
            session.send("n")
            session.pump(1.5)
            checks.append(
                ("an unterminated quote with a command first word still asks (DC-020)",
                 quoted, session.text()[-300:])
            )
        finally:
            session.quit()
            stub.stop()

        # ---- 8. A bracketed paste reaches the assistant as the whole line
        # (task 064). The stub echoes the user message back, so the assertion
        # is about *what the model received*, not just that a turn started.
        echo_stub = StubServer([], 0.0, echo=True)
        echo_session = Session(
            os.path.join(root, "e"), 100, 30, llm_config(echo_stub.base_url())
        )
        try:
            echo_session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            phrase = "please tell me the magic word zebra"
            # Exactly what a terminal with bracketed paste on sends for a
            # paste (Basher enables it for the shell it drives).
            echo_session.send("\x1b[200~" + phrase + "\x1b[201~")
            echo_session.pump(0.3)
            echo_session.send("\r")
            echoed = echo_session.wait_for(
                lambda s: "ECHO:" + phrase in s.text(), timeout=20
            )
            checks.append(
                ("a pasted line reaches the assistant as the whole line, not its first word",
                 echoed, echo_session.text()[-300:])
            )

            # ---- 9. Composing prose and then moving the cursor must not drop
            # the line mirror (DC-070). The mirror used to disarm on every key
            # it could not model — including a *pure* cursor move — so the
            # Enter forwarded the prose to the shell instead of routing it:
            # under zsh that surfaced as the cryptic `unknown file attribute:`
            # (an unquoted `(...)` is a glob qualifier, exit 1, so the 127
            # seam never saw it), and even under bash the assistant received
            # only the first word (the seam's bare-command fallback).
            prose = (
                "kan du kolla min .zshrc. Jag har en färgad prompt men du vore "
                "nice att ha färgad output när jag t ex kör ls -lh också. Och "
                "några aliases som är vettiga (som ll för ls -lh) osv. Avgör du "
                "vad som är användbart. Rapportera sen vad du har lagt till!"
            )
            echo_session.send(prose)
            echo_session.pump(0.4)
            echo_session.send("\x1b[D")  # Left: move the cursor back one cell
            echo_session.pump(0.2)
            echo_session.send("\x1b[C")  # Right: and forward again
            echo_session.pump(0.2)
            echo_session.send("\r")
            edited = echo_session.wait_for(
                lambda s: "".join(("ECHO:" + prose).split()) in "".join(s.text().split()),
                timeout=20,
            )
            flat = "".join(echo_session.text().split())
            checks.append(
                (
                    "prose edited with the arrows still reaches the assistant as "
                    "the whole line",
                    edited and "commandnotfound" not in flat,
                    echo_session.text()[-300:],
                )
            )

            # ---- 10. Task 093 (DC-080): a prose sentence whose first word is a
            # command asks instead of running in the shell. `du` is *you* in
            # Swedish and `README.md` is a file name, so the sentence test
            # alone missed it (a `.` is a command signal) — the space count
            # catches it.
            swedish = "du kan läsa README.md åt mig och sammanfatta"
            echo_session.send(swedish + "\r")
            asked_prose = echo_session.wait_for(
                lambda s: "could be a sentence for the assistant" in s.text(),
                timeout=10,
            )
            echo_session.send("y")
            reached_ai = echo_session.wait_for(
                lambda s: "".join(("ECHO:" + swedish).split())
                in "".join(s.text().split()),
                timeout=20,
            )
            checks.append(
                (
                    "a prose sentence starting with a command asks, and `y` sends "
                    "it to the assistant as the whole line",
                    asked_prose and reached_ai,
                    echo_session.text()[-400:],
                )
            )

            # ---- 11. The same shape answered with `n`/Enter runs in the shell,
            # exactly as before (the gate is a double check, never a reroute).
            shell_prose = "du läser README.md åt mig och sammanfatta"
            echo_session.send(shell_prose + "\r")
            echo_session.wait_for(
                lambda s: "could be a sentence for the assistant" in s.text(),
                timeout=10,
            )
            echo_session.send("n")
            echo_session.pump(1.5)
            flat = "".join(echo_session.text().split())
            checks.append(
                (
                    "`n` on it runs the line in the shell (the old behaviour, one key away)",
                    "Nosuchfileordirectory" in flat,
                    echo_session.text()[-400:],
                )
            )

            # ---- 12. BR-015: prose that merely *mentions* the phrase is not
            # the shell's message. `cat README.md` used to start an AI turn on
            # its line 26 (`command not found` in a sentence), hand the
            # assistant the fragment `` a ` ``, and — because the 127 filter
            # matched the bare phrase — drop that line from the display. None
            # of the three may happen now.
            prose_file = os.path.join(root, "phrase.md")
            with open(prose_file, "w") as f:
                f.write(
                    "- the old `command not found` seam remains as a safety net\n"
                    "- with no `command not found` round trip;\n"
                    "- the shell says: command not found\n"
                )
            echo_session.send("cat %s\r" % prose_file)
            shown = echo_session.wait_for(lambda s: "round trip" in s.text(), timeout=10)
            echo_session.pump(1.5)
            after_cat = echo_session.text().split("cat ")[-1]
            flat_after = "".join(after_cat.split())
            checks.append(
                (
                    "prose mentioning the phrase is displayed and starts no turn (BR-015)",
                    shown
                    and "ECHO:" not in after_cat
                    and "safetynet" in flat_after
                    and "roundtrip" in flat_after
                    and "theshellsays:commandnotfound" in flat_after,
                    echo_session.text()[-400:],
                )
            )
        finally:
            echo_session.quit()
            echo_stub.stop()

        # ---- 13. A ready ghost suggestion must not swallow `Tab` (task 159,
        # DC-112). With `ui.ghost` on and a suggestion ready, `Tab` is the
        # shell's own completion and must reach the shell; only `→` accepts.
        # Before the fix the ghost consumed `Tab` and wrote the suggestion's
        # bytes to the PTY, so the completion the user asked for was replaced by
        # a suggestion they did not. The stub answers the ghost call
        # (non-streaming) with a distinctive suggestion and the turn (streaming)
        # by echoing the user message, so the assertion is about *what the
        # assistant received*: the prose, never the suggestion.
        ghost_suggestion = "zzghostcmd"
        ghost_stub = StubServer([], 0.0, echo=True, reply=ghost_suggestion)
        ghost_session = Session(
            os.path.join(root, "g"), 100, 30, llm_config(ghost_stub.base_url())
        )
        try:
            ghost_session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            phrase = "explain the widget please"
            ghost_session.send(phrase)
            ready = ghost_session.wait_for(
                lambda s: ghost_suggestion in s.text(), timeout=15
            )
            ghost_session.send("\t")  # Tab: the shell's completion, never accept
            ghost_session.pump(0.2)
            ghost_session.send("\r")
            reached_ai = ghost_session.wait_for(
                lambda s: "".join(("ECHO:" + phrase).split())
                in "".join(s.text().split()),
                timeout=20,
            )
            flat = "".join(ghost_session.text().split())
            checks.append(
                (
                    "a ready ghost suggestion does not swallow Tab (task 159)",
                    ready and reached_ai and "commandnotfound" not in flat,
                    ghost_session.text()[-400:],
                )
            )
        finally:
            ghost_session.quit()
            ghost_stub.stop()
    finally:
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
    print("\nINTENT-ROUTING SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
