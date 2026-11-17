# 109 — There is no way to tell the agent "just go"

- **Type**: feature (trust model + settings)
- **Phase**: Phase 3 — routing/trust, with a settings surface.
- **Status**: **Open**.
- **Origin**: owner, live — *"Although I press `a` I keep getting 'dangerous
  commands can't be trusted'. Isn't there any way to just have the agent go?"*

## Description

`a` at an approval prompt is the "trust this command" key, and it dead-ends on
exactly the commands an agentic session needs: `is_destructive` (which includes
**every** `sudo`) makes `classify_approval_key` return
`Trust { trusted: false }`, so the user gets the notice *"dangerous commands
can't be trusted — the prompt stays up"* and nothing else. `TrustRules::add`
refuses the same set a second time, so the refusal is not even a UI policy that
could be lifted locally.

The result: a task like "install X and configure Y" becomes a long sequence of
`sudo apt …` → `y`, `sudo systemctl …` → `y`, `rm -rf …` → `y`, with no way to
say "I have read your plan, run it". The only existing levers are:

| Lever | What it does | Why it is not "go" |
|---|---|---|
| `y` | allows one command | every step, every time |
| `a` | trusts a 1-2 token prefix | refused for the danger set |
| `:afk` | auto-runs `is_read_only_command` only | installs and writes still ask |
| `ApprovalPolicy::AutoApprove` | exists in `needs_approval` | `#[allow(dead_code)]`, set only in tests |

`approval_policy` is hardcoded at all three agent construction sites
(`src/app.rs` 5841, 7207, 12439) and has no config key, no built-in and no
settings row. So the honest answer to the owner today is: there is no "go" —
and there should be, with rails.

## Architecture

- **The decision** — `needs_approval(policy, gate_all, command)`
  (`src/agent/mod.rs` 118-126): `ConfirmRiskyOnly` → destructive or
  (`gate_all && !read_only`); `ConfirmAll` → always; `AutoApprove` → never.
  `Agent::policy` is set at construction; `set_afk` sets `gate_all` (608).
- **The keys** — `classify_approval_key` (`src/ai/trust.rs`): `y/n/d/a`;
  `a` → `Trust { trusted: !is_destructive(command) }`; the notice lives in
  `handle_turn_key` (`src/app.rs` 7666-7730).
- **The trust store** — `TrustRules` (`src/ai/trust.rs`): 1-2 token prefixes,
  `add` refuses `is_destructive` and refuses empty prefixes.
- **The step list** — `ActivityEntry { auto, afk_auto }` (`src/app.rs` 355-370)
  and `head_lines` (1127) already render an auto-approved step differently, so
  "it ran on its own" is already a visible fact.
- **The strip** — `src/hud/strip.rs` (AFK banner, 165-172; `StripState`),
  `toggle_afk` (`src/app.rs` 8383-8420) as the pattern for a session flag with a
  notice and a session record (`AfkWindow`).
- **The journal** — `journal` records each command with its origin; `auto` /
  `afk_auto` are known there.
- **Settings** — DC-050: any configurable option lands in the settings panel.
  There is no policy row today; adding one means `src/config` + the settings
  registry + the panel row + a test.

## Requirements

1. **The default does not move.** A fresh session asks before destructive
   commands; `a` still refuses to silently trust them; nothing auto-runs
   `sudo`/`rm`/`git push --force` unless the user has explicitly said so. DC-028
   is a constraint, not a suggestion.
2. **`A` (Shift) at an approval = "this exact command, this session".** It adds
   the full command text (not just a 1-2 token prefix) to an explicit allow-list
   that *does* override the destructive refusal, because the user saw the exact
   command and said yes. The notice names the command and the scope
   (*"this command is now allowed for this session (explicit — overrides the
   danger rule)"*), `:trust` lists it under **explicit**, and the list is
   session-only (never written to config).
3. **`:go` = "run this session's plan".** A built-in (and a palette/settings
   entry) that sets `ApprovalPolicy::AutoApprove` for the session, behind a
   confirmation: enabling prints one sentence of what it means, requires a
   second confirming key (`y`) or a repeat `:go`, and only then flips. `:go off`
   (and `Esc` at a stop, and session end) returns to the default.
4. **Go-mode is impossible to miss and impossible to forget.** While it is on:
   the strip carries a warning-coloured `AUTO` segment, the prompt marker
   changes, every auto-run step in the head keeps its `auto` mark, and a turn
   that ends announces it (`ran 7 commands on its own — AUTO still on`). The
   first turn after enabling says it too, so a forgotten mode cannot survive
   unnoticed.
5. **Real rails, not a rubber stamp.** Even in go-mode: `read_only` (`:ro`)
   still denies mutating commands; a hard-deny set remains hard-deny
   (recommendation: `mkfs`, `dd of=/dev/…`, `rm -rf /`, redirects into block
   devices — the commands that end a machine); a per-turn ceiling
   (existing `max_rounds`) is unchanged; and the journal records `go` as the
   origin of every auto-run command so the session can be audited afterwards.
6. **The dead end is closed.** When `a` is refused, the notice tells the user
   the two real escapes by name (`A` for this command, `:go` for the session)
   instead of only "can't be trusted".
7. **Settings parity (DC-050).** `approval_policy` becomes a config field
   (`confirm_risky` default / `confirm_all` / `auto` — go-mode is the runtime
   form of `auto`) and gets a settings row; changing it there has the same
   effect and the same warning. The three hardcoded `ApprovalPolicy::default()`
   sites read the config.
8. **`:trust` tells the whole truth**: prefix rules, explicit commands (with
   `(explicit)`), the current policy, and whether go-mode is on — one screen,
   no hidden state.
9. **No silent persistence**: explicit commands and go-mode never survive the
   process; a new session starts exactly as safe as before. (A future "pin
   this command" is a separate card.)

## Implementation plan

1. Config: add `agent.approval_policy` (serde default `confirm_risky`), read it
   at the three agent sites; unit-test the round trip and the default.
2. `TrustRules`: an `explicit: Vec<String>` (exact command) with
   `add_explicit` that bypasses `is_destructive` but still refuses empty text;
   `auto_approves` checks exact matches first, then prefixes, then the
   destructive rule — and the destructive rule stays for prefix rules only.
3. `classify_approval_key`: `A` → `Trust { trusted: true, explicit: true }`;
   `a` unchanged. Wire the notice text; add the refused-`a` message from
   requirement 6.
4. Go-mode: an `App` flag + `Agent::policy = AutoApprove` on the next turn
   (and a live policy setter for a running turn), a confirmation step, the
   strip segment, the prompt marker, the turn-end announcement, the `:go` /
   `:go off` built-ins, and the session record (mirror `AfkWindow`).
5. Hard-deny set in `needs_approval`/the agent run path that no policy lifts
   (requirement 5), with tests that go-mode still refuses them.
6. Journal: `go` origin + `:journal` display; `:trust` listing (requirement 8).
7. Settings panel: the policy row, in the existing agent section, with the
   warning text; a test that the registry entry and the config field agree
   (DC-050's parity check).
8. Tests: key classification (`A` vs `a`), explicit override (exact match only,
   not a prefix), go-mode confirmation flow, go-mode + `:ro` interaction,
   hard-deny under `auto`, strip lasts for exactly the session, `:trust` output,
   and a settings/config parity test.
9. PTY smoke: stub turn asks for `sudo apt install foo`; press `a` (refused,
   notice names the escapes), then `A` (allowed once, announced), then `:go`
   + confirm and assert the next two destructive steps run without a prompt and
   the strip says `AUTO`.
10. Version `0.15.0` → `0.16.0` (a new capability); CHANGELOG under Added and
    Changed; the ADR is required — this changes a safety decision, so it must
    argue the trade-off against DC-028 explicitly.

## Open questions

- **Is go-mode session-wide, or per-turn?** The owner's phrasing ("just have
   the agent go") suggests session; per-turn would be safer but would ask the
  question again for every task. Recommendation: session, with the loud
  indicator and the turn-end reminder.
- **Does go-mode cover `sudo`?** Recommendation: yes, with the hard-deny set
  from requirement 5 removed from its reach, and a one-time warning naming
  `sudo` explicitly. If the owner prefers, `sudo` can stay gated even under
  go-mode (a "needs a human" set).
- **Expiry?** A 15-minute idle timeout would cap a forgotten session; it also
  surprises. Recommendation: session-only, no timeout, loud indicator.
- **`A` on a *prefix*** (trust `sudo apt` rather than one exact command)? It
  multiplies the risk; recommendation: exact command only, prefixes stay on
  `a` and stay refused for the danger set.

## Definition of done

- [ ] `A` allows the exact destructive command for the session, announced and
      listed in `:trust`
- [ ] `:go` enables auto-run behind a confirmation, with a persistent `AUTO`
      indicator, `:go off`, `Esc` stop and session-only scope
- [ ] `a`'s refusal names the two escapes; no dead ends left
- [ ] Hard-deny set survives go-mode; `:ro` survives go-mode; both tested
- [ ] `approval_policy` in config + settings row + parity test (DC-050)
- [ ] Journal records go-mode origin; `:journal`/`:trust` render it
- [ ] PTY smoke covers refused `a` → `A` → `:go`
- [ ] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped `0.15.0` → `0.16.0`
- [ ] ADR: the go-mode trade-off against DC-028 (and its relationship to
      DC-030's AFK overlay)
- [ ] Task card moved to `tasks/done/`

## References

- DC-028 (destructive commands are gated by design), DC-030 (AFK: read-only
  auto-run), DC-050 (settings parity), DC-017 (read-only mode), DC-073 (turn
  state), DC-090/DC-084 (strip and animation surface for the indicator).
- `src/agent/mod.rs`: `ApprovalPolicy` (~100), `needs_approval` (118),
  `is_destructive` (135), `is_read_only_command` (200), `set_afk` (608),
  `run_command` (879).
- `src/ai/trust.rs` (`TrustRules`, `classify_approval_key`), `src/app.rs`
  (`handle_turn_key` 7666, `resolve_approval` 7723, `toggle_afk` 8383,
  `ActivityEntry` 355, `head_lines` 1098), `src/hud/strip.rs`, `src/config`.
- Cards 105-108 (same session), 062/077/095 (the cards still open before this
  batch).
