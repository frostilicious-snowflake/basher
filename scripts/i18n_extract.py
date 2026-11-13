#!/usr/bin/env python3
"""Extract candidate user-facing string literals from Basher's Rust sources.

Deterministic and re-runnable (task 079, plans/078-localization.md): identical
input yields identical output. The result is a *candidate* worklist for review —
nothing is dropped silently; every row carries a coarse verdict so a human or a
model can classify it (UI copy vs JSON key / shell string / path / test / …).

Python 3 stdlib only (the `scripts/` convention).

Usage:
  python3 scripts/i18n_extract.py src/settings/mod.rs src/wizard/welcome.rs
  python3 scripts/i18n_extract.py --all
  python3 scripts/i18n_extract.py --all --ui-only --tsv data/i18n-worklist.tsv
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def find_sources(patterns: list[str]) -> list[Path]:
    if patterns:
        return [Path(p) for p in patterns]
    return sorted((ROOT / "src").rglob("*.rs"))


TEST_MOD = re.compile(
    r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+(?:\([^)]*\)\s*)?)?mod\s"
)


def strip_test_tail(text: str) -> str:
    """Drop everything from the `#[cfg(test)] mod …` test module (it is at EOF).

    Matches only the attribute that actually gates a module: `#[cfg(test)]` also
    appears on individual test-only helper items (e.g. a `#[cfg(test)]` method
    in the middle of a file), and cutting at those would hide real copy.
    """
    match = TEST_MOD.search(text)
    return text[: match.start()] if match else text


def extract_literals(text: str):
    """Yield `(line, literal)` for every string literal, skipping comments.

    A small hand-written lexer (states: code, ``//``, ``/* */``, ``"…"``,
    ``r#"…"#``/``r"…"``, ``'c'``) so raw strings, escapes and comments are
    handled without false positives from `//` inside a string.
    """
    out: list[tuple[int, str]] = []
    i, n, line = 0, len(text), 1
    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
            continue
        if text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
            continue
        if text.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    if text[i] == "\n":
                        line += 1
                    i += 1
            continue
        # raw string: r"..." or r#"..."# (any number of hashes)
        if c == "r" and i + 1 < n and text[i + 1] in '"#':
            j = i + 1
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                j += 1
                end = '"' + "#" * hashes
                k = text.find(end, j)
                if k < 0:
                    k = n
                out.append((line, text[j:k]))
                line += text.count("\n", i, k)
                i = k + len(end)
                continue
        if c == '"':
            j, buf = i + 1, []
            while j < n:
                if text[j] == "\\":
                    buf.append(text[j : j + 2])
                    j += 2
                    continue
                if text[j] == '"':
                    break
                if text[j] == "\n":
                    line += 1
                buf.append(text[j])
                j += 1
            out.append((line, "".join(buf)))
            i = j + 1
            continue
        # char literal (but not a lifetime like 'a)
        if c == "'":
            m = re.match(r"'(\\.|[^'\\])'", text[i : i + 6])
            if m:
                i += m.end()
                continue
        i += 1
    return out


_IDENT = re.compile(r"[a-z0-9_.\-/]+")
_CONST = re.compile(r"[A-Z0-9_]+")
_PLACEHOLDER = re.compile(r"\{[^}]*\}")

# Keybinding tokens (the left slot of a footer legend): never translated.
_KEY_NAMES = {
    "Esc", "Tab", "Enter", "Space", "Backspace", "Delete", "Home", "End",
    "PgUp", "PgDn", "F1", "⏎", "↑", "↓", "←", "→",
}


def verdict(lit: str) -> tuple[str, str]:
    """A coarse classification: `ui`, `maybe`, or `skip` (with a reason)."""
    s = lit
    if len(s) < 2:
        return "skip", "too-short"
    if s in _KEY_NAMES or re.fullmatch(r"(?:[A-Za-z]+\+)+[A-Za-z0-9]+", s):
        return "skip", "key"
    # A multi-key legend (`Alt+S / Alt+A / Alt+R`) is a binding, not copy.
    if re.fullmatch(r"(?:[A-Za-z]+\+)+[A-Za-z0-9]+(?: / (?:[A-Za-z]+\+)+[A-Za-z0-9]+)*", s):
        return "skip", "key"
    # A typed command name (`:export clip`) is the key slot, not copy.
    if re.fullmatch(r":[\w ]+", s):
        return "skip", "command"
    if not any(ch.isalpha() for ch in s):
        return "skip", "no-letters"
    if _CONST.fullmatch(s):
        return "skip", "const-like"
    if not any(ch.isalpha() for ch in _PLACEHOLDER.sub("", s)):
        return "skip", "template-only"
    if "://" in s:
        return "skip", "url"
    if s.endswith((".json", ".ftl", ".log", ".toml", ".yaml", ".yml", ".md", ".rs", ".sh")):
        return "skip", "filename"
    if _IDENT.fullmatch(s):
        return "maybe", "identifier-like"
    if "\n" in s:
        return "ui", "multi-line"
    stripped = s.strip()
    if " " in stripped:
        return "ui", ""
    if stripped[:1].isupper():
        return "ui", ""
    return "maybe", ""


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("files", nargs="*", help="explicit Rust files (default: all of src/)")
    ap.add_argument("--all", action="store_true", help="scan every src/**/*.rs")
    ap.add_argument("--ui-only", action="store_true", help="print/list only `ui` rows")
    ap.add_argument("--tsv", help="write the full table to this path")
    ap.add_argument("--md", help="write a Markdown view to this path")
    args = ap.parse_args()

    files = find_sources([] if args.all else args.files)
    rows: list[tuple[str, int, str, str, str]] = []
    for f in files:
        try:
            rel = f.relative_to(ROOT)
        except ValueError:
            rel = f
        try:
            text = f.read_text(encoding="utf-8", errors="replace")
        except OSError as err:  # pragma: no cover - filesystem edge
            print(f"warn: {f}: {err}", file=sys.stderr)
            continue
        for line, lit in extract_literals(strip_test_tail(text)):
            v, note = verdict(lit)
            rows.append((str(rel), line, lit.replace("\t", " "), v, note))

    ui = [r for r in rows if r[3] == "ui"]
    print(f"{len(rows)} literals, {len(ui)} look like UI copy")
    # The console view always shows the UI-looking rows (the ones to convert);
    # the full table is available via --tsv.
    for r in ui:
        print(f"{r[0]}:{r[1]}\t{r[2]}")

    if args.tsv:
        Path(args.tsv).parent.mkdir(parents=True, exist_ok=True)
        Path(args.tsv).write_text(
            "file\tline\ten\tverdict\tnote\n"
            + "\n".join("\t".join(str(x) for x in r) for r in rows)
            + "\n",
            encoding="utf-8",
        )
    if args.md:
        Path(args.md).parent.mkdir(parents=True, exist_ok=True)
        Path(args.md).write_text(
            "# i18n worklist (generated by scripts/i18n_extract.py)\n\n"
            + "\n".join(
                f"- `{r[0]}:{r[1]}` — {r[2]}  _(_{r[3]}{('; ' + r[4]) if r[4] else ''}_)_"
                for r in (ui if args.ui_only else rows)
            )
            + "\n",
            encoding="utf-8",
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
