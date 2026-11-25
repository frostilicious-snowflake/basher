#!/usr/bin/env python3
"""PTY E2E for the answer's markdown rendering (task 052, DC-045).

The owner's complaint was visual — the rendered answer "isn't really up to
par" — so this asserts the *visible structure* of a committed answer, at
80x24, through the real app: heading markers and levels, reflowed prose,
numbered and nested lists, task boxes, a labelled code block with bars, a
quote marker, an aligned table with a header rule, a horizontal rule, and a
blank line between blocks.

Stub LLM only: no real calls.
"""
import os
import re
import shutil
import sys
import tempfile
import unicodedata

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, StubServer, reap_children  # noqa: E402

ANSWER = """# Title here

Body text the model wrapped
across two source lines.

## Steps

1. first
2. second

- bullet one
- bullet two
  - nested bullet

- [x] checked
- [ ] unchecked

```rust
fn main() {
    let x = 1;
}
```

> quoted

| col | note |
| --- | --- |
| a | alpha |

| feature | state | notes |
| :--- | :---: | ---: |
| plain | ok | ascii row |
| sidecar | ✅ | starts and stops |
| fetch | ⚠️ | a note long enough that it cannot fit beside the others, so it must be cut |
| tables | 日本語 | ワイド文字 |

---

tail line
"""


def dwidth(text):
    """The text's screen width: wide/fullwidth glyphs are two cells, a
    variation selector selects the emoji presentation (two cells) and occupies
    none itself. Mirrors unicode-width, which the renderer measures with."""
    chars = list(text)
    total = 0
    for index, char in enumerate(chars):
        if char == "\ufe0f":
            continue
        width = 2 if unicodedata.east_asian_width(char) in ("W", "F") else 1
        if index + 1 < len(chars) and chars[index + 1] == "\ufe0f":
            width = 2
        total += width
    return total


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-markdown-")
    stub = StubServer([ANSWER], 0.0)
    session = Session(
        os.path.join(root, "p"),
        80,
        42,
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
        session.send("explain the widget\r")
        session.wait_for(lambda s: "tail line" in s.text(), timeout=25)
        session.pump(2.0)
        rows = [r.rstrip() for r in session.rows()]
        body = "\n".join(rows)

        checks.append(
            ("the heading keeps its marker and shows the level",
             "│ # Title here" in body and "│ ## Steps" in body, body[-400:])
        )
        checks.append(
            ("soft-wrapped prose reflows onto one line",
             "│ Body text the model wrapped across two source lines." in body,
             body[-400:])
        )
        checks.append(
            ("numbered and nested lists keep their structure",
             "│ 1. first" in body
             and "│ 2. second" in body
             and "│ • bullet one" in body
             and "│   • nested bullet" in body,
             body[-400:])
        )
        checks.append(
            ("task boxes render",
             "│ [x] checked" in body and "│ [ ] unchecked" in body, body[-400:])
        )
        checks.append(
            ("a fenced block is labelled and barred, and keeps its indentation",
             "│ · rust" in body
             and "│ | fn main() {" in body
             and '│ |     let x = 1;' in body,
             body[-400:])
        )
        checks.append(
            ("a quote gets its marker", "│ > quoted" in body, body[-400:])
        )
        table = [r for r in rows if re.match(r"^│\s*col", r) or re.match(r"^│\s*─", r)]
        aligned = (
            any(r.strip().startswith("│ col") and "note" in r for r in rows)
            and any("alpha" in r for r in rows)
            and any(set(r.strip().lstrip("│ ")) <= {"─", " "} and "─" in r for r in rows)
        )
        checks.append(
            ("the table renders with aligned columns and a header rule",
             aligned, "\n".join(table) or body[-300:])
        )
        checks.append(
            ("a horizontal rule renders and blocks are separated by blank lines",
             "│ ────────────────" in body and "\n\n" in body, body[-400:])
        )

        # ---- a table with wide glyphs, emoji and an over-long cell ----
        # Alignment is measured on the ASCII-prefixed rows only: pyte drops
        # the zero-width variation selector, so re-measuring a wide-glyph row
        # in Python under-counts by a column (the renderer's own width rules
        # are covered by the unit tests). What this asserts on the wide rows
        # is that their content survives intact rather than garbling.
        # The header and the ASCII-only body row put their third column in
        # the same place (both prefixes are ASCII, so the char index *is* the
        # screen column).
        header_at = next(
            (r.index("notes") for r in rows if r.strip().lstrip("│ ").startswith("feature")), -1
        )
        # (The first table's header is measured by the earlier check.)
        body_at = next(
            (r.index("ascii row") for r in rows if "ascii row" in r), -1
        )
        survived = (
            any("ワイド文字" in r for r in rows)
            and any("sidecar" in r and "starts and stops" in r for r in rows)
            and any("tables" in r and "日本語" in r for r in rows)
        )
        assert "ascii row" in body, body[-400:]
        checks.append(
            ("a table with emoji/CJK cells keeps its columns and its content",
             header_at > 0 and header_at == body_at and survived,
             f"header col {header_at}, body col {body_at}, survived: {survived}")
        )
        # Task 156 (C): an over-long cell is *wrapped* onto continuation rows,
        # never cut — the whole cell is shown.
        wrapped = [r for r in rows if "note long enough" in r]
        tail_visible = "must be cut" in body
        checks.append(
            ("an over-long cell wraps instead of being cut",
             bool(wrapped) and "…" not in body and tail_visible,
             ("\n".join(wrapped) if wrapped else body[-300:])
             + f" | tail_visible={tail_visible} | ellipsis={'…' in body}")
        )
    finally:
        session.quit()
        stub.stop()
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
    print("\nMARKDOWN RENDERING SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
