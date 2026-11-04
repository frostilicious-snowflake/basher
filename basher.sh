#!/usr/bin/env bash
# Basher one-command start.
#
# Usage: ./basher.sh [--splash|...any CLI args]
#
# - puts the Rust toolchain on PATH (rustup installs to ~/.cargo/bin)
# - builds a release binary if missing or if sources are newer than it
# - execs the binary so signals/child shell lifecycle stay intact
set -euo pipefail

cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"

BIN=target/release/basher

if [[ ! -x $BIN ]] || [[ -n $(find src Cargo.toml -newer "$BIN" -print -quit) ]]; then
    echo "[basher.sh] building release binary..."
    cargo build --release
fi

exec "$BIN" "$@"
