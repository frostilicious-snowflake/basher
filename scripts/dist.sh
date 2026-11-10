#!/usr/bin/env bash
# Basher distribution build (DC-034): one self-contained binary in dist/.
#
# Usage:
#   ./scripts/dist.sh            # dist/basher — glibc build (recent distros)
#   ./scripts/dist.sh --static   # dist/basher — static musl build (any x86_64 Linux)
#
# The artifact needs nothing on the target machine but the file itself:
# first launch runs the onboarding wizard, and the Open Terminal sidecar
# bootstraps its pinned uv on first use (network + curl required then).
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

STATIC=0
if [[ ${1:-} == "--static" ]]; then
    STATIC=1
elif [[ -n ${1:-} ]]; then
    echo "usage: $0 [--static]" >&2
    exit 1
fi

if [[ $(uname -m) != x86_64 ]]; then
    echo "dist.sh: this build host is $(uname -m); only x86_64 is supported (DC-034)" >&2
    exit 1
fi

TARGET=""
if [[ $STATIC -eq 1 ]]; then
    TARGET=x86_64-unknown-linux-musl
    if ! rustup target list --installed | grep -qx "$TARGET"; then
        echo "dist.sh: rustup target $TARGET is not installed" >&2
        echo "        run: rustup target add $TARGET" >&2
        exit 1
    fi
    echo "[dist.sh] building static musl binary..."
else
    echo "[dist.sh] building release binary (glibc)..."
fi

cargo build --release $([ -n "$TARGET" ] && echo --target "$TARGET")

mkdir -p dist
cp "target/${TARGET:+$TARGET/}release/basher" dist/basher

echo "[dist.sh] artifact:  $(pwd)/dist/basher ($(stat -c%s dist/basher) bytes)"
if command -v sha256sum >/dev/null; then
    echo "[dist.sh] sha256:    $(sha256sum dist/basher | cut -d' ' -f1)"
fi
if command -v file >/dev/null && [[ $STATIC -eq 1 ]]; then
    echo "[dist.sh] linkage:   $(file -b dist/basher)"
fi
echo "[dist.sh] ship it: copy dist/basher to the other machine, chmod +x, run."
