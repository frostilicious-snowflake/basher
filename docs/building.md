# Building and distributing

Prerequisites, the build, the Windows alpha path, first launch, and how to ship a single self-contained binary.

## Getting Started

### Prerequisites

- **Platforms**: Linux (tier 1) and macOS (tier 2) are the daily drivers;
  Windows (x64/ARM64) is **alpha** — see [Windows](#windows)
- Rust toolchain (latest stable) — on macOS a rustup install (Homebrew or
  rustup.rs) is enough; `./basher.sh` resolves the toolchain even when it is
  not on `PATH`
- A working shell (`bash`, `zsh`, etc.) — macOS uses `/bin/zsh` by default
- An OpenAI API key (or compatible endpoint) — optional: you can also run a **local model** with no key (see Building), or disable AI entirely
- No build step and no toolchain for the local model: Basher downloads the official llama.cpp build for your GPU

### Building

```bash
git clone <repo-url>
cd basher
cargo build --release
```

To use the **local model** (`llm.mode: native`) no build step is needed:
Basher detects your GPU, downloads the matching **official** llama.cpp release
archive (Metal on macOS, Vulkan on Linux/Windows, CPU when there is no GPU) and
runs it in place. The wizard's AI step and `:settings` do the download (13–38
MB, digest-verified, resumable and cancellable) — `cargo build --release` alone
never needs CMake, and a machine without a GPU still works on the CPU build.
Before either download starts, Basher checks that the destination filesystem
can hold the artifact plus a small margin and **refuses up front** with the
exact shortfall when it cannot (a host that cannot report its free space is
never refused), so a full disk fails fast rather than after the transfer
(DC-115).
The curated **GGUF models** (2.6–6.6 GB) live under the state directory's
`llama/models/` (`~/Library/Application Support/basher/llama/models` on macOS)
and are downloaded on demand; `:settings`' local-model section has a **Cached
models** row that shows the size on disk and clears every cached model file —
complete GGUFs and the `.part` files of interrupted downloads alike — behind a
two-Enter confirmation, so multi-gigabyte files never need `rm` by hand
(task 094, DC-081).

```bash
./scripts/build-llama.sh        # Linux/macOS (scripts/build-llama.ps1 on Windows)
cargo build --release
```

A plain `cargo build --release` still works without it (an empty stub is embedded), so every other mode is unaffected — only `native` reports the server as unavailable. Release packaging (DMG/deb/MSI) bundles a `llama-server` next to the executable instead of embedding it, so the embed can be replaced without touching the sidecar.

The same command builds on macOS too (Apple Silicon and Intel), and `cargo
test` is the gate it runs against. The terminal core uses your `$SHELL` as an
interactive login shell, so on macOS it runs zsh in a PTY, and the cwd,
journal, HUD and sidecar seams resolve through `libc`/`libproc` rather than
procfs (DC-056).

#### Windows

> **Alpha.** Windows 11 (x64 and ARM64) compiles, runs and passes its unit
> tests, but it is the least-tested platform: the POSIX smoke suites are re-run
> there by hand, and there is no CI for it yet (card 117). Expect rough edges,
> and report what you hit.

The build needs the **MSVC
toolchain** *and* **LLVM's `clang` on `PATH`** — `ring`'s build script shells
out to `clang`, so a plain `cargo` without the Visual Studio environment fails
early with `failed to find tool "clang"`. The supported one-command path is
`scripts/dist.ps1`: it finds the Visual Studio installation through
`vswhere`, sets up the MSVC environment in a child `cmd` per target (so the
shell is untouched) and puts LLVM's `clang` on the build's `PATH`, so it runs
from a **plain** PowerShell:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dist.ps1
```

It builds both artifacts (`dist\basher-windows-arm64.exe` and
`dist\basher-windows-x64.exe`) and prints their SHA-256 hashes (see
[Distributing to another machine](#distributing-to-another-machine)). With
both in the environment a plain build works for either target — from a Visual
Studio Developer PowerShell:

```powershell
cargo build --release                            # aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

Run `basher.exe` in **Windows Terminal** — it is required, not a
recommendation: Basher drives the console through ConPTY and Windows Terminal
is the tested host; `cmd.exe`'s own window (the legacy console) is a
different, untested console that may not render the alternate screen
correctly. The embedded shell is **PowerShell**: `pwsh.exe` (PowerShell 7) when
it is on `PATH`, otherwise Windows PowerShell 5.1, spawned through ConPTY. The
status strip's directory follows `Set-Location`, because the shell reports its
cwd over OSC 7 (task 062). If no PowerShell is found, Basher falls back to
`cmd.exe`, which reports no cwd — the strip's directory stays blank there
rather than showing a wrong path.

`scripts/smoke_windows.py` is the Windows counterpart of the POSIX smoke
harnesses: it drives the built binary inside a real ConPTY and checks that the
app starts in the alternate screen, that the PowerShell prompt renders, that a
typed command runs and its output arrives, that a resize does not break the
session, that a full-screen app (Git for Windows' `vim`) receives keys and
writes its file, and that quitting restores the console:

```powershell
uv run --with pywinpty python scripts/smoke_windows.py
```

Mouse reporting is not covered by it yet.

On Windows the user's shell is **PowerShell** (through ConPTY) while the
assistant's own commands run in the sidecar's `cmd.exe` — upstream offers no
PowerShell option — so the dialect travels in the request context, and the
Windows "not found" messages route back to the assistant exactly as bash's does
(cards 062/114). Binaries ship unsigned, so SmartScreen warns on first run — see
[Distributing to another machine](#distributing-to-another-machine).

### Running

One command — `basher.sh` handles the toolchain PATH, builds if the binary is stale, and passes all arguments through:

```bash
./basher.sh            # build-if-stale, then start Basher
./basher.sh --splash   # replay the splash screen
./basher.sh --wizard   # open the onboarding wizard (pre-filled)
```

### First Launch

On first launch (no config file yet), a short splash plays and Basher runs an onboarding wizard with four steps. (The splash's wordmark settles into the startup banner only when the banner will actually follow — on a first launch the wizard takes the screen, so the splash ends on the centred art; DC-057.) Afterwards the `BASHER` wordmark sits above your prompt as a startup banner (every launch by default; `ui.banner`):

1. Welcome
2. LLM — mode (your own endpoint / Basher's local model / no AI), and the mode's own fields: endpoint, API key, model, context size
3. Tools — web search and page fetching: **one row each**, `←`/`→` turns it on or off, `Enter` opens the guided setup (connect to one you run, install a private one, or turn it off)
4. Review — confirm, which saves `~/.config/basher/config.json`

Every screen works the same way: **Enter continues** (it commits the field you are on), `←`/`→` change a value, `↑`/`↓` move between rows, and `Esc` goes back one step. Each screen ends with an explicit `▸ Continue` row, and text fields are drawn in brackets — type into them directly.

Pressing **Skip** on the Welcome screen finishes with AI disabled (all other settings keep their defaults) and saves the config, so the wizard does not run again. Aborting (Esc / Ctrl+C / Ctrl+Q) saves nothing, and the next launch re-runs the wizard.

You can reopen the wizard any time with `./basher.sh --wizard`, or — after setup — use the single-page settings panel via `:settings` (hot-reloads on Save).

## Distributing to another machine

Basher ships as a **single self-contained binary** — no Rust toolchain, no system packages, no build step on the target (DC-034):

```bash
./scripts/dist.sh            # host build → dist/basher-mac-arm64, dist/basher-mac-x64
                             #            or dist/basher-linux-x64
./scripts/dist.sh --static   # Linux only: static musl build (any x86_64 Linux)
./scripts/dist.sh --macos    # explicit macOS host build
```

On Windows the counterpart is `scripts/dist.ps1` — it sets up the MSVC
environment and LLVM `clang` itself, builds **both** Windows artifacts, and
prints a SHA-256 for each:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dist.ps1
# → dist\basher-windows-arm64.exe, dist\basher-windows-x64.exe
```

The artifact is named for the platform *and architecture* it was built for — `basher-mac-arm64`/`basher-mac-x64` on macOS, `basher-linux-x64` on Linux, `basher-windows-arm64.exe`/`basher-windows-x64.exe` on Windows — so a binary always says which system it belongs to (DC-059, amended: once a platform ships two architectures, the OS alone no longer disambiguates).

Copy it (e.g. `dist/basher-mac-arm64`) to the other machine (check the printed sha256), `chmod +x` it, and run it. To replace an installed copy in place — a `dist/` artifact or a release build over a Homebrew-style prefix — one command is enough, since the binary is self-contained:

```bash
sudo install -m 755 ./dist/basher-mac-arm64 /usr/local/bin/basher
``` On first launch the onboarding wizard runs locally (API key, tools). The Open Terminal sidecar installs its pinned `uv` under the data directory on first use — that one step needs network + curl; without it Basher runs fully, the Open Terminal tool is simply unavailable. All state (config, sessions, journal, notes, skills) lives per-machine under `~/.config/basher/` on Linux and `~/Library/Application Support/basher/` on macOS.

On macOS an unsigned binary that arrived through a browser or a chat app is quarantined by Gatekeeper; clear that one attribute after copying it:

```bash
xattr -d com.apple.quarantine ./basher-mac-arm64
```

Building locally and copying the file yourself does not set the quarantine flag. Signing and notarization need an Apple Developer identity and are a separate packaging step (DC-056).

On Windows the same trust step is **SmartScreen**: the binary ships unsigned (no certificate, no signing identity — the trade-off is a one-time warning, not a per-machine step), so a copy that arrived as a download is warned about on first run. Click **More info → Run anyway**, and clear the file's zone marker with `Unblock-File .\basher-windows-x64.exe` (or right-click → Properties → **Unblock**). A file you build locally and copy over a shared folder or drive carries no zone marker and runs without the warning.
