# 021 — Trust-aware approvals: describe + always-allow prefixes + danger highlighting

- **Type**: feature (research pick #4, effort M)
- **Phase**: medium; prerequisite for AFK mode (025)
- **Context**: approval fatigue is the top agentic-terminal friction; the E/D/A triad
  (execute/describe/abort) is the market's most-cited good pattern. Basher has y/N
  today; this adds graduated trust without opt-out creep.

## Requirements

1. The approval prompt `allow? [y/N] <command>` gains `d` (describe) and `a`
   (always): `allow? [y/N/d/a] <command>`.
   - `d`: a small model call explains what the command will do (sidecar-free —
     just the command text), shown inline, then re-prompt y/N.
   - `a`: promotes the command's **prefix** (first token(s), e.g. `docker compose`,
     `git status`) to a session allow-list; subsequent matching commands auto-run
     with a dim `auto-approved` tag in the transcript.
2. **Danger highlighting**: destructive tokens (`rm`, `sudo`, `dd`, `mkfs`, `>`,
   `>>`, `chmod`, `chown`, `kill`, `--force`…) render red inside the approval line.
3. Rules live in session state (`:trust` lists/clears them); config persistence is
   a later concern (note it in the ADR). Allow-list matching is prefix-token based
   and must never auto-approve a command containing a dangerous token (hard deny
   list always re-prompts).
4. Read-only mode interplay: `a` cannot bypass read-only policy.
5. Tests: prefix rule storage/matching, hard-deny behavior, describe flow (stub
   model), transcript tags, `:trust` listing/clearing, highlighting spans.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## Files

`src/app.rs` (approval keys + rules), `src/ai/session.rs` (rules state),
`src/input/builtins.rs` (:trust), E2E driver.
