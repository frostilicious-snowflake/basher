# 115 — Windows: the RAM badge

- **Type**: feature (platform support)
- **Phase**: cross-platform (plan 060, S3)
- **Origin**: split out of 062 (owner: "full parity, well-scoped cards",
  2026-11-18). The HUD shows RAM on Linux and macOS; on Windows the badge is
  silently absent.
- **Depends on**: 062 (the app must run).
- **Cost**: small. One seam, one file, two Windows APIs, a shared helper.

## Description

Give `src/hud/ram.rs` a Windows source: the process's working-set size for the
badge, and the shell tree's working-set sum for the tree figure — the same two
numbers the Linux (`/proc`) and macOS (`task_info`) implementations produce.

## Current state (verified 2026-11-18)

- `src/hud/ram.rs:48-50` — `current_rss_kb()` returns `None` off
  Linux/macOS; the badge renders nothing.
- `src/hud/ram.rs:209-211` — `tree_rss_kb()` returns `None` off unix.
- `src/hud/ram.rs:97-109` — `sum_tree(entries: &[ProcEntry], root: u32)` is
  platform-neutral and unit-tested; it walks a `(pid, ppid, rss_kb)` table.
  Windows should reuse it, not duplicate the walk.
- `src/hud/ram.rs:33-36,41-43,138-171` — the existing implementations, for the
  semantics to match (kB, own process, descendants included).

## Architecture

- **DC-025** — the metrics seam: `hud/ram.rs` is the only file that knows how to
  ask the OS. No `cfg(windows)` anywhere else.
- `windows-sys` (already in `Cargo.lock` as 0.61.2) with `Win32_Foundation`,
  `Win32_System_ProcessStatus`, `Win32_System_Threading`,
  `Win32_System_Diagnostics_ToolHelp`.

## Requirements

1. `current_rss_kb()` on Windows: `GetProcessMemoryInfo(GetCurrentProcess(),
   &mut counters, size)` → `counters.WorkingSetSize / 1024`. `None` if the call
   fails (never a panic, never `0` masking a failure).
2. `tree_rss_kb()` on Windows: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS,
   0)`, walk with `Process32FirstW`/`Process32NextW`, build the same
   `(pid, ppid, rss_kb)` list (`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`
   + `GetProcessMemoryInfo` per pid; skip what cannot be opened), then call the
   existing `sum_tree`. Close the snapshot handle on every path.
3. Working set is the documented analogue of RSS, not the same number: it
   includes shared pages. Say so in the module docs and in the README's Windows
   notes; do not re-label the badge.
4. Unit test on Windows that `current_rss_kb()` is `Some(n)` with `n > 0` for
   the test process; the existing `sum_tree` tests stay as they are.
5. CHANGELOG `[Unreleased]`; version bump per AGENTS.md (feature → minor).

## Implementation plan

1. Declare the `windows-sys` target dependency with the four features.
2. Implement `current_rss_kb()`; run and watch the badge appear.
3. Implement the snapshot walker; reuse `sum_tree`; test with a child process
   (`cmd /C timeout 30`) so the tree is non-empty.
4. Verify the badge's refresh cadence did not change (the snapshot walk is
   heavier than a `/proc` read; the module already caches for
   `REFRESH`, reuse that).
5. CHANGELOG + version; move the card.

## Open questions

- None.

## Definition of done

- [ ] Badge shows RAM on Windows with the same units and refresh as unix
- [ ] Tree sum matches Task Manager's working set for the same pids (± the
      documented shared-page difference)
- [ ] No handle leaks (snapshot and process handles closed on every path)
- [ ] Tests green on all three platforms
- [ ] CHANGELOG + version; card moved to `tasks/done/`

## References

- DC-025 (metrics seam). 062 (core), 114 (sidecar — same Toolhelp walk for
  tree-kill).
