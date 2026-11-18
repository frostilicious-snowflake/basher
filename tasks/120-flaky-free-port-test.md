# 120 — The free-port test asserts something the OS does not promise

- **Type**: fix (test)
- **Phase**: cross-platform (not Windows-specific)
- **Origin**: observed 2026-11-18 during the Windows sprint's Linux gate
  (task 062's verification), not a report from the owner. Captured here rather
  than fixed in place because the sprint's only sanctioned change to unix code
  is 119, and this is unix test code.
- **Not part of the Windows sprint**: do not land this inside 062, 114, 115,
  116 or 118. It is a follow-up.

## Description

`free_port_allocates_distinct_ports` (`src/sidecar/mod.rs:651-656`) calls
`free_port()` twice and asserts the two ports differ. `free_port()`
(`src/sidecar/mod.rs:423-428`) binds `127.0.0.1:0`, reads the assigned port,
then **drops the listener**. Nothing obliges the kernel to hand a *different*
ephemeral port to the next `:0` bind — a closed listener that never accepted a
connection can have its port reassigned immediately. The assertion therefore
tests an implementation detail of the kernel's ephemeral-port allocator, not
Basher's behaviour.

Observed once, on Linux (WSL Debian aarch64):

```
thread 'sidecar::tests::free_port_allocates_distinct_ports' panicked at src/sidecar/mod.rs:655:9:
assertion `left != right` failed
  left: 45020
 right: 45020
```

It is a flake, not a regression: the same test passed 10/10 runs in isolation,
and the full suite was 1455 passed / 0 failed / 3 ignored on the clean tree.
It fired in a full parallel run of 1467 tests (a larger set than the baseline,
because another agent's in-flight tests were present), which is what makes it
matter: a flaky test inside the Linux regression gate can turn any future gate
red for no reason, and the failure looks exactly like a real port-allocation
bug.

## Requirements

1. The test stops depending on post-close port reuse. Preferred shape: hold the
   first listener *open* while allocating the second, then compare — that is
   the property actually worth asserting (two live services do not collide):

   ```rust
   let first = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("first listener");
   let second = free_port().expect("second port");
   assert_ne!(first.local_addr().unwrap().port(), second);
   ```

2. Keep `free_port_returns_a_bindable_port` as it is: non-zero and bindable
   right after allocation is the contract callers rely on.
3. No production code changes. `free_port()` itself is fine — a caller that
   needs two ports at once binds both, it does not allocate-then-hope.
4. Prove it: run the full suite at least ten times on Linux (and once on
   Windows and macOS) with no failure of this test.

## Definition of done

- [x] The test asserts distinctness of two *simultaneously bound* ports — the
      first listener is held open while the second port is allocated, so the
      assertion no longer depends on post-close port reuse
- [x] Ten consecutive full-suite runs on Linux with no failure of this test —
      **1493 passed / 0 failed / 4 ignored in all ten runs** at the frozen commit
      (0.20.9), WSL Debian aarch64. Before the fix the same suite failed 10 of 10
      (the task-114 test bug, not this one)
- [x] `cargo test` green on Windows (full suite 1498 passed / 0 failed, and the
      `free_port` tests five consecutive runs); Linux runs at the frozen commit;
      macOS is the owner's build
- [ ] CHANGELOG + patch bump 0.20.7; card keeps a status line until the branch
      merges

## Session summary

Implemented 2026-11-18 on `task-062-windows-support` (not merged to `main`; the
owner builds macOS off this branch).

- **One test, four lines.** `free_port_allocates_distinct_ports` asserted that
  two successive `free_port()` calls return different ports, but `free_port()`
  binds `127.0.0.1:0`, reads the port and **drops the listener** — nothing
  obliges the kernel to hand a different ephemeral port to the next `:0` bind.
  It fired once in a full parallel run (`52414 != 52414`) and passed 10/10 in
  isolation, so it was a flake inside the very gate used to prove "no Linux
  regressions" — indistinguishable at a glance from a real port-allocation bug.
- **The fix** holds the first listener open while allocating the second, which
  asserts the property callers actually rely on: two simultaneously bound
  services do not collide. `free_port()`, `free_port_returns_a_bindable_port`
  and all production code are untouched.
- **Found by the reviewer**, not by a failing build: the card exists because the
  first Linux gate run after task 119 went red on this test while the tests
  either side of it were green.
- **Why it was carded before being fixed**: the sprint's only sanctioned change
  to unix code was task 119, so this waited for the owner's explicit go-ahead
  rather than being slipped in.

## References

- `src/sidecar/mod.rs:423-428` (`free_port`), `:642-656` (the two tests)
- Task 062 (the Windows sprint this was found in), task 119 (the sprint's one
  sanctioned unix change).
