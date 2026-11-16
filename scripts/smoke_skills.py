#!/usr/bin/env python3
"""PTY E2E for the skills *mechanism* in the assistant's own instructions
(task 092, DC-079).

The report: the assistant answered "no, skills are a fixed built-in list you can
only read" — with high confidence and without looking anything up. The mechanism
was never the problem (`skills::load_current` re-reads the directory every turn
and the index is injected), the *description of the mechanism* was: the
instructions showed a roster and said nothing about what a recipe is, where it
lives, that it is re-read, or that it can be written.

The checks read the **system prompt out of the model request body** — the one
artifact that matters here — and prove:

  1. the mechanism is taught: one TOML file per skill, the four keys, the real
     directory, re-read every turn, writable with `write_file`;
  2. the roster is *state*: it names what is installed right now;
  3. a recipe deleted from the directory stays deleted after a restart — the
     first-run examples are not a fixture (the owner: "we don't want basher to
     be stuck with the three native skills");
  4. with the directory emptied, the mechanism is still taught and the prompt
     says nothing is installed.

Stub LLM only: no real calls.
"""
import json
import os
import shutil
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from smoke_ai_output import Session, reap_children  # noqa: E402

ANSWER = "SKILLS-OK"
QUESTION = "what can you do with skills here?"
# The seeds the first run writes (src/skills.rs SEED_SKILLS).
SEEDS = ["commit", "explain", "summarize"]
MECHANISM = [
    "Skills (recipes for recurring tasks",
    "a mechanism you own, not a fixed list",
    "one plain TOML file per skill",
    "`name`, `description`, `prompt` and `tools`",
    "re-read every turn",
    "write_file",
]


class BodyStub:
    """Answers every turn and keeps the request bodies (the assertion)."""

    def __init__(self):
        self.bodies = []
        bodies = self.bodies

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):  # noqa: N802, A003
                pass

            def do_POST(self):  # noqa: N802
                length = int(self.headers.get("content-length", 0))
                body = self.rfile.read(length).decode("utf-8", "replace")
                bodies.append(body)
                if '"stream":true' in body or '"stream": true' in body:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    delta = {
                        "choices": [
                            {"delta": {"content": ANSWER}, "finish_reason": None}
                        ]
                    }
                    self.wfile.write(b"data: " + json.dumps(delta).encode() + b"\n\n")
                    self.wfile.flush()
                    final = {
                        "choices": [{"delta": {}, "finish_reason": "stop"}],
                        "usage": {
                            "prompt_tokens": 20,
                            "completion_tokens": 5,
                            "total_tokens": 25,
                        },
                    }
                    self.wfile.write(b"data: " + json.dumps(final).encode() + b"\n\n")
                    self.wfile.write(b"data: [DONE]\n\n")
                    self.wfile.flush()
                    return
                payload = json.dumps({"choices": [{"message": {"content": "pwd"}}]}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def stop(self):
        self.httpd.shutdown()


def prompt_of(root, sub, stub):
    """Run one turn in a fresh session and return the system prompt it sent."""
    session = Session(
        os.path.join(root, sub),
        120,
        32,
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
        before = len(stub.bodies)
        session.send(QUESTION + "\r")
        session.wait_for(lambda s: len(stub.bodies) > before, timeout=30)
    finally:
        try:
            session.quit()
        except OSError:
            pass
    return stub.bodies[-1]


def main():
    checks = []
    root = tempfile.mkdtemp(prefix="basher-smoke-skills-")
    stub = BodyStub()
    skills_dir = os.path.join(root, "p", "config", "basher", "skills")
    try:
        # ---- 1-3. The mechanism, the roster and the real directory. ----
        body = prompt_of(root, "p", stub)
        missing = [needle for needle in MECHANISM if needle not in body]
        checks.append(
            (
                "the system prompt teaches the mechanism, not just a roster",
                not missing,
                f"missing: {missing}",
            )
        )
        checks.append(
            (
                "the roster is state: it names the first-run examples",
                "Installed right now:" in body
                and all(f" - {name} — " in body for name in SEEDS),
                body[body.find("Skills (") :][:600] if "Skills (" in body else "(no section)",
            )
        )
        checks.append(
            (
                "the directory named is the real one (isolated here)",
                skills_dir in body,
                f"looking for {skills_dir}",
            )
        )

        # ---- 4. A deleted recipe stays deleted (B1: seeds are examples). ----
        # Safety: only ever touch a path inside this run's temp root.
        assert skills_dir.startswith(root), skills_dir
        assert os.path.exists(os.path.join(skills_dir, "commit.toml")), "seeded"
        os.remove(os.path.join(skills_dir, "commit.toml"))
        # The *same* config directory, a fresh process: a restart.
        body = prompt_of(root, "p", stub)
        checks.append(
            (
                "a deleted recipe is not resurrected on the next launch",
                " - commit — " not in body
                and " - explain — " in body
                and not os.path.exists(os.path.join(skills_dir, "commit.toml")),
                body[body.find("Skills (") :][:400] if "Skills (" in body else "(no section)",
            )
        )

        # ---- 5. Empty directory: the mechanism survives, the roster says so. ----
        for name in SEEDS:
            path = os.path.join(skills_dir, f"{name}.toml")
            if os.path.exists(path):
                os.remove(path)
        body = prompt_of(root, "p", stub)
        missing = [needle for needle in MECHANISM if needle not in body]
        checks.append(
            (
                "with nothing installed the prompt still teaches how to save one",
                not missing and "Nothing is installed right now" in body,
                f"missing: {missing}; section: "
                + (body[body.find("Skills (") :][:400] if "Skills (" in body else "(none)"),
            )
        )
    finally:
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
    print("\nSKILLS SMOKE TEST PASSED")


if __name__ == "__main__":
    try:
        main()
    finally:
        reap_children()
