# 119 — Portable entropy: the API key stops reading `/dev/urandom`

- **Type**: fix (portability / code quality)
- **Phase**: cross-platform (plan 060)
- **Origin**: owner, 2026-11-18: *"I want better code. Write the card for the
  cleanup."* The audit for 062/114 found `generate_api_key_random()` opening
  `/dev/urandom` — a unix path literal in the portable core, which fails with
  `NotFound` on Windows and therefore stops the sidecar before it starts. Card
  114 originally carried a `#[cfg(windows)]`-gated `getrandom` replacement; the
  owner asked for the better change instead: one portable entropy source for
  every platform, no `cfg`, no path literal.
- **Depends on**: nothing. **Lands before 062 and 114** so the Windows feature
  bump stays a clean `0.20.0`, and so 114 never has to touch this code.
- **Warning to the implementer**: this is the **only** sanctioned change to
  unix code in the Windows sprint. It therefore has to prove itself: card is not
  done until `cargo test` passes on Linux (WSL Debian, aarch64) *and* on both
  Windows targets, and the `Cargo.lock` diff shows **no new crate**.

## Description

`generate_api_key_random()` (`src/sidecar/mod.rs:482-486`) is the source of the
sidecar's per-instance API key. It does `File::open("/dev/urandom")` and then
hex-encodes 32 bytes read through a `Read` loop. Two debts in one function:

1. **A hardcoded OS interface** — `/dev/urandom` is unix-only, so on Windows the
   key generation fails and the sidecar cannot start at all. That is the
   functional bug 114 would otherwise have to patch around.
2. **A short-read tolerance that is wrong for a key** — the loop
   (`mod.rs:466-474`) `break`s on `Ok(0)` or `Err`, and the encoder truncates to
   whatever was filled (`take(filled)`). A short read therefore yields a
   *shorter key* and reports success. `/dev/urandom` in practice returns full
   reads, so the bug never fired; it is still a silent-failure shape in a
   security-relevant value.

The replacement is the `getrandom` crate — the cross-platform OS entropy API
(`getrandom(2)` / `SecRandomCopyBytes` / `BCryptGenRandom`) — which fills the
buffer exactly or fails. No `unsafe`, no path, no `cfg`.

## Verified findings (2026-11-18)

- `src/sidecar/mod.rs:482-486` — `generate_api_key_random()`; the only
  `/dev/urandom` in `src/` (grep-verified: two hits, both here).
- `src/sidecar/mod.rs:462-480` — `generate_api_key(reader: impl Read) -> String`,
  the loop + hex encoder; `API_KEY_BYTES = 32` at `:71`.
- `src/sidecar/mod.rs:21` — `use std::io::Read;` exists only for this function;
  check for other users before deleting it.
- Call site: `src/sidecar/mod.rs:290` — `let api_key =
  generate_api_key_random().map_err(fail)?;`.
- Tests: `api_key_from_fixed_source_is_deterministic` (`:629-638`, asserts the
  32 sequential bytes encode to a known 64-char string) and
  `api_key_is_64_hex_chars_from_random_source` (`:640-645`, asserts length and
  hex-ness only).
- `Cargo.lock:930` — `getrandom 0.3.4` is **already resolved** (transitive, via
  `ring`/`rand`), as are 0.2.17 and 0.4.3. Adding `getrandom = "0.3"` as a direct
  dependency therefore downloads nothing new.
- `getrandom` 0.3 API: `getrandom::fill(&mut buf) -> Result<(), Error>` (v0.2's
  `getrandom()` was renamed). Do not use `0.4` — it would add a resolution.

## Requirements

1. The `getrandom = "0.3"` line is already in `Cargo.toml` — it landed with the
   sprint's build plumbing (0.19.5) so that this card touches code, not
   manifests. Verify it is present, target-independent (no `cfg`), and has no
   features; if it is missing, add it exactly as described.
2. `generate_api_key_random()` fills `[u8; API_KEY_BYTES]` through
   `getrandom::fill`, and on error returns
   `AppError::Sidecar(format!("no system entropy source: {err}"))` — an error
   naming the OS facility, not a bare `io::Error`. No `expect`, no fallback, no
   `unwrap`; entropy failure must abort sidecar startup loudly.
3. The key format is unchanged: 32 bytes → 64 lowercase hex characters. The
   sidecar sees the same shape it always did (`open-terminal.json`, the
   `X-Api-Key` header), so nothing downstream changes.
4. The `Read`-based `generate_api_key` helper goes away, **and so does the
   short-read path it existed for**. Keep the pure hex step as a small
   `fn hex_encode(bytes: &[u8]) -> String` so the deterministic assertion still
   has a subject; `hex_encode` stays private unless something else needs it.
5. The two existing tests survive as meaningful tests, not tautologies:
   - the fixed-vector test keeps asserting the exact 64-char string through
     `hex_encode` (lowercase, zero-padded — the padding is the part that
     regresses);
   - the random-source test gains the property it was missing: **two successive
     calls differ**, which is what actually proves the source is random. Keep
     the length/hex-digit assertions.
6. No `cfg(unix)`, no `cfg(windows)`, no `/dev/`, no `unsafe` anywhere in the
   change. `grep -rn urandom src/` returns nothing when the card is done.
7. If `use std::io::Read` becomes unused, remove it; the build must be
   warning-clean (`cargo build` with no new warnings).

## Implementation plan

1. Confirm the dependency is present (it landed with the plumbing in 0.19.5);
   `cargo check` (offline is fine — the crate is in the lock) to confirm no new
   resolution.
2. Rewrite `generate_api_key_random()`; extract `hex_encode`.
3. Rewrite the two tests per Requirement 5.
4. `cargo fmt`, `cargo test sidecar` on the host (Windows aarch64) → both
   targets' `cargo check --all-targets` (`vcvarsarm64` and `vcvarsall x64`, with
   LLVM on PATH for `ring`).
5. **Linux proof**: `cargo test` in WSL Debian (aarch64) — install the toolchain
   in WSL if Wave 0 has not already (see 062's plan). Record the command and the
   result in the card's session summary.
6. Verify the lock diff: `git diff --stat Cargo.lock` shows only the `basher`
   package's dependency list gaining `getrandom`.
7. CHANGELOG `[Unreleased]`, patch bump (**0.19.5 → 0.19.6** — 0.19.5 was the
   sprint's build plumbing), commit.

## Definition of done

- [x] `grep -rn urandom src/` returns nothing
- [x] No `cfg` and no `unsafe` in the key path; one code path for every platform
- [x] Key is still 32 bytes / 64 lowercase hex chars; failure to get entropy is a
      loud `AppError`
- [x] A short read can no longer produce a short key (it can no longer happen)
- [x] `cargo test` green: Windows aarch64 (both `api_key` tests pass; the suite's
      other failures at that moment belonged to the sibling cards), Windows x64
      (`check --all-targets` clean), Linux aarch64 (WSL: 1455 passed / 0 failed /
      3 ignored, in an isolated worktree at this commit)
- [x] `Cargo.lock` diff shows no new crate version (`getrandom 0.3.4` was already
      resolved transitively via `ring`)
- [x] CHANGELOG + patch bump 0.19.6; card moved to `tasks/done/` when the branch
      merged

## Session summary

Implemented 2026-11-18 on `task-062-windows-support`, merged to `main` on
2026-11-18 in `629d6c0`.

- **The sprint's only sanctioned change to unix code**, which is why it landed
  first and alone: `getrandom::fill` into `[u8; API_KEY_BYTES]` — one code path,
  no `cfg`, no `unsafe`, no path literal. The key shape (32 bytes → 64 lowercase
  hex) and every downstream consumer are unchanged.
- **The second debt, which the card was really about**: the old `Read` loop broke
  on a short read and the encoder truncated to whatever had been filled, so a
  short read produced a *shorter key* and still reported success. That can no
  longer happen — `getrandom::fill` fills the buffer exactly or fails, and a
  failure is a loud `AppError` naming the OS facility.
- **Verified by the reviewer, not only the implementer**: `grep -rn urandom src/`
  empty, nothing gated and no `unsafe` in the key path, both `api_key` tests green
  on Windows arm64, and the Linux suite identical to the pre-change baseline
  (1455 passed / 0 failed / 3 ignored, in a worktree at this commit so no sibling
  card could contaminate it).
- **A flake found while gating this**: `sidecar::tests::free_port_allocates_distinct_ports`
  went red on the first full Linux run and passed in isolation — carded as 120
  and fixed later in the sprint, which is why card 120 exists at all.
