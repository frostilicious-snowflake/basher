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

- [ ] The test asserts distinctness of two *simultaneously bound* ports
- [ ] Ten consecutive full-suite runs on Linux, zero failures of this test
- [ ] `cargo test` green on Windows, Linux and macOS
- [ ] CHANGELOG + patch bump; card moved to `tasks/done/` on merge

## References

- `src/sidecar/mod.rs:423-428` (`free_port`), `:642-656` (the two tests)
- Task 062 (the Windows sprint this was found in), task 119 (the sprint's one
  sanctioned unix change).
