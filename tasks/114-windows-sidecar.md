# 114 — Windows sidecar: uv bootstrap, liveness, venv paths

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060, S4)
- **Origin**: split out of 062 (owner: "full parity, well-scoped cards",
  2026-11-18). The sidecar is the whole AI half of Basher; without it Windows
  has a terminal but no assistant.
- **Depends on**: 062 (the app must run before the sidecar matters) and 119
  (portable entropy — the API key path is fixed there, on every platform, in
  its own commit; this card must not touch it).

## Description

Make the self-bootstrapping sidecar work on Windows: install a private `uv`
with the PowerShell installer, use `.exe` names, answer liveness queries,
terminate a process tree, and find the Python tooling in `venv\Scripts` instead
of `venv/bin`. Then Open Terminal, SearXNG and page fetching all start, report
healthy, and stop cleanly.

## Verified findings (audited 2026-11-18)

- `src/sidecar/uv.rs:21` — `INSTALLER_URL = https://astral.sh/uv/install.sh`.
  Windows needs `https://astral.sh/uv/install.ps1`.
- `src/sidecar/uv.rs:25-33` — `uv_binary`/`uvx_binary` return `uv`/`uvx`.
  Windows installs `uv.exe`/`uvx.exe`, so `needs_install` (`:37`) always says
  "missing", **and** `Command::new(<path without .exe>)` does not resolve — this
  breaks the spawn, not just the check.
- `src/sidecar/uv.rs:41-59` — `download_command` is `curl -LsSf <url> -o <dest>`
  (fine: `C:\WINDOWS\system32\curl.exe` exists on Win10 1803+);
  `install_script_command` runs `sh <script>` (absent on Windows).
- `src/sidecar/uv.rs:86` — temp file is named `…-{pid}.sh`; needs `.ps1`.
- `src/sidecar/mod.rs:483-486` — `generate_api_key_random()` reads
  `/dev/urandom`; fails on Windows. **Not this card's work**: 119 replaces it
  with `getrandom` on every platform, first.
- `src/sidecar/mod.rs:497-531` — `pid_alive` returns `false` off unix and
  `terminate_pid` returns "only supported on unix". Sidecar reuse, restart and
  teardown are all broken on Windows.
- `src/sidecar/searxng.rs:261,476` — `venv/bin/granian`, `venv/bin/python`.
- `src/sidecar/searxng.rs:1006-1030` — `terminate_group` errors off unix.
- `src/sidecar/searxng.rs:521-528` — sets only `TMPDIR`; Windows Python ignores
  it and reads `TEMP`/`TMP`.
- `src/sidecar/searxng.rs:445` — the source download uses `curl`; already fine.
- `src/sidecar/fetch.rs:69,108` — `venv/bin/trafilatura`, `venv/bin/python`.
- Already fine: `llamacpp.rs`, `release.rs` (zip assets + `.exe` from the
  archive), `gpu.rs:491-510` (WMI probe), `sidecar/mod.rs:92-93` (paths via the
  config seam → `dirs`).
- **Upstream fact (drives Requirement 6)**: pinned `open-terminal` runs on
  Windows via `pywinpty` but executes commands with
  `COMSPEC`/`cmd.exe` — there is no PowerShell option. So AI-issued commands on
  Windows are cmd-flavoured, while the user's shell (062) is PowerShell.
  Verified for ARM64 too: `pywinpty` 3.1.2 publishes `win_arm64` wheels for
  cp310–cp315, so the dependency installs without a compiler. (Upstream's
  `GET /system` reports `SHELL` with a `/bin/sh` fallback, which is wrong on
  Windows; Basher never calls it — confirmed by grep — so this is a note, not a
  work item.)

## Architecture

- **DC-014** — Basher owns a private `uv` under its data dir and never touches
  the user's PATH/rc files. `UV_INSTALL_DIR` and `INSTALLER_NO_MODIFY_PATH`
  must keep holding on Windows (the PowerShell installer mirrors the shell
  installer's environment contract; verify at run time, fail loudly if the
  binaries do not appear in `uv_dir`).
- **DC-034** — single self-contained artifact: nothing new is bundled, the
  installer still downloads the tool at first run.
- **DC-025** — platform branches stay inside the sidecar seam
  (`uv.rs`, `mod.rs`, `searxng.rs`, `fetch.rs`); no `cfg(windows)` in app code.
- `windows-sys` is already in the lock (0.61.2, transitively): declaring it for
  the sidecar/RAM/console work adds no new download.

## Requirements

1. `uv` installs and runs on Windows: `install.ps1` downloaded to a `.ps1` temp
   file and executed with `powershell -NoProfile -ExecutionPolicy Bypass -File
   <script>` (absolute `powershell.exe` path from `%SystemRoot%`, not `sh`), the
   same two env vars, and a clear error naming the log tail when it fails.
2. Binary names carry the platform suffix (`uv.exe`/`uvx.exe` on Windows)
   through `uv_binary`/`uvx_binary`, `needs_install` **and** every spawn site.
   Pure functions stay unit-tested with injected paths.
3. The API key path is untouched: 119 has already replaced `/dev/urandom` with
   `getrandom` for every platform. Verify `generate_api_key_random()` has no
   `cfg` and leave it alone; if a Windows-specific problem surfaces here, it is
   a 119 bug report, not a patch in this card.
4. `pid_alive` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
   `GetExitCodeProcess() == STILL_ACTIVE`; access-denied counts as alive (a pid
   we cannot query may still be running). `terminate_pid` → `TerminateProcess`,
   and the tree-kill variant (`searxng::terminate_group`) → `taskkill /PID
   <pid> /T /F` or a Toolhelp-walk + `TerminateProcess` loop. Detached children
   must not survive Basher.
5. `venv` paths go through one helper: `venv/bin/<tool>` on unix,
   `venv\Scripts\<tool>.exe` on Windows (SearXNG's `granian`/`python`,
   trafilatura). No `/` literals in the spawn paths.
6. AI command dialect: when the sidecar runs on Windows, the assistant's
   request context carries the platform and the sidecar's shell
   (`os: windows`, `shell: cmd.exe`) so the model writes commands that actually
   run — today `ai/capture.rs` sends only cwd and exit code, and nothing tells
   the model the dialect. Keep it to one line; do not leak paths.
7. SearXNG: set `TEMP` and `TMP` alongside `TMPDIR`; the child must start, bind,
   answer, and die with its tree.
8. `cargo test` green on Windows: gate tests that assert `/tmp/...` display
   strings (`searxng.rs:1130` style — `PathBuf` → `PathBuf` comparisons are
   fine), and make `run_step_quotes_the_failing_output`
   (`searxng.rs:1600`) use `cmd /C` on Windows instead of `sh -c`.
9. End-to-end: wizard install → Open Terminal starts → a chat turn completes →
   Basher quits → no `uv`, `open-terminal`, `searxng` or `granian` process is
   left behind (verified with `Get-Process`).
10. CHANGELOG `[Unreleased]`, ADR only if the tree-kill or dialect decision
    needs one; version bump per AGENTS.md (minor).

## Implementation plan

1. `uv_binary`/`uvx_binary` suffix + `needs_install`; unit tests on both
   platforms' expectations.
2. `INSTALLER_URL` as a per-OS constant; `install_script_command` branches
   (`sh` vs `powershell -File`); `.ps1` temp name; error text mentions
   PowerShell.
3. Run the wizard on Windows; confirm `~/.local/share/basher/uv/uv.exe` and
   `uvx.exe`, then `uvx open-terminal@0.16.1 run` starts.
4. `pid_alive`/`terminate_pid` via `windows-sys`; `terminate_group` reuse.
   Unit-test the pure parts; verify the real ones by killing a sidecar and
   checking `Get-Process`.
5. `venv` path helper; SearXNG + trafilatura; `TEMP`/`TMP`.
6. Dialect line in the AI request context (`ai/capture.rs`) + test asserting
   the line is present on Windows and absent (or unchanged) elsewhere.
7. Test triage; run the full Windows `cargo test`; wizard end-to-end; CHANGELOG.

## Open questions

- Tree-kill: `taskkill /T /F` (simple, external process, locale-independent
  enough) or Toolhelp + `TerminateProcess` (no child process spawned)? Recommend
  Toolhelp, since we already need the snapshot walk for 115; `taskkill` as the
  documented fallback if the walk proves flaky.
- Does the dialect line belong in the request context or in the seeded system
  prompt? Recommend the per-request context: it is where cwd already lives and
  it cannot go stale.

## Definition of done

- [x] Private `uv` installs and runs on Windows (no system `uv`, no PATH edit) —
      proven end to end: the real `install.ps1` ran into a throwaway directory,
      `uv.exe`/`uvx.exe`/`uvw.exe` landed, and `uv --version` answered
- [x] `uv.exe`/`uvx.exe` resolved everywhere (install check and spawn) — one
      `exe_name()` helper, exercised by the tests above
- [x] API key generation works without `/dev/urandom` (delivered by 119; verified
      present, not re-implemented)
- [x] `pid_alive`/`terminate_pid`/tree-kill are real on Windows; no orphans —
      a live test kills a `cmd`→`ping` pair and asserts the grandchild is gone;
      `Get-Process` showed no survivors after any run
- [x] SearXNG + fetch venv paths and `TEMP`/`TMP` correct — unit-tested paths, and
      the fetcher's `--python` resolves through the same helper. **Not** proven
      against a live SearXNG instance or a real trafilatura install
- [x] The assistant's commands run in the sidecar's cmd shell on Windows — the
      dialect line is in the request context and both prompt strings name the
      platform; the shell itself is upstream's, verified from the installed
      package (`runner.py`: `COMSPEC`)
- [x] `cargo test` green on Windows — full suite 1498 passed / 0 failed (with the
      other cards' work in the same tree); `sidecar::` 95 passed / 0 failed
- [x] CHANGELOG + version 0.20.8; card keeps a status line until the branch
      merges

## References

- DC-014 (sidecar self-bootstrap), DC-034 (single artifact), DC-025 (seams).
- 062 (core shell/cwd), 115 (RAM badge - shares the Toolhelp walk), 116 (dist).
- Upstream: `open-webui/open-terminal` `open_terminal/utils/runner.py`
  (`WinPtyRunner`, `COMSPEC`), `pyproject.toml` (`pywinpty` on win32).

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **The bulk of the Windows port.** `src/sidecar/{uv,mod,searxng,fetch,release}.rs`,
  `src/ai/capture.rs`, plus two strings that DC-098's merge had made wrong
  (`src/agent/prompt.rs`, `src/tools/open_terminal.rs`) and one approved test
  assertion in `src/app.rs`.
- **Where things live matches DC-025**: the platform branches sit in the sidecar
  seam (`#[cfg(windows)]`/`cfg!(windows)` helpers) — `exe_name`, `venv_bin_dir`,
  `installer_program`, `windows_pid_alive`, `windows_terminate_tree`,
  `windows_descendants`, `ai_shell_dialect`, `python_env` — so no `cfg` reached
  app code.
- **Three defects that compiling could not have found** (all three were
  established by *running* the real installer and the real sidecar):
  1. the card's premise about the installer was wrong —
     `INSTALLER_NO_MODIFY_PATH` is ignored; the Windows script reads
     `UV_NO_MODIFY_PATH`, and with neither set it appended its install directory
     to the user's `Path` (observed, then removed);
  2. the pinned `open-terminal@0.16.1` cannot start on Windows without
     `PYTHONUTF8=1`: Basher always redirects the sidecar's stdout to a log, so
     Python 3.13 selects the locale encoding and dies on its own box-drawing
     banner with `UnicodeEncodeError`. `python_env()` sets it for every Python
     child (Open Terminal, SearXNG's server, the fetcher). **This is a
     unix-visible change too** — deliberately platform-agnostic, because a
     misconfigured unix locale would hit the identical crash — and the Linux
     gate covers it;
  3. the installer rewrites the *user's* shared uv receipt
     (`%LOCALAPPDATA%\uv\uv-receipt.json`), which on this machine repointed the
     owner's own receipt at a deleted temp directory and relabelled its version.
     The reviewer found it, repaired the receipt by hand, and the production fix
     — `UV_DISABLE_UPDATE=1` — means an app-initiated install can never touch a
     receipt it does not own again.
- **Accepted design**: the assistant's commands run in upstream's `cmd.exe`
  session on Windows, and the model is told so per request. No PowerShell option
  exists upstream; the dialect line plus the two corrected prompt strings are
  how the mismatch is closed.
- **Machine state touched and restored**: the uv receipt (repaired; the polluted
  copy is in `%TEMP%\uv-receipt-polluted-backup.json`), and two dead temp
  entries the implementer's own scratch runs had appended to the user `Path`
  (removed by it, then independently confirmed clean).
- **Verified on unix too, after a follow-up**: the reviewer's WSL gate caught one
  Windows-only assertion in this card's new no-orphans test — the tree assertion
  ran on every platform, and on unix `terminate_tree` is deliberately the
  single-pid SIGTERM path. Fixed in 0.20.9 (the test now reaps before probing,
  which also matters because a zombie still answers `pid_alive`); the full Linux
  suite is then 1493 passed / 0 failed / 4 ignored, ten runs in a row. So the
  `python_env`, venv-path and teardown changes are covered on Linux as well.
- **Not verified**: the first-run wizard and a live chat turn (both need a TTY
  and a model); SearXNG end to end (~165 MB, long first start) and a real
  trafilatura fetch; macOS runtime.
- **Known duplication, left alone deliberately**: `windows_descendants` here and
  the Toolhelp walk in `src/hud/ram.rs` (task 115) walk the same table. Sharing
  one would be better; each was written inside its own card's seam.
