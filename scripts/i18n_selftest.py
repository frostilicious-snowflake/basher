#!/usr/bin/env python3
"""Fixture tests for the i18n scripts (task 079).

Plain-Python checks, no test framework: the extractor's lexer states (raw
string, escape, char literal, lifetime, line comment, nested block comment,
`//` inside a string), the `#[cfg(test)] mod` skip, the verdict rules, the FTL
parser, and the parity function's negative cases. Run it after touching either
script.

  python3 scripts/i18n_selftest.py
"""
from __future__ import annotations

import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from i18n_extract import extract_literals, strip_test_tail, verdict  # noqa: E402
from i18n_check import parse_ftl, parity_problems  # noqa: E402


def _lits(src: str) -> list[str]:
    return [lit for _, lit in extract_literals(src)]


def test_lexer_states():
    src = (
        'let a = "hello world"; // trailing "comment"\n'
        'let b = "escape\\ttab";\n'
        'let c = r#"raw "quoted" // not a comment"#;\n'
        'let d = r"plain raw";\n'
        "let e = 'x';\n"
        "let f: &'static str = \"kept\";\n"
        '/* block /* nested */ comment "ignored" */\n'
        'let g = "slash // inside";\n'
    )
    got = _lits(src)
    assert "hello world" in got, got
    assert "escape\\ttab" in got, got  # backslash-t preserved as two chars
    assert 'raw "quoted" // not a comment' in got, got
    assert "plain raw" in got, got
    assert "kept" in got, got
    assert "slash // inside" in got, got  # `//` inside a string is not a comment
    assert "ignored" not in got, got  # block comment (incl. its nested part)
    assert "comment" not in got, got  # the trailing line comment


def test_skip_test_tail():
    src = 'let a = "kept";\n#[cfg(test)]\nmod tests {\n    let b = "dropped";\n}\n'
    trimmed = _lits(strip_test_tail(src))
    assert "kept" in trimmed, trimmed
    assert "dropped" not in trimmed, trimmed
    # A `#[cfg(test)]` helper *method* (not a `mod`) must not truncate the file.
    src2 = (
        'let a = "kept";\n'
        "struct X;\n"
        "impl X {\n"
        "    #[cfg(test)]\n"
        "    fn helper(&self) -> &str { \"still here\" }\n"
        "}\n"
        'let z = "also kept";\n'
    )
    got = _lits(strip_test_tail(src2))
    assert "still here" in got, got
    assert "also kept" in got, got


def test_verdict_rules():
    assert verdict("Open settings")[0] == "ui"
    assert verdict("Multi\nline copy")[0] == "ui"
    assert verdict("BASHER_LLM_API_KEY")[0] == "skip"  # const-like
    assert verdict("{marker}")[0] == "skip"  # template-only (no letters left)
    assert verdict("http://x/y")[0] == "skip"  # url
    assert verdict("config.json")[0] == "skip"  # filename
    assert verdict("Esc")[0] == "skip"  # keybinding token
    assert verdict("Ctrl+T")[0] == "skip"  # keybinding chord
    assert verdict("nonsense")[0] == "maybe"  # single identifier-like word


def test_parse_ftl():
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / "x.ftl"
        p.write_text(
            "# a comment\n"
            "foo = bar\n"
            "baz = hello { $name }\n"
            "    continued on the next line\n",
            encoding="utf-8",
        )
        msgs = parse_ftl(p)
        assert set(msgs) == {"foo", "baz"}, msgs
        assert "{ $name }" in msgs["baz"], msgs
        assert "continued" in msgs["baz"], msgs  # indented continuation joined


def test_parity_problems():
    base = {"a": "one", "b": "two { $n }"}
    assert parity_problems(base, {"a": "ett", "b": "två { $n }"}) == []
    missing = parity_problems(base, {"a": "ett"})
    assert any("missing 1 key" in p for p in missing), missing
    extra = parity_problems(base, {"a": "ett", "b": "två { $n }", "c": "tre"})
    assert any("not in en" in p for p in extra), extra
    drifted = parity_problems(base, {"a": "one", "b": "två"})
    assert any("placeholders differ" in p for p in drifted), drifted


TESTS = [
    test_lexer_states,
    test_skip_test_tail,
    test_verdict_rules,
    test_parse_ftl,
    test_parity_problems,
]


def main() -> int:
    for test in TESTS:
        test()
        print(f"ok  {test.__name__}")
    print(f"{len(TESTS)} selftest group(s) passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
