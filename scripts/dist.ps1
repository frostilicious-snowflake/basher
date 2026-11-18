# dist.ps1 — Basher distribution build for Windows (DC-034, DC-059).
#
# One documented command produces both Windows artifacts with their SHA-256
# hashes, from a **plain** PowerShell — the script sets up the toolchain
# itself, so neither the MSVC environment nor clang needs to be on PATH:
#
#     powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dist.ps1
#
# It finds the Visual Studio installation through vswhere (newest install
# with the C++ workload), runs the matching `vcvarsall.bat <arch>` in a child
# `cmd` per target (so this shell is untouched), and puts LLVM's clang on
# the child's PATH — `ring`'s build script shells out to clang, so a plain
# cargo without both fails early with `failed to find tool "clang"`.
#
# Artifacts (DC-059, amended): dist\basher-windows-arm64.exe and
# dist\basher-windows-x64.exe, each printed with its size and sha256.
#
# Prerequisites: Rust (rustup), the Visual Studio 2022 Build Tools with the
# C++ workload ("Desktop development with C++"), and LLVM. The script fails
# loudly, naming the missing prerequisite.

$ErrorActionPreference = "Stop"

function Fail([string]$What) {
    Write-Host "dist.ps1: $What" -ForegroundColor Red
    exit 1
}

# Work from the repo root (the script lives in scripts/).
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# --- 1. Rust ---------------------------------------------------------------
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) {
    Fail "cargo is not on PATH — install the Rust toolchain (https://rustup.rs)"
}
$Rustup = Get-Command rustup -ErrorAction SilentlyContinue
if (-not $Rustup) {
    Fail "rustup is not on PATH — install the Rust toolchain (https://rustup.rs)"
}
$CargoDir = Split-Path $cargo.Source -Parent

# --- 2. Visual Studio, through vswhere -------------------------------------
$Vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $Vswhere)) {
    Fail "vswhere.exe not found at '$Vswhere' — install the Visual Studio 2022 Build Tools (C++ workload)"
}
$VsInstall = & $Vswhere -latest -products * `
    -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
    -property installationPath
if (-not $VsInstall) {
    Fail "no Visual Studio installation with the C++ workload (Microsoft.VisualStudio.Component.VC.Tools.x86.x64) was found — install the VS 2022 Build Tools with 'Desktop development with C++'"
}
$Vcvars = Join-Path $VsInstall "VC\Auxiliary\Build\vcvarsall.bat"
if (-not (Test-Path $Vcvars)) {
    Fail "vcvarsall.bat not found at '$Vcvars' — the C++ workload appears incomplete"
}
Write-Host "[dist.ps1] Visual Studio: $VsInstall"

# --- 3. LLVM's clang (ring's build script shells out to it) ----------------
$ClangDir = $null
if ($env:BASHER_LLVM) {
    if (Test-Path (Join-Path $env:BASHER_LLVM "clang.exe")) { $ClangDir = $env:BASHER_LLVM }
    else { Fail "BASHER_LLVM='$env:BASHER_LLVM' does not contain clang.exe" }
}
if (-not $ClangDir) {
    $clang = Get-Command clang -ErrorAction SilentlyContinue
    if ($clang) { $ClangDir = Split-Path $clang.Source -Parent }
}
if (-not $ClangDir) {
    $Default = "C:\Program Files\LLVM\bin"
    if (Test-Path (Join-Path $Default "clang.exe")) { $ClangDir = $Default }
}
if (-not $ClangDir) {
    Fail "clang not found — install LLVM (https://llvm.org) so it lands in 'C:\Program Files\LLVM\bin', put it on PATH, or set BASHER_LLVM to its bin directory"
}
Write-Host "[dist.ps1] clang:         $ClangDir"

# --- 4. The two targets ------------------------------------------------------
$HostTriple = (& rustc -vV | Where-Object { $_ -match '^host: ' }) -replace '^host: ', ''
if ($HostTriple -ne "aarch64-pc-windows-msvc" -and $HostTriple -ne "x86_64-pc-windows-msvc") {
    Fail "unexpected Rust host '$HostTriple' — this script builds aarch64-pc-windows-msvc and x86_64-pc-windows-msvc"
}
$Targets = @("aarch64-pc-windows-msvc", "x86_64-pc-windows-msvc")
$Installed = & $Rustup.Source target list --installed | ForEach-Object { $_.Trim() }
foreach ($t in $Targets) {
    if ($Installed -notcontains $t) {
        Fail "rustup target '$t' is not installed — run: rustup target add $t"
    }
}

# --- 5. Build each target in a child cmd with its own vcvars environment ----
function Build-Target([string]$Triple, [string]$VcArch, [string]$Name) {
    Write-Host "[dist.ps1] building $Triple -> dist\$Name ..."
    $Bat = Join-Path $env:TEMP "basher-dist-$PID-$Triple.bat"
    $Lines = @(
        "@echo off",
        "setlocal",
        "set `"PATH=$ClangDir;$CargoDir;%PATH%`"",
        "call `"$Vcvars`" $VcArch",
        "if errorlevel 1 exit /b 1",
        "`"$($cargo.Source)`" build --release --target $Triple"
    )
    # OEM, not ascii: cmd.exe reads batch files in the active codepage, so a
    # non-ASCII install path (C:\Users\José\...) survives into the child's PATH.
    Set-Content -Path $Bat -Value $Lines -Encoding OEM
    try {
        & cmd.exe /c "`"$Bat`""
        $code = $LASTEXITCODE
    } finally {
        Remove-Item $Bat -ErrorAction SilentlyContinue
    }
    if ($code -ne 0) {
        Fail "cargo build failed for $Triple (exit $code)"
    }
    $Built = Join-Path $Root "target\$Triple\release\basher.exe"
    if (-not (Test-Path $Built)) {
        Fail "the build finished but '$Built' is missing"
    }
    New-Item -ItemType Directory -Force -Path (Join-Path $Root "dist") | Out-Null
    $Out = Join-Path $Root "dist\$Name"
    Copy-Item $Built $Out -Force
    $Hash = (Get-FileHash -Algorithm SHA256 $Out).Hash
    $Size = (Get-Item $Out).Length
    Write-Host ""
    Write-Host "[dist.ps1] artifact:  $Out ($Size bytes)"
    Write-Host "[dist.ps1] sha256:    $Hash"
}

# vcvarsall arch per target: the host build uses its native environment, the
# other one is cross-built from the x64 (or arm64) environment.
if ($HostTriple -eq "aarch64-pc-windows-msvc") {
    Build-Target "aarch64-pc-windows-msvc" "arm64" "basher-windows-arm64.exe"
    Build-Target "x86_64-pc-windows-msvc"  "x64"   "basher-windows-x64.exe"
} else {
    Build-Target "x86_64-pc-windows-msvc"  "x64"   "basher-windows-x64.exe"
    Build-Target "aarch64-pc-windows-msvc" "arm64" "basher-windows-arm64.exe"
}

Write-Host ""
Write-Host "[dist.ps1] done. Copy the .exe to the other machine (check the sha256)."
Write-Host "[dist.ps1] the binary is unsigned: on first run SmartScreen offers 'More info' -> 'Run anyway',"
Write-Host "[dist.ps1] and 'Unblock-File .\basher-windows-x64.exe' clears the zone marker (README, Distributing)."
