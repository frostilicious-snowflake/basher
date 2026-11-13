# Build Basher's own llama.cpp server on Windows (card 041, DC-053).
#
# The counterpart of scripts/build-llama.sh: the pinned upstream source is
# built here with only `llama-server`, no toolkit, no system OpenSSL, no
# OpenMP, and no `-march=native` (unless asked). The artifact is embedded into
# the Basher binary for development/testing (see build.rs); release packaging
# (MSI) will install it instead.
#
# Usage:
#   pwsh scripts/build-llama.ps1                 # portable x86-64-v3 build
#   pwsh scripts/build-llama.ps1 -Baseline v2    # older CPUs (SSE4.2, no AVX2)
#   pwsh scripts/build-llama.ps1 -Baseline native
#   pwsh scripts/build-llama.ps1 -Clean
#
# Requirements: CMake >= 3.14 with an MSVC toolchain (Visual Studio Build
# Tools), and Windows 10+ for curl.exe/tar.exe.

#Requires -Version 5.1
[CmdletBinding()]
param(
    [ValidateSet('v2', 'v3', 'native')]
    [string]$Baseline = 'v3',
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

# Pinned upstream source: the commit tagged b12345. Bump together with
# src/sidecar/llamacpp.rs (LLAMACPP_COMMIT / LLAMACPP_BUILD).
$PinCommit = '2a4daf0e08d6a9b6993ee0d4a9a3cfc35a6f405c'
$PinCommitShort = '2a4daf0e'
$PinBuild = '12345'
$PinSha256 = '1adacb8222a4c6a47c02fa16a0623626051c726385f1b96b9da4c700865d83a9'

if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
    throw 'cmake not found; install CMake >= 3.14 (with MSVC) and retry'
}

$Platform = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'windows-x64' }
    'ARM64' { 'windows-arm64' }
    default { throw "unsupported Windows architecture: $env:PROCESSOR_ARCHITECTURE" }
}
$Jobs = if ($env:NUMBER_OF_PROCESSORS) { [int]$env:NUMBER_OF_PROCESSORS } else { 4 }

$Cache = 'dist/llama-cache'
$Tarball = Join-Path $Cache "llama-$PinCommit.tar.gz"
$Src = Join-Path $Cache "llama-$PinCommit"
$Build = "dist/llama-build/$PinCommit-$Platform-$Baseline"
$Out = "dist/llama/$PinCommit/$Platform"

New-Item -ItemType Directory -Force -Path $Cache | Out-Null
if (-not (Test-Path $Tarball)) {
    Write-Host "[build-llama] fetching llama.cpp $PinCommit"
    & curl.exe -LsSf "https://github.com/ggml-org/llama.cpp/archive/$PinCommit.tar.gz" -o "$Tarball.part"
    if ($LASTEXITCODE -ne 0) { throw 'source download failed' }
    Move-Item "$Tarball.part" $Tarball
}
$hash = (Get-FileHash -Algorithm SHA256 $Tarball).Hash.ToLowerInvariant()
if ($hash -ne $PinSha256) {
    throw "source checksum mismatch: expected $PinSha256, got $hash"
}
if (-not (Test-Path $Src)) {
    New-Item -ItemType Directory -Force -Path $Src | Out-Null
    & tar.exe -xzf $Tarball -C $Src --strip-components=1
    if ($LASTEXITCODE -ne 0) { throw 'source extraction failed' }
}

if ($Clean -and (Test-Path $Build)) { Remove-Item -Recurse -Force $Build }
New-Item -ItemType Directory -Force -Path $Build | Out-Null

$cmakeArgs = @(
    '-DCMAKE_BUILD_TYPE=Release',
    '-DBUILD_SHARED_LIBS=OFF',
    '-DLLAMA_BUILD_COMMON=ON',
    '-DLLAMA_BUILD_SERVER=ON',
    # llama-server lives under tools/, so the tools tree must be configured.
    '-DLLAMA_BUILD_TOOLS=ON',
    '-DLLAMA_BUILD_APP=OFF',
    '-DLLAMA_BUILD_EXAMPLES=OFF',
    '-DLLAMA_BUILD_TESTS=OFF',
    '-DLLAMA_OPENSSL=OFF',
    '-DLLAMA_USE_PREBUILT_UI=OFF',
    '-DGGML_OPENMP=OFF',
    '-DGGML_BACKEND_DL=OFF',
    '-DGGML_CPU_ALL_VARIANTS=OFF',
    '-DGGML_CCACHE=OFF',
    # The checkout lives inside Basher's git tree; pin llama.cpp's own info.
    "-DLLAMA_BUILD_NUMBER=$PinBuild",
    "-DLLAMA_BUILD_COMMIT=$PinCommitShort"
)

if ($Baseline -ne 'native') {
    $cmakeArgs += '-DGGML_NATIVE=OFF'
    if ($Platform -eq 'windows-arm64') {
        $cmakeArgs += '-DGGML_CPU_ARM_ARCH=armv8-a'
    } elseif ($Baseline -eq 'v2') {
        # MSVC has no -march; ggml's per-feature flags select the baseline.
        $cmakeArgs += @(
            '-DGGML_SSE42=ON',
            '-DGGML_AVX=OFF',
            '-DGGML_AVX2=OFF',
            '-DGGML_AVX_VNNI=OFF',
            '-DGGML_AVX512=OFF',
            '-DGGML_FMA=OFF',
            '-DGGML_F16C=OFF',
            '-DGGML_BMI2=OFF'
        )
    }
}

Write-Host "[build-llama] configuring ($Platform, baseline $Baseline)"
& cmake -S $Src -B $Build @cmakeArgs
if ($LASTEXITCODE -ne 0) { throw 'cmake configure failed' }
Write-Host "[build-llama] building llama-server with $Jobs jobs"
& cmake --build $Build --target llama-server --config Release -j $Jobs
if ($LASTEXITCODE -ne 0) { throw 'cmake build failed' }

$bin = Join-Path $Build 'bin/Release/llama-server.exe'
if (-not (Test-Path $bin)) { $bin = Join-Path $Build 'bin/llama-server.exe' }
if (-not (Test-Path $bin)) { throw "llama-server.exe not found under $Build/bin" }

New-Item -ItemType Directory -Force -Path $Out | Out-Null
Copy-Item $bin (Join-Path $Out 'llama-server.exe') -Force
Copy-Item (Join-Path $Src 'LICENSE') (Join-Path $Out 'LICENSE') -Force
@(
    "llama.cpp commit: $PinCommit"
    "source sha256:    $PinSha256"
    "platform:         $Platform"
    "cpu baseline:     $Baseline"
    "built:            $((Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))"
) | Set-Content (Join-Path $Out 'BUILD-INFO')
(Get-FileHash -Algorithm SHA256 (Join-Path $Out 'llama-server.exe')).Hash.ToLowerInvariant() |
    Set-Content (Join-Path $Out 'llama-server.exe.sha256')

# build.rs looks for dist/llama/current/llama-server.exe. Symlinks need
# elevation on Windows, so mirror the platform directory instead.
$Current = 'dist/llama/current'
if (Test-Path $Current) { Remove-Item -Recurse -Force $Current }
Copy-Item $Out $Current -Recurse -Force

Write-Host "[build-llama] artifact: $Out/llama-server.exe"
