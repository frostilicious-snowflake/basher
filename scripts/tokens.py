#!/usr/bin/env python3
"""scripts/tokens.py — Basher's token counter.

Keeps `data/tokens.json` updated: how many tokens have been used for
JUST this project, and which models were used.

Source: opencode session storage (~/.local/share/opencode/opencode.db),
filtered by directory = this repo.

Usage:
  python3 scripts/tokens.py            # update data/tokens.json
  python3 scripts/tokens.py --dry-run  # print only, don't write file
  python3 scripts/tokens.py --from 2026-11-04  # count from date
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import sqlite3
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUTPUT = REPO / "data" / "tokens.json"
DEFAULT_FROM = "2026-11-04"  # project start date

# Providers whose tokens are counted as "processed locally".
LOCAL_PROVIDERS = {"ollama", "lmstudio", "llamacpp", "vllm", "localai"}

SESSION_SELECT = """
SELECT id, time_created, model,
       COALESCE(tokens_input, 0), COALESCE(tokens_output, 0),
       COALESCE(tokens_reasoning, 0), COALESCE(tokens_cache_read, 0),
       COALESCE(tokens_cache_write, 0)
FROM {table}
WHERE directory = ?
"""


def storage_root() -> Path:
    xdg = os.environ.get("XDG_DATA_HOME")
    base = Path(xdg) if xdg else Path.home() / ".local" / "share"
    return base / "opencode"


def day_from_ms(ts: int | None) -> str:
    if not ts:
        return dt.date.today().isoformat()
    return dt.datetime.fromtimestamp(ts / 1000).strftime("%Y-%m-%d")


def parse_model(model_json: str | None) -> tuple[str | None, str | None]:
    if not model_json:
        return None, None
    try:
        m = json.loads(model_json)
        return m.get("providerID"), m.get("id")
    except json.JSONDecodeError:
        return None, None


def is_local(provider: str | None) -> bool:
    return (provider or "").lower() in LOCAL_PROVIDERS


def collect_opencode() -> list[dict]:
    """All sessions in opencode.db that were run in this repo."""
    dbpath = storage_root() / "opencode.db"
    if not dbpath.exists():
        print(f"warning: {dbpath} not found", file=sys.stderr)
        return []
    con = sqlite3.connect(f"file:{dbpath}?mode=ro", uri=True)
    try:
        sessions: list[dict] = []
        for table in ("session", "session_v2"):
            try:
                cur = con.execute(SESSION_SELECT.format(table=table), (str(REPO),))
                rows = cur.fetchall()
            except sqlite3.OperationalError:
                continue  # table doesn't exist in this opencode version
            for r in rows:
                provider, model_id = parse_model(r[2])
                sessions.append(
                    {
                        "id": r[0],
                        "date": day_from_ms(r[1]),
                        "provider": provider,
                        "model": model_id,
                        "is_local": is_local(provider),
                        "tokens": int(sum(r[3:8])),
                        "prompt": int(r[3]),
                        "completion": int(r[4]),
                        "reasoning": int(r[5]),
                        "cache_read": int(r[6]),
                        "cache_write": int(r[7]),
                    }
                )
        # Calls per session = assistant messages (fallback: 1 per session).
        calls: dict[str, int] = {}
        ids = [s["id"] for s in sessions]
        if ids:
            ph = ",".join("?" * len(ids))
            # New format: session_message with type column.
            try:
                cur = con.execute(
                    f"SELECT session_id, COUNT(*) FROM session_message"
                    f" WHERE session_id IN ({ph}) AND type = 'assistant'"
                    f" GROUP BY session_id",
                    ids,
                )
                calls = {sid: n for sid, n in cur.fetchall()}
            except sqlite3.OperationalError:
                pass
            # Old format: message with role in JSON.
            try:
                cur = con.execute(
                    f"SELECT session_id, COUNT(*) FROM message"
                    f" WHERE session_id IN ({ph})"
                    f" AND json_extract(data, '$.role') = 'assistant'"
                    f" GROUP BY session_id",
                    ids,
                )
                for sid, n in cur.fetchall():
                    calls[sid] = calls.get(sid, 0) + n
            except sqlite3.OperationalError:
                pass
        for s in sessions:
            s["calls"] = calls.get(s["id"], 1)
        return sessions
    finally:
        con.close()


def build_report(entries: list[dict], from_date: str) -> dict:
    """Aggregate sessions/calls into the report."""
    relevant = [e for e in entries if e["date"] >= from_date]
    per_model: dict[str, dict] = {}
    per_day: dict[str, dict] = {}
    tot = {"tokens": 0, "local": 0, "cloud": 0, "calls": 0}

    for e in relevant:
        key = f"{e['provider']}/{e['model']}" if e["provider"] and e["model"] else (
            e["model"] or "unknown"
        )
        m = per_model.setdefault(
            key,
            {"provider": e["provider"], "model": e["model"],
             "is_local": e["is_local"], "tokens": 0, "calls": 0},
        )
        m["tokens"] += e["tokens"]
        m["calls"] += e["calls"]

        d = per_day.setdefault(e["date"], {"local": 0, "cloud": 0, "tokens": 0})
        d["tokens"] += e["tokens"]
        d["local" if e["is_local"] else "cloud"] += e["tokens"]

        tot["tokens"] += e["tokens"]
        tot["calls"] += e["calls"]
        tot["local" if e["is_local"] else "cloud"] += e["tokens"]

    return {
        "project": REPO.name,
        "path": str(REPO),
        "updated_at": dt.datetime.now().astimezone().isoformat(timespec="seconds"),
        "from": from_date,
        "total": tot,
        "per_model": dict(sorted(per_model.items(), key=lambda kv: -kv[1]["tokens"])),
        "per_day": dict(sorted(per_day.items())),
    }


def main() -> None:
    ap = argparse.ArgumentParser(description="Project token counter")
    ap.add_argument("--dry-run", action="store_true", help="print only, don't write file")
    ap.add_argument("--from", dest="from_date", default=DEFAULT_FROM)
    args = ap.parse_args()

    entries = collect_opencode()
    report = build_report(entries, args.from_date)

    t = report["total"]
    print(f"project: {report['path']}")
    print(f"from {args.from_date}: {t['tokens']:,} tokens"
          f" ({t['local']:,} local · {t['cloud']:,} cloud)"
          f" in {t['calls']} calls".replace(",", " "))
    for name, m in report["per_model"].items():
        slant = "local" if m["is_local"] else "cloud"
        print(f"  {name:45} {m['tokens']:>12,}  {m['calls']:>4} calls  ({slant})".replace(",", " "))

    if args.dry_run:
        return
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    tmp = OUTPUT.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, OUTPUT)
    print(f"wrote {OUTPUT}")


if __name__ == "__main__":
    main()
