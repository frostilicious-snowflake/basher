#!/usr/bin/env bash
# Basher distribution build (DC-034): one self-contained binary in dist/,
# named for the platform it was built for (DC-059).
#
# Usage:
#   ./scripts/dist.sh            # host build: dist/basher-mac-arm64,
#                                #            dist/basher-mac-x64 or
#                                #            dist/basher-linux-x64
#   ./scripts/dist.sh --static   # Linux only: static musl (any x86_64 Linux)
#   ./scripts/dist.sh --macos    # explicit macOS host build (arm64 or x86_64)
#
# The artifact is named `basher-<os>-<arch>` (DC-059, amended by task 116) —
# `basher-mac-arm64`/`basher-mac-x64` on macOS, `basher-linux-x64` on
# Linux — so a binary always says which system *and architecture* it was
# built for. Windows is built by scripts/dist.ps1 (`basher-windows-arm64.exe`
# and `basher-windows-x64.exe`); this script points there.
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

# The platform suffix in the artifact's name (DC-059). `uname` reports the
# MSYS/MinGW/Cygwin flavours of Windows, so a Git Bash user gets the honest
# pointer to scripts/dist.ps1 instead of "unsupported host".
case "$HOST_OS" in
    Darwin) DIST_OS=mac ;;
    Linux) DIST_OS=linux ;;
    MINGW* | MSYS* | CYGWIN*) DIST_OS=windows ;;
    *)
        echo "dist.sh: unsupported host $HOST_OS (DC-025)" >&2
        exit 1
        ;;
esac

# The architecture suffix in the artifact's name (DC-059, amended by task
# 116): one platform can ship two architectures, so the name carries both.
case "$HOST_ARCH" in
    arm64 | aarch64) DIST_ARCH=arm64 ;;
    x86_64 | amd64) DIST_ARCH=x64 ;;
    *)
        echo "dist.sh: unsupported host architecture: $HOST_ARCH" >&2
        exit 1
        ;;
esac
ARTIFACT="dist/basher-$DIST_OS-$DIST_ARCH"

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
case "$DIST_OS" in
    mac)
        if [[ $STATIC -eq 1 ]]; then
            echo "dist.sh: --static is a Linux-only (musl) build" >&2
            exit 1
        fi
        if [[ $HOST_ARCH != arm64 && $HOST_ARCH != x86_64 ]]; then
            echo "dist.sh: unsupported macOS architecture: $HOST_ARCH" >&2
            exit 1
        fi
        echo "[dist.sh] building macOS release binary ($HOST_ARCH) -> $ARTIFACT..."
        ;;
    linux)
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
            echo "[dist.sh] building static musl binary -> $ARTIFACT..."
        else
            echo "[dist.sh] building release binary (glibc) -> $ARTIFACT..."
        fi
        ;;
    windows)
        echo "dist.sh: Windows is built by scripts/dist.ps1, not this script (task 116)." >&2
        echo "        run it from a plain PowerShell:" >&2
        echo "            powershell -NoProfile -ExecutionPolicy Bypass -File scripts/dist.ps1" >&2
        echo "        it sets up the MSVC environment and LLVM clang itself, and" >&2
        echo "        produces dist/basher-windows-arm64.exe and dist/basher-windows-x64.exe" >&2
        echo "        with their sha256s." >&2
        exit 1
        ;;
esac

cargo build --release $([ -n "$TARGET" ] && echo --target "$TARGET")

mkdir -p dist
cp "target/${TARGET:+$TARGET/}release/basher" "$ARTIFACT"

SIZE=$(wc -c < "$ARTIFACT" | tr -d ' ')
echo "[dist.sh] artifact:  $(pwd)/$ARTIFACT (${SIZE} bytes)"
if command -v sha256sum >/dev/null; then
    echo "[dist.sh] sha256:    $(sha256sum "$ARTIFACT" | cut -d' ' -f1)"
elif command -v shasum >/dev/null; then
    echo "[dist.sh] sha256:    $(shasum -a 256 "$ARTIFACT" | cut -d' ' -f1)"
fi
if command -v file >/dev/null; then
    echo "[dist.sh] platform:  $(file -b "$ARTIFACT")"
fi
if [[ $DIST_OS == mac ]]; then
    echo "[dist.sh] ship it: copy $(basename "$ARTIFACT") to the other Mac, chmod +x, run."
    echo "[dist.sh]          a quarantined download: xattr -d com.apple.quarantine ./$(basename "$ARTIFACT")"
else
    echo "[dist.sh] ship it: copy $(basename "$ARTIFACT") to the other machine, chmod +x, run."
fi
