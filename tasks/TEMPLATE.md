# TEMPLATE — Task Card Template

> Copy this file for new task cards. Replace all placeholders.
> Naming: `NNN-short-description.md` (lowercase, hyphens).

# NNN — Short description

- **Type**: feature / bugfix / refactor / chore / research
- **Phase**: Phase 1 / Phase 2 / Phase 3 / Phase 4
- **MODEL**: (optional) specific model for delegation, e.g. `glm-cloud`, `general`
- **Origin**: where this came from (owner request, bug report, roadmap item)

## Description

What needs to be done. Be specific. Include acceptance criteria.

## Architecture

Relevant files, existing code to read, patterns to follow. Link to DECISIONS.md DC-xxx if applicable.

## Requirements

1. Requirement 1
2. Requirement 2
3. ...

## Implementation plan

Step-by-step implementation plan. Each step should be small enough to verify independently.

1. Step 1
2. Step 2
3. ...

## Open questions

- Any questions that need owner input before starting.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`
- [ ] Working tree clean (`git status --short` empty; ignored runtime dirs
      excepted)

## References

- Links to relevant DECISIONS.md entries, README sections, other task cards.
