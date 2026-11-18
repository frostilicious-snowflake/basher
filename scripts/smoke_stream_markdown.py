#!/usr/bin/env python3
"""PTY E2E for the live overlay's Markdown *block context* (task 125, DC-099).

The bug: while a turn streams, the live overlay (and the side panel) parse a
bounded window of the answer's last raw lines. A construct that opened *above*
the cut loses its context, so the visible tail renders as plain reflowed text —
code lines joined into a paragraph, table pipes as prose — until the turn
commits and the full parse styles everything.

The checks below park the stub LLM *mid-stream* (its `pause_before_done`) and
sample the screen while the turn is genuinely still running, so a post-commit
sample cannot prove anything:

  (a1) a 60-line ```` ```rust ```` fence on a 24-row screen: the visible tail
       must keep its code bar, one statement per row (no joined paragraph);
  (a2) a short fence (whose opening line is inside the window) still shows the
       `· rust` label — the control for the label itself;
  (b)  a 40-row table: the rows must be aligned columns, not literal pipes, and
       the columns must be as wide as the *whole* table (its widest cell is on
       the first row, above the cut);
  (c)  the same two with the side panel open (`Ctrl+Alt+B`), where the panel's
       80-line window is the surface;
  (e)  a ~150k-character answer, traced: no frame's overlay work over 5 ms, and
       the frame-time trace carries the numbers.

Stub LLM only: no real calls.
"""
import glob
import os
import re
import shutil
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import smoke_ai_output  # noqa: E402
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

# The card's harness: reuse the stub LLM + pyte session, and let `BASHER_BIN`
# point the same checks at another binary (the before/after numbers).
if os.environ.get("BASHER_BIN"):
    smoke_ai_output.BIN = os.environ["BASHER_BIN"]

CTRL_ALT_B = "\x1b\x02"
PANEL_TITLE = "AI · side panel"

# The widest first cell in the table lives on its *first* row, above the live
# window's cut: the committed layout is 23 columns wide there, so the live
# window must keep that width instead of narrowing to the rows it can see.
WIDE_NAME = "a_very_long_name_indeed"
STATUS_DELTA = len(WIDE_NAME) + 2  # the column separator is two spaces


def llm(stub):
    return {
        "mode": "openai_compatible",
        "base_url": stub.base_url(),
        "api_key": "sk-stub",
        "model": "stub",
        "context_size": 5_000,
    }


def fence_answer(lines, lang="rust"):
    body = "".join("let x%d = %d;\n" % (i, i) for i in range(lines))
    return "```%s\n%s```\n" % (lang, body)


def table_answer(rows):
    out = "| name | status | note |\n| --- | --- | --- |\n"
    out += "| %s | ok | first |\n" % WIDE_NAME
    out += "".join("| row%d | ok | x |\n" % i for i in range(2, rows + 1))
    return out


def chunkify(text, per_chunk=4):
    """The answer in small deltas, so the turn genuinely streams (the context
    is fed by deltas, one chunk at a time — never by the frame)."""
    lines = text.splitlines(keepends=True)
    return ["".join(lines[i : i + per_chunk]) for i in range(0, len(lines), per_chunk)]


def parked_session(root, name, width, height, chunks, trace=False):
    """A session whose stub streams `chunks` and then parks mid-stream."""
    if trace:
        os.environ["BASHER_TRACE"] = "1"
    stub = StubServer(chunks, 0.02, pause_before_done=12.0)
    session = Session(os.path.join(root, name), width, height, llm(stub))
    return stub, session


def kill(session):
    """Tear a parked session down at once (a running turn swallows Ctrl+Q)."""
    session.proc.kill()
    try:
        session.proc.wait(timeout=5)
    except Exception:
        pass
    try:
        os.close(session.master)
    except OSError:
        pass


def barred_rows(rows):
    return [r for r in rows if re.match(r"^\s*\| let x\d+ = \d+;\s*$", r)]


def joined_rows(rows):
    return [r for r in rows if r.count("let x") >= 2]


def table_rows(rows):
    return [r for r in rows if re.match(r"^\s+row\d+ ", r)]


def status_offsets(rows):
    """`(`ok` column - the row's first non-space column)` per body row: the
    distance is the first column's width plus its two-space separator, and it
    is independent of where the surface starts on screen."""
    out = set()
    for row in rows:
        stripped = row.lstrip()
        if not stripped.startswith("row") or "ok" not in row:
            continue
        out.add(row.index("ok") - (len(row) - len(stripped)))
    return out


def panel_column(session):
    """The panel's left content column, read from its own header."""
    for line in session.screen.display:
        if PANEL_TITLE in line:
            return line.index(PANEL_TITLE)
    return None


def trace_numbers(root, name):
    """The `overlay answer: N us` samples from a session's trace log."""
    pattern = os.path.join(root, name, "state", "basher", "trace-*.log")
    values = []
    slow = []
    for path in glob.glob(pattern):
        with open(path, errors="replace") as f:
            for line in f:
                match = re.search(r"overlay answer: (\d+) us", line)
                if match:
                    values.append(int(match.group(1)))
                if "SLOW" in line:
                    slow.append(line.strip())
    return values, slow


def percentile(values, fraction):
    if not values:
        return 0
    ordered = sorted(values)
    index = min(len(ordered) - 1, int(len(ordered) * fraction))
    return ordered[index]


def wait_for_trace(root, name, count, session, timeout=30.0):
    """Wait for the trace to carry enough samples, *pumping* the session while
    it does — a poll that stops reading the PTY fills it and makes the app's
    frame write block, which shows up as a fake slow frame."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        values, _ = trace_numbers(root, name)
        if len(values) >= count:
            return True
        session.pump(0.5)
    return False


def main():
    checks = []
    numbers = {}
    root = tempfile.mkdtemp(prefix="basher-smoke-stream-markdown-")
    try:
        # ---- (a1) the fence, parked mid-stream; (a2) the label control. ----
        stub, session = parked_session(root, "a", 80, 24, chunkify(fence_answer(60)))
        try:
            session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            session.send("explain the widget\r")
            streamed = session.wait_for(
                lambda s: len(barred_rows(s.rows())) >= 5, timeout=9.0, interval=0.2
            )
            rows = session.rows()
            barred = barred_rows(rows)
            joined = joined_rows(rows)
            checks.append(
                (
                    "a1: the visible tail keeps its code bar, one statement per row",
                    streamed and len(barred) >= 5 and not joined,
                    f"barred rows: {len(barred)}; joined: {joined[:1]}",
                )
            )
        finally:
            kill(session)
        stub.stop()

        stub, session = parked_session(root, "a2", 80, 24, chunkify(fence_answer(6)))
        try:
            session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            session.send("explain the widget\r")
            session.wait_for(lambda s: "let x5" in s.text(), timeout=15)
            session.pump(1.0)
            rows = session.rows()
            checks.append(
                (
                    "a2: a fence whose opening line is in the window shows its label",
                    any("· rust" in r for r in rows) and len(barred_rows(rows)) >= 5,
                    "\n".join(r for r in rows if "rust" in r or "let x" in r)[:200],
                )
            )
        finally:
            kill(session)
        stub.stop()

        # ---- (b) the table, parked mid-stream. ----
        stub, session = parked_session(root, "b", 80, 24, chunkify(table_answer(40)))
        try:
            session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            session.send("explain the widget\r")
            streamed = session.wait_for(
                lambda s: len(table_rows(s.rows())) >= 5, timeout=9.0, interval=0.2
            )
            rows = session.rows()
            body = table_rows(rows)
            offsets = status_offsets(body)
            checks.append(
                (
                    "b1: the table's rows are columns, not literal pipes",
                    streamed and len(body) >= 5 and not any(" | " in r for r in rows),
                    f"body rows: {len(body)}",
                )
            )
            checks.append(
                (
                    "b2: the live columns keep the whole table's width "
                    "(its widest cell is above the cut)",
                    offsets == {STATUS_DELTA},
                    f"status offsets: {sorted(offsets)} (want {STATUS_DELTA})",
                )
            )
        finally:
            kill(session)
        stub.stop()

        # ---- (c) the same two with the side panel open. ----
        for tag, chunks, kind in (
            ("c1", chunkify(fence_answer(120)), "fence"),
            ("c2", chunkify(table_answer(120)), "table"),
        ):
            stub, session = parked_session(root, tag, 120, 30, chunks)
            try:
                session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
                session.send(CTRL_ALT_B)
                if not session.wait_for(lambda s: PANEL_TITLE in s.text(), timeout=10):
                    checks.append((f"{tag}: the panel opened", False, "no header"))
                    continue
                session.send("explain the widget\r")
                session.wait_for(
                    lambda s: "x119" in s.text() or "row119" in s.text(),
                    timeout=15,
                )
                session.pump(1.5)
                column = panel_column(session)
                rows = session.rows()
                if column is None:
                    checks.append((f"{tag}: the panel opened", False, "no header"))
                    continue
                panel_rows = [r[column:] for r in rows]
                if kind == "fence":
                    barred = barred_rows(panel_rows)
                    joined = joined_rows(panel_rows)
                    checks.append(
                        (
                            f"{tag}: the panel's tail keeps its code bar "
                            "(no joined paragraph)",
                            len(barred) >= 5 and not joined,
                            f"barred: {len(barred)}; joined: {joined[:1]}",
                        )
                    )
                else:
                    body = table_rows(panel_rows)
                    offsets = status_offsets(body)
                    checks.append(
                        (
                            f"{tag}: the panel's table keeps aligned columns "
                            "at the whole table's width",
                            len(body) >= 5
                            and offsets == {STATUS_DELTA}
                            and not any(" | " in r for r in panel_rows),
                            f"rows: {len(body)}; offsets: {sorted(offsets)}",
                        )
                    )
            finally:
                kill(session)
            stub.stop()

        # ---- (e) the lag gate: a ~150k-character answer, traced. ----
        big = []
        for i in range(80):
            big.append("Paragraph %d: %s\n\n" % (i, "word " * 60))
            big.append(fence_answer(120))
        answer = "".join(big)
        stub, session = parked_session(
            root, "e", 80, 24, chunkify(answer, per_chunk=40), trace=True
        )
        try:
            session.wait_for(lambda s: "PROMPT>" in s.text(), timeout=15)
            session.send("explain the widget\r")
            session.wait_for(lambda s: "x119" in s.text(), timeout=40)
            wait_for_trace(root, "e", 40, session)
            session.pump(2.0)
            values, slow = trace_numbers(root, "e")
            numbers["chars"] = len(answer)
            numbers["samples"] = len(values)
            numbers["p50"] = percentile(values, 0.50)
            numbers["p99"] = percentile(values, 0.99)
            numbers["max"] = max(values) if values else 0
            checks.append(
                (
                    "e1: the ~150k-character overlay work is measured "
                    "(the trace harness)",
                    len(values) >= 10,
                    f"samples: {len(values)}; chars: {len(answer)}",
                )
            )
            checks.append(
                (
                    "e2: no frame's overlay work exceeds 5 ms",
                    bool(values) and numbers["max"] < 5_000,
                    f"max {numbers['max']} us, p99 {numbers['p99']} us",
                )
            )
            checks.append(
                (
                    "e3: no SLOW frame is logged while the answer streams",
                    not [s for s in slow if "frame" in s or "overlay" in s],
                    "; ".join(slow[:3]),
                )
            )
        finally:
            kill(session)
        stub.stop()
    finally:
        os.environ.pop("BASHER_TRACE", None)
        shutil.rmtree(root, ignore_errors=True)

    ok = True
    for name, passed, detail in checks:
        print(f"[{'PASS' if passed else 'FAIL'}] {name}")
        if not passed:
            print(f"       {detail}")
        ok = ok and passed
    print(
        "\noverlay frame work (task 125): "
        f"{numbers.get('chars', 0)} chars, {numbers.get('samples', 0)} samples, "
        f"p50 {numbers.get('p50', 0)} us, p99 {numbers.get('p99', 0)} us, "
        f"max {numbers.get('max', 0)} us"
    )
    print(f"\n{len(checks)} checks, {'ALL PASSED' if ok else 'FAILURES'}")
    if not ok:
        sys.exit(1)
    print("\nSTREAMING MARKDOWN SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
