# MALL — Task Card Template

> Copy this file for new task cards. Replace all placeholders.
> Naming: `NNN-short-description.md` (lowercase, hyphens).

# NNN — Short description

- **Typ**: feature / bugfix / refactor / chore / research
- **Fas**: Phase 1 / Phase 2 / Phase 3 / Phase 4
- **MODEL**: (optional) specific model for delegation, e.g. `glm-cloud`, `general`
- **Ursprung**: where this came from (owner request, bug report, roadmap item)

## Beskrivning

What needs to be done. Be specific. Include acceptance criteria.

## Arkitektur

Relevant files, existing code to read, patterns to follow. Link to DECISIONS.md DC-xxx if applicable.

## Krav

1. Requirement 1
2. Requirement 2
3. ...

## Genomförandeplan

Step-by-step implementation plan. Each step should be small enough to verify independently.

1. Step 1
2. Step 2
3. ...

## Öppna frågor

- Any questions that need owner input before starting.

## Klart betyder

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written if a decision was made or changed
- [ ] Task card moved to `tasks/done/`

## Referenser

- Links to relevant DECISIONS.md entries, README sections, other task cards.
