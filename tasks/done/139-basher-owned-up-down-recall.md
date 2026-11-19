# 139 — Basher-owned ↑/↓ recall

- **Type**: feature
- **Phase**: Phase 3
- **Origin**: BR-016 (owner: "`:settings` and a prose line routed to the agent do not show on ↑ — only commands do; can these come back too?")

## Description

↑ is the shell's readline history, so a `:`-builtin (its Enter is swallowed and
the line erased) and a prose turn (routed to the agent before the shell sees it)
never reach bash's history. Basher's own `Ctrl+R` misses them too — it reads the
journal, and only shell lines are journaled as `human`.

**Fix**: Basher owns ↑/↓ at the shell prompt. One recall list holds shell
commands, `:`-builtins and prose turns, so all three come back. The list is
seeded lazily from the journal's **human** records (so earlier sessions'
commands still come back, as readline's own history would) and appended on every
submission (shell prompt, AI mode, the human lane). ↑ walks back, ↓ walks
forward, and ↓ past the newest restores the line that was there when the browse
began. Any other key ends the browse (readline's behaviour).

The insert reuses the `Ctrl+R` mechanism: `Ctrl+U` + the line's bytes, then the
mirror is synced, so a recalled `:`-command is intercepted on Enter.

## Requirements

1. ↑ at the shell prompt recalls the newest entry; ↑ again walks older; ↓ walks
   newer; ↓ past the newest restores the stashed line.
2. Built-ins and prose turns are in the list, not just shell commands.
3. The list is seeded from the journal's human records (lazy — no launch cost)
   and appended on every submission.
4. ↑/↓ over a full-screen app, a foreground program, the human lane, a running
   turn, or AI mode are **not** stolen.
5. Consecutive duplicates collapse; the list is bounded.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## References

- BR-016, DC-011 (built-ins), DC-056 (journal), task 019 (fuzzy history)
