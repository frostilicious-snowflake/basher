#!/usr/bin/env bash
# Build Basher's own llama.cpp server (card 041).
#
# We do not download ggml-org's release binaries: the pinned source commit is
# built here with only `llama-server`, no toolkit, no system OpenSSL, no
# OpenMP, and no `-march=native` (unless asked). The artifact is embedded into
# the Basher binary for development/testing (see build.rs); release packaging
# (DMG/deb/MSI) will install it instead.
#
# Usage:
#   ./scripts/build-llama.sh                 # portable x86-64-v3 Linux build
#   ./scripts/build-llama.sh --baseline v2   # older CPUs (SSE4.2, no AVX2)
#   ./scripts/build-llama.sh --native        # this machine only (fastest dev)
#   ./scripts/build-llama.sh --clean
#
# Requirements: curl, tar, a C/C++ toolchain, and CMake >= 3.14.
# The output lands in dist/llama/<commit>/<platform>/ (dist/ is gitignored),
# with a `current` symlink used by build.rs for the embedded development build.
set -euo pipefail

cd "$(dirname "$0")/.."

# Pinned upstream source. The commit is the one tagged b12345 (2026-11-13).
# The SHA-256 pins the GitHub source tarball; bump both together, deliberately.
PIN_COMMIT=2a4daf0e08d6a9b6993ee0d4a9a3cfc35a6f405c
PIN_COMMIT_SHORT=2a4daf0e
PIN_BUILD=12345
PIN_SHA256=1adacb8222a4c6a47c02fa16a0623626051c726385f1b96b9da4c700865d83a9

BASELINE=v3
CLEAN=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --baseline)
            if [[ $# -lt 2 ]]; then
                echo "build-llama.sh: --baseline needs a value (v2 or v3)" >&2
                exit 1
            fi
            BASELINE=$2
            shift 2
            ;;
        --baseline=*)
            BASELINE=${1#--baseline=}
            shift
            ;;
        --native)
            BASELINE=native
            shift
            ;;
        --clean)
            CLEAN=1
            shift
            ;;
        -h|--help)
            sed -n '2,17p' "$0"
            exit 0
            ;;
        *)
            echo "build-llama.sh: unknown argument: $1" >&2
            exit 1
            ;;
    esac
done
case "$BASELINE" in
    v2|v3|native) ;;
    *)
        echo "build-llama.sh: baseline must be v2, v3 or native (got $BASELINE)" >&2
        exit 1
        ;;
esac

if [[ -z ${CMAKE:-} ]]; then
    CMAKE=$(command -v cmake || true)
fi
if [[ -z $CMAKE ]]; then
    echo "build-llama.sh: cmake not found; install CMake >= 3.14 or set CMAKE=/path/to/cmake" >&2
    exit 1
fi
if ! command -v curl >/dev/null; then
    echo "build-llama.sh: curl is required to fetch the pinned source" >&2
    exit 1
fi

UNAME_S=$(uname -s)
UNAME_M=$(uname -m)
case "$UNAME_S/$UNAME_M" in
    Linux/x86_64)   PLATFORM=linux-x64 ;;
    Linux/aarch64)  PLATFORM=linux-arm64 ;;
    Darwin/arm64)   PLATFORM=macos-arm64 ;;
    Darwin/x86_64)  PLATFORM=macos-x64 ;;
    *)
        echo "build-llama.sh: unsupported host $UNAME_S/$UNAME_M" >&2
        echo "                Windows: use scripts/build-llama.ps1" >&2
        exit 1
        ;;
esac

JOBS=$( (command -v nproc >/dev/null && nproc) || (command -v sysctl >/dev/null && sysctl -n hw.ncpu) || echo 4 )

CACHE=dist/llama-cache
TARBALL=$CACHE/llama-$PIN_COMMIT.tar.gz
SRC=$CACHE/llama-$PIN_COMMIT
BUILD=dist/llama-build/$PIN_COMMIT-$PLATFORM-$BASELINE
OUT=dist/llama/$PIN_COMMIT/$PLATFORM

sha256_file() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

mkdir -p "$CACHE"
if [[ ! -f $TARBALL ]]; then
    echo "[build-llama] fetching llama.cpp $PIN_COMMIT"
    curl -LsSf "https://github.com/ggml-org/llama.cpp/archive/$PIN_COMMIT.tar.gz" -o "$TARBALL.part"
    mv "$TARBALL.part" "$TARBALL"
fi
GOT=$(sha256_file "$TARBALL")
if [[ $GOT != "$PIN_SHA256" ]]; then
    echo "build-llama.sh: source checksum mismatch" >&2
    echo "  expected $PIN_SHA256" >&2
    echo "  got      $GOT" >&2
    exit 1
fi

if [[ ! -d $SRC ]]; then
    mkdir -p "$SRC"
    tar -xzf "$TARBALL" -C "$SRC" --strip-components=1
fi

if [[ $CLEAN -eq 1 ]]; then
    rm -rf "$BUILD"
fi
mkdir -p "$BUILD"

CMAKE_ARGS=(
    -DCMAKE_BUILD_TYPE=Release
    -DBUILD_SHARED_LIBS=OFF
    -DLLAMA_BUILD_COMMON=ON
    -DLLAMA_BUILD_SERVER=ON
    # llama-server lives under tools/, so the tools tree must be configured.
    # Only the llama-server target is built below.
    -DLLAMA_BUILD_TOOLS=ON
    -DLLAMA_BUILD_APP=OFF
    -DLLAMA_BUILD_EXAMPLES=OFF
    -DLLAMA_BUILD_TESTS=OFF
    -DLLAMA_OPENSSL=OFF
    -DLLAMA_USE_PREBUILT_UI=OFF
    -DGGML_OPENMP=OFF
    -DGGML_BACKEND_DL=OFF
    -DGGML_CPU_ALL_VARIANTS=OFF
    -DGGML_CCACHE=OFF
    # The source checkout lives inside Basher's git tree, so without these
    # llama.cpp's build-info picks up Basher's HEAD instead of its own pin.
    -DLLAMA_BUILD_NUMBER=$PIN_BUILD
    -DLLAMA_BUILD_COMMIT=$PIN_COMMIT_SHORT
)

CPU_FLAGS=""
LINK_FLAGS=""

# ggml enables every x86 feature it knows about when GGML_NATIVE=OFF (its
# INS_ENB logic is ON unless GGML_NATIVE_DEFAULT itself is OFF). v3 is therefore
# the default set; v2 must switch the AVX family off explicitly.
x86_portable_features() {
    case "$BASELINE" in
        v2)
            CMAKE_ARGS+=(
                -DGGML_SSE42=ON
                -DGGML_AVX=OFF
                -DGGML_AVX2=OFF
                -DGGML_AVX_VNNI=OFF
                -DGGML_AVX512=OFF
                -DGGML_FMA=OFF
                -DGGML_F16C=OFF
                -DGGML_BMI2=OFF
            )
            ;;
        v3)
            # ggml's defaults already enable SSE4.2/AVX/AVX2/FMA/F16C/BMI2.
            ;;
    esac
}

case "$PLATFORM" in
    linux-x64)
        if [[ $BASELINE != native ]]; then
            CMAKE_ARGS+=(-DGGML_NATIVE=OFF)
            x86_portable_features
            CPU_FLAGS="-march=x86-64-$BASELINE -mtune=generic"
        fi
        # Keep libstdc++/libgcc inside the binary; libc stays dynamic (glibc
        # 2.34 baseline, matching the rest of Basher's release build).
        LINK_FLAGS="-static-libstdc++ -static-libgcc"
        ;;
    linux-arm64)
        if [[ $BASELINE != native ]]; then
            CMAKE_ARGS+=(-DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8-a)
        fi
        LINK_FLAGS="-static-libstdc++ -static-libgcc"
        ;;
    macos-arm64)
        if [[ $BASELINE != native ]]; then
            CMAKE_ARGS+=(-DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8-a)
        fi
        ;;
    macos-x64)
        if [[ $BASELINE != native ]]; then
            CMAKE_ARGS+=(-DGGML_NATIVE=OFF)
            x86_portable_features
            # Apple clang does not accept -march=x86-64-vN on all versions;
            # ggml's per-feature flags above are enough.
        fi
        ;;
esac
if [[ -n $CPU_FLAGS ]]; then
    CMAKE_ARGS+=(
        "-DCMAKE_C_FLAGS_RELEASE=-O3 -DNDEBUG $CPU_FLAGS"
        "-DCMAKE_CXX_FLAGS_RELEASE=-O3 -DNDEBUG $CPU_FLAGS"
    )
fi
if [[ -n $LINK_FLAGS ]]; then
    CMAKE_ARGS+=("-DCMAKE_EXE_LINKER_FLAGS=$LINK_FLAGS")
fi

echo "[build-llama] configuring ($PLATFORM, baseline $BASELINE)"
"$CMAKE" -S "$SRC" -B "$BUILD" "${CMAKE_ARGS[@]}"
echo "[build-llama] building llama-server with $JOBS jobs"
"$CMAKE" --build "$BUILD" --target llama-server -j "$JOBS"

BIN=$BUILD/bin/llama-server
[[ -f $BIN ]] || BIN=$BUILD/bin/Release/llama-server
[[ -f $BIN ]] || BIN=$BUILD/bin/llama-server.exe
[[ -f $BIN ]] || BIN=$BUILD/bin/Release/llama-server.exe
if [[ ! -f $BIN ]]; then
    echo "build-llama.sh: build finished but llama-server was not found under $BUILD/bin" >&2
    exit 1
fi

mkdir -p "$OUT"
cp "$BIN" "$OUT/$(basename "$BIN")"
if command -v strip >/dev/null; then
    if [[ $PLATFORM == macos-* ]]; then
        strip -x "$OUT/$(basename "$BIN")" 2>/dev/null || true
    else
        strip "$OUT/$(basename "$BIN")" 2>/dev/null || true
    fi
fi
cp "$SRC/LICENSE" "$OUT/LICENSE"
{
    echo "llama.cpp commit: $PIN_COMMIT"
    echo "source sha256:    $PIN_SHA256"
    echo "platform:         $PLATFORM"
    echo "cpu baseline:     $BASELINE"
    echo "built:            $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/BUILD-INFO"
sha256_file "$OUT/$(basename "$BIN")" > "$OUT/$(basename "$BIN").sha256"

rm -f dist/llama/current
# Relative to dist/llama/, so `current/llama-server` resolves.
ln -s "$PIN_COMMIT/$PLATFORM" dist/llama/current

echo "[build-llama] artifact: $OUT/$(basename "$BIN") ($(wc -c < "$OUT/$(basename "$BIN")") bytes)"
echo "[build-llama] sha256:   $(cat "$OUT/$(basename "$BIN").sha256")"
if command -v file >/dev/null; then
    echo "[build-llama] file:     $(file -b "$OUT/$(basename "$BIN")")"
fi
