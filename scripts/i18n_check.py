#!/usr/bin/env python3
"""Guard the Fluent catalogues (task 079, plans/078-localization.md).

Two jobs:

1. `--locales` (default): key-parity and placeholder-parity across the
   catalogues in `locales/` — every non-English locale must define exactly the
   keys English does, and carry the same `{ $arg }` names per key.
2. `--modules a.rs b.rs …`: a completeness scan — flag any remaining
   UI-looking string literal in the listed (already-converted) Rust modules, so
   an untranslated leak cannot hide. A literal may opt out by carrying an
   `i18n-exempt` marker on its own line (for copy that reaches the model, not
   the user — e.g. the `web_search` fix text).

Python 3 stdlib only. Reuses the extractor so the two never disagree.

Usage:
  python3 scripts/i18n_check.py
  python3 scripts/i18n_check.py --locales
  python3 scripts/i18n_check.py --modules src/settings/mod.rs src/wizard/mod.rs
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from i18n_extract import extract_literals, strip_test_tail, verdict  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
MSG_ID = re.compile(r"^([A-Za-z][A-Za-z0-9_-]*)\s*=")
VAR = re.compile(r"\{\s*\$([A-Za-z][A-Za-z0-9_-]*)")


def parse_ftl(path: Path) -> dict[str, str]:
    """Map top-level message id → its full text (continuations included).

    Comment and blank lines are skipped; indented lines (continuations and
    `select` arms) and `.attribute` lines belong to the message above.
    """
    messages: dict[str, str] = {}
    current: str | None = None
    for raw in path.read_text(encoding="utf-8").splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        if raw[0].isspace():
            if current is not None:
                messages[current] += " " + raw.strip()
            continue
        m = MSG_ID.match(raw)
        if m:
            current = m.group(1)
            messages.setdefault(current, "")
            messages[current] += " " + raw.split("=", 1)[1].strip()
    return messages


def catalogue(lang_dir: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    for ftl in sorted(lang_dir.rglob("*.ftl")):
        for key, text in parse_ftl(ftl).items():
            out[key] = text
    return out


def parity_problems(
    base: dict[str, str], other: dict[str, str], base_name: str = "en"
) -> list[str]:
    """The catalogue drift between a baseline and one locale, one message each.

    A key missing in `other`, a key only in `other`, and a key whose `{ $arg }`
    set differs are problems. Pure, so `i18n_selftest.py` exercises the negative
    cases directly.
    """
    problems: list[str] = []
    missing = sorted(set(base) - set(other))
    extra = sorted(set(other) - set(base))
    if missing:
        problems.append(f"missing {len(missing)} key(s): {', '.join(missing)}")
    if extra:
        problems.append(f"{len(extra)} key(s) not in {base_name}: {', '.join(extra)}")
    for key, text in other.items():
        if key in base:
            expected = set(VAR.findall(base[key]))
            actual = set(VAR.findall(text))
            if expected != actual:
                problems.append(
                    f"{key}: placeholders differ — {base_name}={sorted(expected)} vs {sorted(actual)}"
                )
    return problems


def check_locales() -> int:
    locales = ROOT / "locales"
    core = parse_ftl(locales / "core.ftl") if (locales / "core.ftl").is_file() else {}
    langs = sorted(p for p in locales.iterdir() if p.is_dir())
    if not langs:
        print("no locales/ subdirectories found", file=sys.stderr)
        return 2
    base_dir = next((p for p in langs if p.name == "en"), langs[0])
    base = {**core, **catalogue(base_dir)}
    failures = 0

    for lang in langs:
        cat = {**core, **catalogue(lang)}
        for problem in parity_problems(base, cat, base_name=base_dir.name):
            failures += 1
            print(f"[{lang.name}] {problem}")

    if failures:
        print(f"FAIL: {failures} catalogue problem(s)")
        return 1
    print(f"OK: {len(langs)} locales, {len(base)} keys, placeholders match")
    return 0


def check_modules(modules: list[str]) -> int:
    leaks = 0
    for name in modules:
        path = ROOT / name if not Path(name).is_absolute() else Path(name)
        if not path.is_file():
            print(f"warn: no such file: {name}", file=sys.stderr)
            continue
        text = strip_test_tail(path.read_text(encoding="utf-8", errors="replace"))
        source_lines = text.splitlines()
        for line, lit in extract_literals(text):
            v, note = verdict(lit)
            if v != "ui":
                continue
            if "i18n-exempt" in source_lines[line - 1]:
                continue
            leaks += 1
            print(f"{name}:{line}\t{lit}")
    if leaks:
        print(f"FAIL: {leaks} UI-looking literal(s) still in the converted modules")
        return 1
    print("OK: no UI-looking literals left in the checked modules")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--locales", action="store_true", help="check locale parity (default)")
    ap.add_argument("--modules", nargs="+", help="scan these Rust files for leftover UI literals")
    args = ap.parse_args()
    if args.modules:
        return check_modules(args.modules)
    return check_locales()


if __name__ == "__main__":
    raise SystemExit(main())
