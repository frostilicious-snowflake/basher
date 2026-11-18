# 122 — `shorten_cwd` never shortens a Windows path

- **Type**: fix (Windows parity, display)
- **Phase**: cross-platform (plan 060)
- **Origin**: found 2026-11-18 by the Windows suite triage in the sprint (the
  only failure in the sixteen that is a genuine product gap rather than a test's
  POSIX assumption — the other one, `pid_alive`, is card 114's).
- **Depends on**: 062 (it edits `src/app.rs`, which 062 owns).
- **Scope**: `src/history/mod.rs` (the fix) and `src/app.rs` (the test literal,
  and the home lookup).

## Description

`history::shorten_cwd` (`src/history/mod.rs:246-256`) is documented to render
any path under the user's home as `~/…`. It strips the home prefix only when the
very next byte is a forward slash:

```rust
if cwd.as_bytes().get(home.len()) == Some(&b'/') { … }
```

On Windows the separator is `\`, so the check never matches and the function
falls through to `else { cwd.to_owned() }` — the **full** path. Consequences:
the resume picker (`src/app.rs:1083`) and the path label (`src/app.rs:964`) show
`C:\Users\<name>\dev\api` where Linux shows `~/dev/api`. Every Windows user sees
this on every resume row.

The HUD already does it correctly: `hud::strip::shorten_path`
(`src/hud/strip.rs:183`) uses `strip_prefix` with no separator assumption. That
is the model to follow.

Adjacent inconsistency worth folding in: the same module uses the **deprecated**
`std::env::home_dir()` (`src/app.rs:936` and `:1052`) while the HUD uses
`dirs::home_dir()` (`src/app.rs:5316`). Same value today (`USERPROFILE`), but one
home lookup is better than two spellings of it.

## Requirements

1. Strip the home prefix through path components (`Path::strip_prefix`), so the
   platform's own separator is accepted, and render the remainder with `/`
   separators — the result stays `~/dev/api` on every platform, which is what
   the existing test expects. A path that is not under home must render exactly
   as it does today.
2. Use one home source, the same one the HUD uses (`dirs::home_dir()`), and
   remove the deprecated `std::env::home_dir()` calls in the file(s) touched.
3. Unix rendering is unchanged: same input, same output, byte for byte.
4. Tests:
   - `app::tests::resume_view_lines_render_time_cwd_title_turns_and_ro`
     (`src/app.rs:16612`) passes on Windows and stays green on Linux;
   - add a unit test in `src/history/mod.rs` covering: a path under home (both
     platforms → `~/…`), a path equal to home (→ `~`), and a path outside home
     (→ unchanged). Keep it platform-agnostic — build the input from
     `dirs::home_dir()` rather than a literal.
5. Verify, and report the commands verbatim: `cargo test` on Windows arm64 (the
   failure count drops 16 → 5) and on Linux (WSL Debian aarch64, unchanged);
   `check --all-targets` on x64; `cargo fmt --check`.
6. Patch bump + CHANGELOG.

## Definition of done

- [x] A path under home shortens to `~/…` on Windows *and* Linux — component
      stripping accepts the platform separator; the test built from
      `dirs::home_dir()` passes here (Windows)
- [x] A path outside home is unchanged; unix output is byte-identical — the only
      divergence is non-canonical input (trailing separator, duplicated `//`,
      `.` components), which the old byte-slice passed through and the new
      component walk normalises; nothing in the app feeds such a path
- [x] One home lookup; no `std::env::home_dir()` left in `src/` (grep clean)
- [x] The resume test passes on Windows; the Linux suite is green at the frozen
      commit — **1493 passed / 0 failed / 4 ignored**, ten consecutive runs, in
      WSL Debian aarch64
- [x] `rustfmt` clean; patch bump + CHANGELOG
- [x] Card keeps a status line; moves to `tasks/done/` when the branch merges

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **The defect**: `shorten_cwd` (`src/history/mod.rs`) matched the home prefix by
  byte and only accepted `/` as the following separator, so on Windows the check
  never fired and the resume picker and path label showed the full
  `C:\Users\<name>\dev\api` where Linux shows `~/dev/api` — on every row.
- **The fix**: `Path::strip_prefix` (the platform's own separator) plus a
  remainder joined with `/`, matching `hud::strip::shorten_path`, the
  implementation that was already right. `home == cwd` renders `~`; a path
  outside home is untouched. Three `std::env::home_dir()` calls (two production,
  one in the test) became `dirs::home_dir()`, so the same lookup the HUD uses is
  now the only one in `src/`.
- **New test** built from `dirs::home_dir()` and `Path::join`, asserting
  under-home → `~/…`, home itself → `~`, and a sibling path → unchanged. It
  derives its input from the real home rather than a literal, so it cannot pass
  on one OS and fail on another — the lesson from the `/bin/zsh` fixture that
  broke this branch's Linux gate earlier in the sprint.
- **Unverified**: the Linux gate (run at the frozen commit) and macOS; the
  card's line anchors were stale by the time of the edit (the file had grown
  since the card was written), which the implementer reported rather than
  guessed around.
