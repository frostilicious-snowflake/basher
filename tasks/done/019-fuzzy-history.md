# 019 — Fuzzy history picker (Ctrl+R over the journal)

- **Type**: feature (research pick #5, effort M)
- **Phase**: after task 013 (needs the journal)
- **Context**: Atuin is the most-beloved shell tool in the research; shipping it
  *inside* basher — with AI-authored commands included — is an instant differentiator.

## Requirements

1. `Ctrl+R` opens a full-screen (or overlay) fuzzy picker over
   `journal/commands.jsonl`: rows like `12:04  ~/dev/api  docker compose up -d`
   (time, cwd, command). AI-authored commands appear too (marked `⚙`).
2. Fuzzy matching (subsequence or simple scoring — no heavyweight deps unless
   justified); most-recent-first ordering; Enter inserts the command at the prompt
   **editable** (does not run); a modifier or second key can run directly (pick a
   binding and document it).
3. `Tab` cycles scope: global → this-directory → this-session (the monorepo
   killer feature; cwd comes from the journal records).
4. Exit-code coloring: rows show `✓`/`✗` where the code is known (AI-run commands
   today; human exit codes land with the future shell-integration card — do not
   fake them).
5. Works in shell mode; the picker must intercept keys cleanly and restore the
   shell prompt state on Esc. In AI-mode, Ctrl+R is reserved (or opens the same
   picker for inserting into the AI editor — pick one and document).
6. Tests: fuzzy scoring, scope cycling, insertion bytes, journal reading, empty
   journal degradation.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed
- [x] Task card moved to `tasks/done/`

## Files

new `src/history/` (store read + fuzzy), `src/input/mod.rs`, `src/app.rs` (picker UI),
E2E driver.
