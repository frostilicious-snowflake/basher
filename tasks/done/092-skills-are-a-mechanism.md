# 092 — Skills are a mechanism the assistant is taught, not a roster it is fed

- **Type**: bugfix
- **Phase**: Phase 2 (assistant)
- **Origin**: owner's written report (`bug_report.md`) plus their sharpening:
  "we don't want basher to be stuck with the three native skills. it should only
  know about how to save a skill and how to get the skills. Not be fed three of
  them only."

## Description

The assistant answered "no, skills are a fixed built-in list you can only read" —
confidently, without looking anything up. Three separate causes:

1. The instructions described a *roster* and never the *mechanism*: the index
   said "call the `load_skill` tool with one of these names", the tool said "by
   name … listed in the Skills section". Nothing about the TOML format, the
   directory, that the directory is re-read, or that the assistant (which has
   `write_file`) can add one — so "one of these names" read as a closed set.
2. The section was injected only when at least one recipe existed, so an empty
   directory left the model with no knowledge of skills at all.
3. `skills::seed()` re-created every *missing* seed file on every launch, so the
   three built-ins were permanent: delete `commit.toml` and it came back.

Acceptance: the mechanism is taught always; the roster is presented as state;
a recipe the user edits or deletes survives every later launch.

## Architecture

- `src/agent/prompt.rs` — the always-on Skills section (format, directory, how
  to read, how to write, re-read every turn; `load_skill` named only when the
  tool is registered) with the roster under `Installed right now:` and an
  explicit empty state; a working-agreement line that "I cannot" must be
  checked, not assumed.
- `src/skills.rs` — `seed()` split into a path-taking `seed_skills()` that fills
  the folder **once** (only when it does not exist); the `:skills` empty notice
  mentions how to add one.
- `src/tools/load_skill.rs` — the description carries the same mechanism facts.
- Decisions: DC-079 (rewritten from the first, roster-centric pass of this
  session; extends DC-023 and DC-026).

## Requirements

1. The Skills section is present on every turn, with or without recipes.
2. It teaches: one TOML file per skill, `name`/`description`/`prompt`/`tools`,
   the real directory, that it is re-read, and that `write_file` adds one.
3. `load_skill` is named only when it is actually registered (DC-026).
4. The roster is labelled as state ("Installed right now:") and the empty case
   says so plainly.
5. The first-run examples are written once; a deleted or edited recipe is never
   resurrected or overwritten.
6. The working agreement tells the model to check its capabilities instead of
   assuming them.

## Implementation plan

1. E2E first: `scripts/smoke_skills.py` reads the system prompt out of the model
   request body — 4 of its 5 checks fail against the previous build.
2. The prompt (mechanism always, roster as state, conditional tool mention).
3. `seed_skills()` + the regression test for the deleted-recipe rule.
4. The tool description; ADR (DC-079), README, CHANGELOG, version `0.6.1` →
   `0.6.2`.

## Open questions

- The chosen option was B1 (first-run examples, deletable). Going
  further — shipping no examples at all — remains a one-line change
  (`SEED_SKILLS` empty) if the owner ever wants it.

## Definition of done

- [x] Code written and run (smoke verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-079)
- [x] Task card moved to `tasks/done/`
- [x] `bug_report.md` deleted (it asked not to be committed)

## References

- DC-079 (this change), DC-023 (skills as real files), DC-026 (the honest tool
  list), DC-049 (notes — the same index pattern).
- `scripts/smoke_skills.py`, `src/skills.rs` (the seed rule).
