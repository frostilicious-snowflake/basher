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

---

tail line
"""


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
             "  # Title here" in body and "  ## Steps" in body, body[-400:])
        )
        checks.append(
            ("soft-wrapped prose reflows onto one line",
             "  Body text the model wrapped across two source lines." in body,
             body[-400:])
        )
        checks.append(
            ("numbered and nested lists keep their structure",
             "  1. first" in body
             and "  2. second" in body
             and "  • bullet one" in body
             and "    • nested bullet" in body,
             body[-400:])
        )
        checks.append(
            ("task boxes render",
             "  [x] checked" in body and "  [ ] unchecked" in body, body[-400:])
        )
        checks.append(
            ("a fenced block is labelled and barred, and keeps its indentation",
             "  · rust" in body
             and "  | fn main() {" in body
             and '  |     let x = 1;' in body,
             body[-400:])
        )
        checks.append(
            ("a quote gets its marker", "  > quoted" in body, body[-400:])
        )
        table = [r for r in rows if re.match(r"^\s+col", r) or re.match(r"^\s+─", r)]
        aligned = (
            any(r.strip().startswith("col") and "note" in r for r in rows)
            and any("alpha" in r for r in rows)
            and any(set(r.strip()) <= {"─", " "} and "─" in r for r in rows)
        )
        checks.append(
            ("the table renders with aligned columns and a header rule",
             aligned, "\n".join(table) or body[-300:])
        )
        checks.append(
            ("a horizontal rule renders and blocks are separated by blank lines",
             "  ────────────────" in body and "\n\n" in body, body[-400:])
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
