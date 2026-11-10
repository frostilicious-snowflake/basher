#!/usr/bin/env python3
"""PTY E2E for the chrome separation (task 053).

The owner asked for the top and bottom bars to read as Basher's chrome rather
than as terminal content, with the space between them and the terminal showing
the *terminal's* background:

  1. the topbar and the status strip share one bar surface;
  2. that surface differs from the terminal's background;
  3. the row below the topbar and the row above the strip carry the terminal's
     background (the gap must not look like a stretched bar).

The direction of the step per theme (lighter on dark, darker on the light one)
is a theme invariant and is pinned by a unit test in `src/theme.rs`.

Reads the real cell backgrounds out of the screen (pyte keeps them per cell).
"""
import os
import shutil
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402


def backgrounds(session):
    """The background of a middle cell of every row, as `(r, g, b)` tuples."""
    rows = []
    for y in range(session.height):
        cell = session.screen.buffer[y][session.width // 2]
        value = cell.bg
        if value in ("default", None):
            rows.append(None)
            continue
        text = value.lstrip("#")
        rows.append(tuple(int(text[i : i + 2], 16) for i in (0, 2, 4)))
    return rows


def run(root, name):
    stub = StubServer(["hello."], 0.0)
    session = Session(
        os.path.join(root, name),
        60,
        24,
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
        session.pump(0.5)
        return backgrounds(session)
    finally:
        session.quit()
        stub.stop()


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-chrome-")
    try:
        rows = run(root, "dark")
        top, gap_top, grid, gap_bottom, strip = (
            rows[0],
            rows[1],
            rows[len(rows) // 2],
            rows[-2],
            rows[-1],
        )
        checks.append(
            ("the topbar and the strip share one bar surface",
             top is not None and top == strip,
             f"top {top} strip {strip}")
        )
        checks.append(
            ("the bar surface differs from the terminal background",
             grid is not None and top != grid,
             f"bar {top} terminal {grid}")
        )
        checks.append(
            ("the rows between the bars and the grid carry the terminal background",
             gap_top == grid and gap_bottom == grid,
             f"top gap {gap_top} bottom gap {gap_bottom} grid {grid}")
        )
        # On a dark theme the bar steps *lighter* than the page (the light
        # theme steps darker — a theme-unit concern).
        checks.append(
            ("on the default dark theme the bar steps lighter than the page",
             top is not None and grid is not None and sum(top) > sum(grid),
             f"bar {top} page {grid}")
        )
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
    print("\nCHROME SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
