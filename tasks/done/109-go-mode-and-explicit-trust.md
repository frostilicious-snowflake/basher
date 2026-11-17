# 109 — There is no way to tell the agent "just go"

- **Type**: feature (trust model + settings)
- **Phase**: Phase 3 — routing/trust, with a settings surface.
- **Status**: **Done (0.19.0).**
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

- [x] `A` allows the exact destructive command for the session, announced and
      listed in `:trust`
- [x] `:go` enables auto-run behind a confirmation, with a persistent `AUTO`
      indicator, `:go off`, `Esc` stop and session-only scope
- [x] `a`'s refusal names the two escapes; no dead ends left
- [x] Hard-deny set survives go-mode; `:ro` survives go-mode; both tested
- [x] `approval_policy` in config + settings row + parity test (DC-050)
- [x] Journal records go-mode origin; `:journal`/`:trust` render it
- [x] PTY smoke covers refused `a` → `A` → `:go`
- [x] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Version bumped `0.18.0` → `0.19.0` (the plan's `0.15.0 → 0.16.0`
      predates cards 105-111)
- [x] ADR: the go-mode trade-off against DC-028 (and its relationship to
      DC-030's AFK overlay)
- [x] Task card moved to `tasks/done/`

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

## Landed

- **Status**: **Done (0.19.0).**
- **What shipped.** Two levers, both session-only, plus the rails that bound
  them:
  - **`A` (shift) at an approval** trusts *that exact command* for the session.
    `TrustRules` gained `explicit: Vec<String>` + `add_explicit` (refuses only
    empty text), and `auto_approves` now reads **explicit → prefix →
    destructive refusal**: an explicit entry overrides `is_destructive`
    because the user read the precise text; a prefix rule still refuses the
    danger set exactly as DC-028 wrote it. `classify_approval_key` splits the
    two keys (`Char('A')` → `{ trusted: true, explicit: true }`, `Char('a')`
    unchanged). The notice names the command and the scope, `:trust` lists it
    as `(explicit)`, and the list dies with the process.
  - **`:go` / `:go off`** (built-in + two palette rows): AUTO for the session,
    behind a confirmation — one sentence of what it means, then `y` **or a
    repeat `:go`** (the gate consumes only `y`/`n`/`Esc`, so the second `:go`
    falls through to the built-in dispatch; a stray `Enter` never enables it).
    `:new` and `:resume` re-seed the policy from the config; the process exit
    is the last reset; nothing is persisted.
- **Impossible to miss, impossible to forget.** A warning-coloured
  `⚠ AUTO: runs without asking — :go off` segment in the strip that the width
  rules **never drop** (it joins `basher` and the mode as a survivor — the AFK
  banner drops after cost, this one does not); the prompt marker changes
  (`> ⚡ you: …` / `> ⚡ {prompt}` — the glyph rides *after* the two-character
  marker, because `wrap_head_line` splits the marker off by character count and
  a wide glyph inside it would break the fit invariant); every auto-run step
  keeps the head's `⚙ auto-approved` mark; and a turn that ends says
  `ran N commands on its own — AUTO still on` (with `N = 0` on a turn that ran
  nothing, so the first turn after enabling says it too).
- **The rails.** `:ro` is checked before any policy, so read-only mode survives
  AUTO untouched. The **hard-deny set** — `mkfs` (any form), `dd of=/dev/…`,
  `rm -rf /` (and `/*`, recursive and forced), and a redirect into a block
  device — is refused **outright** under AUTO (no prompt: nobody is watching to
  answer one) and named in the refusal the model receives, while the two
  confirm policies simply prompt for it as before (which also closes
  `is_destructive`'s `dd of=/dev/sda`-without-`if=` gap). The per-turn round
  ceiling is untouched. The journal records `go` as the origin
  (`Author::Go`, `record_ai_go`, `ToolContext::auto_run`), and `:journal`
  counts those records.
- **The dead end is closed.** A refused `a` now says
  *"dangerous commands can't be trusted with `a` — press `A` to allow this exact
  command, or `:go` to let the session run on its own"*.
- **DC-050 parity.** `agent.approval_policy` (`confirm_risky` default /
  `confirm_all` / `auto`, a serde `snake_case` enum mapped to `ApprovalPolicy`
  by `From`) is read at the three construction sites, has a row in the settings
  panel's **General** section (next to Read-only — there is no "agent" section;
  both are command-gating switches), cycles the field, and carries the same
  warning the runtime banner does. A settings save applies the live policy
  **only when the value actually changed**, so saving something else never
  silently drops a runtime `:go`.
- **The live handle.** `Agent::policy` is an `Arc<AtomicU8>` (initial value from
  the constructor; `with_policy_handle` shares the UI's clone) read once per
  command in `authorize_command` — an atomic load, no mutex anywhere in the hot
  path. `:go`, `:go off` and the settings row all store into the same handle,
  and a unit test proves the flip is visible to an agent that is already built.
- **BR-001 folded in.** `is_lane_edit_key` let no `Ctrl`+character through, so
  `edit_lane`'s `Ctrl+A`/`Ctrl+E` arms were unreachable. The two readline chords
  now reach the lane, `edit_lane` was refactored onto a pure `lane_edit` →
  `LaneEdit` classifier (so "the caret moves" is a real test rather than a
  claim), every other `Ctrl` chord stays Basher's/readline's, and the BR-001 row
  is **deleted from `BUG_REPORTS.md`** in the same change (the file's own rule).
- **New strings, both locales.** `locales/{en,sv}/settings.ftl` gained
  `settings-approval-policy` + the three value words + `-hint` + `-auto-hint`;
  `locales/{en,sv}/commands.ftl` gained `palette-go` / `palette-go-off`.
  `scripts/i18n_check.py --locales` reports **OK: 2 locales, 518 keys,
  placeholders match**. The strip banner, the notices and the `:trust` report
  are plain English, like every other notice and strip banner in the app (the
  catalogue covers the panel, the wizard, the splash and the palette).
- **Verification**: `cargo test` **1451 passed / 0 failed / 3 ignored** (22 new
  tests: the hard-deny set and `needs_approval` for it, AUTO's prompt-free
  refusal, `:ro` under AUTO, the tool context's `auto_run`, the live handle,
  the wire-form round trip and the config mapping, the explicit list's
  exact-match semantics/dedup/clear, the `:trust` report, `A` vs `a`, the `:go`
  flow and its key set, the config round trip and the settings parity, the
  strip's AUTO segment (including "never dropped"), the prompt marker, the
  step tag and count, the journal's `go` origin, the BR-001 chords);
  `cargo fmt --check` clean; `cargo build --release` clean;
  `scripts/smoke_go_mode.py` **24/24** (new, PTY, stub LLM + isolated config,
  pyte for every screen assertion: `a` refused with both escapes, `A` allowing
  the exact command once, `:go` + `y` running two destructive steps with no
  prompt, the `AUTO` segment, the turn-end announcement, `:trust`'s whole
  truth, `:go off` restoring the prompt, the hard-deny command raising no
  prompt and never reaching the shell, and the journal's `go` origin).
  No regressions: `smoke_human_lane.py` 14/14, `smoke_cancel_command.py` 5/5,
  `smoke_turn_control.py` 7/7, `smoke_gate_ownership.py` 22/22,
  `smoke_foreground_passthrough.py` 4/4 (`smoke_app_mode.py` /
  `smoke_split_panel.py` keep their known pre-existing failures — BR-006/BR-007
  — and were left alone).
- **Deviations & risks.** The smoke's destructive commands are deliberately
  harmless when they actually run (`sudo -n true` fails fast without a password;
  the `rm` targets are nonexistent temp paths), because the harness must prove
  the *gate*, never a real install — the card's `sudo apt install foo` would
  hang on a password prompt or, with passwordless sudo, really install
  something. The prompt marker is `> ⚡ {prompt}` rather than a replaced marker,
  for the wrapper's character-count reason above. The hard-deny set is
  syntactic: an obfuscated form is not caught — the rails bound the common
  catastrophe, they are not a sandbox. A **refused** command (a denial, a
  read-only refusal, a hard-deny) still leaves no transcript step: the refusal
  is the model's tool result, which is pre-existing (card 021's design) and
  deliberately not widened here. `Ctrl+A`/`Ctrl+E` at a *pending approval* are
  still the gate's `a` (so they allow) rather than lane edits — BR-001 is fixed
  for the lane's own case, and DC-095's approval rule is untouched. `:go` is
  typed at the prompt, so a mid-turn `:go` is not reachable through the lane;
  the live handle still applies it whenever it is accepted, and the settings
  row is the mid-turn surface.
- **ADR**: DC-096 (the exact-command trust key; the session AUTO and why it is
  never one keystroke; the hard-deny set as the bound on DC-028; the live
  atomic policy; the loudness contract; the relationship to DC-030's AFK
  overlay — AFK *widens* what is gated and auto-runs only read-only commands,
  AUTO *removes* the gate for the session and keeps the hard-deny set, and the
  two are independent flags).
