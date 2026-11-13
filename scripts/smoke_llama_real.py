#!/usr/bin/env python3
"""Real end-to-end smoke for the managed llama.cpp recipe (card 041).

This is the opt-in counterpart to the unit tests: it starts the pinned
`llama-server` with the exact flags Basher uses, waits for `/health`, and asks
the OpenAI-compatible API for a tool call. It never runs in CI.

Usage:
    # use a GGUF you already have
    python3 scripts/smoke_llama_real.py --model /path/to/model.gguf

    # or let it download the smallest curated model (2.6 GB, resumable)
    python3 scripts/smoke_llama_real.py --download

The server binary defaults to dist/llama/current/llama-server (build it with
scripts/build-llama.sh); override with --server or BASHER_LLAMA_SERVER.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

E2B_URL = (
    "https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF/resolve/main/"
    "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf"
)
E2B_BYTES = 2_620_370_976
STARTUP_TIMEOUT = 300


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def download(url: str, destination: str, expected: int) -> None:
    """Resumable download with a Range request (the module's own protocol)."""
    start = os.path.getsize(destination) if os.path.exists(destination) else 0
    if start == expected:
        print(f"already downloaded: {destination}")
        return
    request = urllib.request.Request(url)
    if start:
        request.add_header("Range", f"bytes={start}-")
    mode = "ab" if start else "wb"
    with urllib.request.urlopen(request, timeout=60) as response, open(
        destination, mode
    ) as handle:
        total = int(response.headers.get("Content-Length", "0"))
        if start and response.status != 206:
            start, total = 0, int(response.headers.get("Content-Length", "0"))
            handle.close()
            handle = open(destination, "wb")
        done = start
        last = time.time()
        while True:
            chunk = response.read(1024 * 1024)
            if not chunk:
                break
            handle.write(chunk)
            done += len(chunk)
            if time.time() - last > 2:
                print(f"  {done * 100 // expected}% ({done // 1_000_000} MB)", flush=True)
                last = time.time()
    size = os.path.getsize(destination)
    if size != expected:
        raise SystemExit(f"size mismatch: {size} != {expected}")
    print(f"downloaded {destination}")


def wait_healthy(port: int, deadline: float) -> None:
    url = f"http://127.0.0.1:{port}/health"
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2) as response:
                if response.status == 200:
                    return
        except (urllib.error.URLError, ConnectionError, TimeoutError):
            pass
        time.sleep(0.5)
    raise SystemExit("the server did not become healthy in time")


def post(port: int, path: str, payload: dict, timeout: int = 120) -> dict:
    data = json.dumps(payload).encode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", help="path to a GGUF")
    parser.add_argument("--download", action="store_true", help="fetch the curated E2B")
    parser.add_argument(
        "--server",
        default=os.environ.get("BASHER_LLAMA_SERVER", "dist/llama/current/llama-server"),
    )
    parser.add_argument("--ctx-size", type=int, default=8192)
    parser.add_argument(
        "--tool-timeout",
        type=int,
        default=600,
        help="seconds to wait for the tool call (a weak CPU is slow)",
    )
    args = parser.parse_args()

    model = args.model
    if args.download:
        model = os.path.join(tempfile.gettempdir(), "basher-smoke-gemma-4-E2B.gguf")
        download(E2B_URL, model, E2B_BYTES)
    if not model or not os.path.isfile(model):
        raise SystemExit("give --model PATH or --download")
    if not os.access(args.server, os.X_OK):
        raise SystemExit(f"server binary not found/executable: {args.server}")

    port = free_port()
    log = tempfile.NamedTemporaryFile(prefix="basher-llama-smoke-", suffix=".log", delete=False)
    print(f"starting {args.server} on 127.0.0.1:{port} (log: {log.name})")
    process = subprocess.Popen(
        [
            args.server,
            "--model",
            model,
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--ctx-size",
            str(args.ctx_size),
            "--jinja",
            "--no-webui",
        ],
        stdout=log,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
    )
    try:
        wait_healthy(port, time.time() + STARTUP_TIMEOUT)
        print("health: ok")

        answer = post(
            port,
            "/v1/chat/completions",
            {
                "model": "local",
                "messages": [{"role": "user", "content": "Say hello in one word."}],
                "max_tokens": 16,
            },
        )
        text = answer["choices"][0]["message"].get("content", "")
        print(f"chat: {text.strip()!r}")
        if not text.strip():
            raise SystemExit("empty completion")

        tool = post(
            port,
            "/v1/chat/completions",
            {
                "model": "local",
                "messages": [
                    {
                        "role": "user",
                        "content": "What is the weather in Paris? Use the get_weather tool.",
                    }
                ],
                "tools": [
                    {
                        "type": "function",
                        "function": {
                            "name": "get_weather",
                            "description": "Get the current weather for a city",
                            "parameters": {
                                "type": "object",
                                "properties": {"city": {"type": "string"}},
                                "required": ["city"],
                            },
                        },
                    }
                ],
                "tool_choice": "auto",
                "max_tokens": 64,
            },
            timeout=args.tool_timeout,
        )
        message = tool["choices"][0]["message"]
        calls = message.get("tool_calls") or []
        print(f"tool_calls: {json.dumps(calls)[:200]}")
        if not calls:
            raise SystemExit("the model did not call the tool")
        print("SMOKE OK")
        return 0
    finally:
        process.send_signal(signal.SIGTERM)
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
        log.close()
        print(f"server stopped (log kept at {log.name})")


if __name__ == "__main__":
    sys.exit(main())
