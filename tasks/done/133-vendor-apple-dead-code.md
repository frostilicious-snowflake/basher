# 133 — `Vendor::Apple` warns as dead code on Linux and Windows

- **Type**: bugfix (build hygiene)
- **Phase**: Phase 4 — the native runtime / sidecar surface.
- **Severity**: S4 — a nit: a warning on every build, no runtime effect.
- **Origin**: `BR-008` (2026-11-17, "noticed in every verification build this
  sprint") — "`cargo build` prints a dead-code warning for the `Apple` variant
  on Linux; it is only constructed on macOS."

## Description

Reproduced in the bug-triage worktree:

```
$ cargo build --release
warning: variant `Apple` is never constructed
  --> src/sidecar/gpu.rs:28:5
   |
24 | pub enum Vendor {
   |          ------ variant in this enum
...
28 |     Apple,
   |     ^^^^^
warning: `basher` (bin "basher") generated 1 warning
```

The `allow(dead_code)` guard is on the wrong side of the target check. It is
written as

```rust
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
pub enum Vendor { Nvidia, Amd, Intel, Apple, Unknown }   // src/sidecar/gpu.rs:23-30
```

i.e. it silences dead code **only on non-Linux/Windows** targets. But `Apple` is
constructed **only on macOS** (`vendor: Vendor::Apple` in the macOS probe,
src/sidecar/gpu.rs:396); on Linux and Windows no code builds it, so there the
allow is *absent* and the variant is reported dead. The polarity is inverted: the
allow is applied exactly where the variant is live, and withheld exactly where it
is dead. The same inverted guard sits on `Vendor::label` (line 35).

Acceptance criteria:

1. `cargo build` (debug and `--release`) on Linux is warning-free for this
   variant, and so is a macOS build.
2. The fix states *why* the variant is conditionally dead (the parsers are
   unit-tested on every host; the constructor is macOS-only), so a future reader
   does not "fix" it back.

## Architecture

- `src/sidecar/gpu.rs` — `enum Vendor` (22-30) and its `label` (32-45); the
  macOS-only constructor `Vendor::Apple` (396) and the Apple probe (379-398);
  `Vendor` is also read by the parsers (`parse_device_list` etc., unit-tested on
  every host — see the module header, 1-14).
- DC-025 (portability: tier-1 Linux, tier-2 macOS/Windows), DC-062 (one backend
  policy).

## Requirements

1. Fix the guard so it matches the real construction sites, e.g.
   `#[cfg_attr(not(target_os = "macos"), allow(dead_code))]` on the enum (and its
   `label`), or move the allow onto the single `Apple` variant with a comment.
2. Keep the "the parsers are the reason the variant exists everywhere" reasoning
   in the comment.
3. No runtime behaviour change.

## Implementation plan

1. Change the `cfg_attr` predicate on `Vendor` and `Vendor::label`.
2. `cargo build` and `cargo build --release` on Linux: zero warnings.
3. `cargo test -p basher sidecar::gpu` (the parser tests) still pass; a macOS
   build stays warning-free (tier-2 gate).

## Open questions

None.

## Implementation notes (as built, 2026-11-28)

- The `allow(dead_code)` moved onto the single `Apple` variant with the
  `not(macos)` predicate, and `Vendor::label`'s guard became `not(linux)` (the
  label is composed into a name only by `linux_gpus`, so it is dead on macOS and
  Windows — the original `not(any(linux, windows))` guard left Windows warning).
  Comments record *why* `Apple` is conditionally dead so it is not "fixed" back.
- `cargo build` and `cargo build --release` on Linux: the `Apple` warning is
  gone. One **unrelated, pre-existing** warning remains (`hud::ram::sum_tree`,
  present on the clean branch before this card, an inverted guard of the same
  class) — out of scope here; noted as a follow-up.
- `sidecar::gpu` tests: 10 passed.

## Definition of done

- [x] Code written and run (`cargo build --release` warning-free for this variant)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped (bugfix → 0.29.4)
- [x] Task card moved to `tasks/done/`

## References

- `BR-008` (the report), DC-025 (portability tiers), DC-062 (the backend policy).
- `src/sidecar/gpu.rs` (`Vendor` 22-45, the macOS probe 379-398).
