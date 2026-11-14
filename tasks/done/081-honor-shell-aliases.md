# 081 — Honor aliases and functions from the shell's rc files

- **Type**: bugfix (line routing)
- **Phase**: Phase 4
- **Origin**: owner report: "after the latest changes in the codebase basher no
  longer seems to honor aliases from .bashrc. is that so? if yes, please fix
  it and then push the fix"

## Description

With an assistant configured, typing an alias such as `ll` did not run it in
the shell; the line went to the assistant. The shell spawn was correct
(`bash -il` loads the rc chain), but the pre-shell router (DC-044) recognised
only PATH executables, shell built-ins and path-shaped tokens as commands. An
alias is none of those, so an unknown first word of any length was treated as
prose and routed to the AI.

Acceptance criteria:

1. Alias and function names from the user's shell rc files are part of the
   router's command set, for bash, zsh and fish (an unknown/wrapper shell reads
   the bash files).
2. Parsing is pure file reading: no shell is spawned on the startup path.
3. A definition typed during the session (`alias`, `unalias`, a function) is
   learned for the next line.
4. The ghost-text trigger uses the same set (no NL suggestion for an alias).
5. A phrase still routes straight to the assistant; the 127 seam remains the
   safety net for a name the parser cannot see.
6. The existing intent-routing smoke proves an alias and a function run in the
   shell, with no regression in the other cases.

## Architecture

- `src/input/shell_defs.rs` (new): pure parser (`names_in`, `learn`) plus the
  rc-file list per shell (`rc_files`, `names`).
- `src/input/mod.rs`: registers the module.
- `src/app.rs`: `executable_names` → `known_commands`, extended from
  `shell_defs::names(&$SHELL, dirs::home_dir())`; the router closure and the
  ghost trigger read the one set; a submitted line is passed to
  `shell_defs::learn`.
- `src/input/intent.rs`: test that an alias in the caller's set routes to the
  shell.

## Implementation plan

1. Write the parser (aliases, `unalias`, function shapes, quotes/comments,
   continuations) with unit tests.
2. Replace the app's command set and route through it; learn at Enter.
3. Extend `scripts/smoke_intent_routing.py` with an isolated harness home whose
   `.bashrc` defines an alias and a function (`Session(home=…)` and
   `make_clean_shell(source_home=…)` in `smoke_ai_output.py`).
4. Record DC-067, update README and CHANGELOG.

## Open questions

- None. Mid-session `source` of arbitrary files remains unparsed by design; the
  127 seam covers it.

## Definition of done

- [x] Code written and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written (DC-067)
- [x] Task card moved to `tasks/done/`

## References

- DC-044 (route before the shell), DC-067 (this fix), DC-020 (quote ask).
- `scripts/smoke_intent_routing.py` — 8 checks, all passed.
