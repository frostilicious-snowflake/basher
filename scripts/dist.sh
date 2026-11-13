#!/usr/bin/env bash
# Basher distribution build (DC-034): one self-contained binary in dist/.
#
# Usage:
#   ./scripts/dist.sh            # host build: Linux x86_64 (glibc) or macOS
#   ./scripts/dist.sh --static   # Linux only: static musl (any x86_64 Linux)
#   ./scripts/dist.sh --macos    # explicit macOS host build (arm64 or x86_64)
#
# The artifact needs nothing on the target machine but the file itself:
# first launch runs the onboarding wizard, and the Open Terminal sidecar
# bootstraps its pinned uv on first use (network + curl required then).
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
# Homebrew's rustup keeps the toolchain outside ~/.cargo/bin (only rustup
# itself is linked). Ask rustup where cargo lives so a fresh machine works
# without a manual PATH edit.
if ! command -v cargo >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1; then
    if _cargo_bin="$(rustup which cargo 2>/dev/null)"; then
        export PATH="$(dirname -- "$_cargo_bin"):$PATH"
    fi
fi

HOST_OS=$(uname -s)
HOST_ARCH=$(uname -m)

STATIC=0
case "${1:-}" in
    "") ;;
    --static) STATIC=1 ;;
    --macos) ;; # explicit host build; the checks below still decide
    *)
        echo "usage: $0 [--static|--macos]" >&2
        exit 1
        ;;
esac

TARGET=""
if [[ $HOST_OS == Darwin ]]; then
    if [[ $STATIC -eq 1 ]]; then
        echo "dist.sh: --static is a Linux-only (musl) build" >&2
        exit 1
    fi
    if [[ $HOST_ARCH != arm64 && $HOST_ARCH != x86_64 ]]; then
        echo "dist.sh: unsupported macOS architecture: $HOST_ARCH" >&2
        exit 1
    fi
    echo "[dist.sh] building macOS release binary ($HOST_ARCH)..."
elif [[ $HOST_OS == Linux ]]; then
    if [[ $HOST_ARCH != x86_64 ]]; then
        echo "dist.sh: this build host is $HOST_ARCH; only x86_64 Linux is supported (DC-034)" >&2
        exit 1
    fi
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
else
    echo "dist.sh: unsupported host $HOST_OS (DC-025)" >&2
    exit 1
fi

cargo build --release $([ -n "$TARGET" ] && echo --target "$TARGET")

mkdir -p dist
cp "target/${TARGET:+$TARGET/}release/basher" dist/basher

SIZE=$(wc -c < dist/basher | tr -d ' ')
echo "[dist.sh] artifact:  $(pwd)/dist/basher (${SIZE} bytes)"
if command -v sha256sum >/dev/null; then
    echo "[dist.sh] sha256:    $(sha256sum dist/basher | cut -d' ' -f1)"
elif command -v shasum >/dev/null; then
    echo "[dist.sh] sha256:    $(shasum -a 256 dist/basher | cut -d' ' -f1)"
fi
if command -v file >/dev/null && [[ $STATIC -eq 1 ]]; then
    echo "[dist.sh] linkage:   $(file -b dist/basher)"
fi
if [[ $HOST_OS == Darwin ]]; then
    echo "[dist.sh] ship it: copy dist/basher to the other Mac, chmod +x, run."
    echo "[dist.sh]          a quarantined download: xattr -d com.apple.quarantine ./basher"
else
    echo "[dist.sh] ship it: copy dist/basher to the other machine, chmod +x, run."
fi
