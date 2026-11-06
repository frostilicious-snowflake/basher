# 012 — Config layout: skills folder (AI-available recipes) + plugins placeholder

- **Type**: feature (foundation)
- **Phase**: before undo/status work; small but unlocks later cards
- **Reported**: 2026-11-06 owner decision: skills are **not** user-invoked commands —
  they are recipes made available **to the AI**, so "the AI's life is easier". The
  human can inspect but never directly invoke.

## Layout

```
~/.config/basher/
  config.toml      # exists
  sessions/        # exists
  journal/         # task 013
  skills/          # NEW: *.toml recipes
  plugins/         # NEW: reserved, empty, README only
```

## Skill file format (TOML)

```toml
name = "commit"
description = "Write a commit message from the staged diff"
prompt = "Look at the staged changes and write a conventional commit message."
tools = ["files/read", "execute"]   # allowlist; default: read-only set
```

## Requirements

1. Load all `skills/*.toml` at startup (and re-check lazily per turn); invalid files
   produce a notice, never a crash.
2. **AI availability**: at turn start, inject a compact skill index into the system
   prompt (`name — description` lines). The agent gets a small `load_skill` tool that
   returns a skill's full prompt text + tool allowlist when the model decides one
   applies. No user-side invocation path.
3. `:skills` builtin **lists** installed skills (name + one-line description) for
   human inspection only — it must not run anything.
4. Seed 2-3 built-in skills as files on first run (or embedded defaults written to
   the folder): `explain` (explain the last output), `commit`, `summarize`.
5. `plugins/` gets a placeholder README: "reserved for future extension; not yet a
   plugin system" — deliberately unimplemented.
6. ADR (DC-023): skills are AI-available recipes; direct invocation rejected;
   plugin system deferred.
7. Tests: parsing (valid/invalid/missing fields), injection format, load_skill tool
   behavior (unknown name, allowlist respected), :skills listing.

## Definition of done

- [ ] Code implemented and run end-to-end
- [ ] All tests pass; clippy + fmt clean
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-023)
- [ ] Task card moved to `tasks/done/`

## Files

`src/config/` or new `src/skills.rs`, `src/agent/prompt.rs` (index injection),
`src/tools/` (load_skill), `src/input/builtins.rs` (:skills).
