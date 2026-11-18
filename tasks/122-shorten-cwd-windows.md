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

- [ ] A path under home shortens to `~/…` on Windows *and* Linux
- [ ] A path outside home is unchanged; unix output is byte-identical
- [ ] One home lookup; no `std::env::home_dir()` left in the touched files
- [ ] The resume test passes on Windows; Linux suite unchanged
- [ ] `cargo fmt --check` clean; patch bump + CHANGELOG
- [ ] Card keeps a status line; moves to `tasks/done/` when the branch merges

## Session summary

_(filled in when the card lands)_
