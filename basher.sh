#!/usr/bin/env bash
# Basher one-command start.
#
# Usage: ./basher.sh [--splash|...any CLI args]
#
# - puts the Rust toolchain on PATH (rustup installs to ~/.cargo/bin)
# - builds a release binary if missing or if sources are newer than it
# - execs the binary so signals/child shell lifecycle stay intact
#
# The build runs in the script's directory (that is where Cargo.toml lives),
# but the binary is exec'd from the caller's directory: the embedded shell
# starts in Basher's working directory, which must be the directory the user
# launched from — not the repository (task 064).
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "$0")" && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
# Homebrew's rustup keeps the toolchain outside ~/.cargo/bin (only rustup
# itself is linked). Ask rustup where cargo lives so a fresh machine works
# without a manual PATH edit.
if ! command -v cargo >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1; then
    if _cargo_bin="$(rustup which cargo 2>/dev/null)"; then
        export PATH="$(dirname -- "$_cargo_bin"):$PATH"
    fi
fi

BIN="$SCRIPT_DIR/target/release/basher"

if [[ ! -x $BIN ]] || [[ -n $(find "$SCRIPT_DIR/src" "$SCRIPT_DIR/Cargo.toml" -newer "$BIN" -print -quit) ]]; then
    echo "[basher.sh] building release binary..."
    (cd "$SCRIPT_DIR" && cargo build --release)
fi

exec "$BIN" "$@"
