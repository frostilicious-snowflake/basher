# 171 — Windows shell style: `:settings` and wizard parity

- **Type**: feature
- **Phase**: cross-platform (plan 113; tier 2 — Windows)
- **Status**: **Scoped — no implementation.** Resolved in
  `plans/113-windows-bash-shell.md`. This is plan card **113b**.
- **Origin**: plan 113 / DC-050 — anything the wizard can set must be editable
  from `:settings` afterwards.
- **Depends on**: 170 (the config key and the seam branch).

## Description

Expose the Windows shell style wherever configuration is edited: a **`:settings`
row** and a **wizard step** (Windows only), both labelled **"Windows shell"** and
both writing `ui.windows_shell`. The choice feeds `shell_profile()`; a change
takes effect on the next spawn. This is the DC-050 parity half of plan 113.

## Architecture

- `src/settings/` (the panel composes its body; DC-114's one interaction
  grammar — `↑`/`↓` move focus, `←`/`→` change the focused row's value, `Enter`
  activates; a shell-style row is a value-bearing cycle, no new idiom).
- `src/wizard/` (a guided step, Windows only).
- `locales/{en,sv}/settings.ftl` (both locales; `scripts/i18n_check.py`).
- Reuses the config plumbing from card 170.

## Requirements

1. A `:settings` row for the Windows shell style, shown **only on Windows**,
   cycling `bash` / `powershell`.
2. A wizard step for the same, shown only on Windows.
3. Both write `ui.windows_shell`; the new value drives the next `shell_profile()`.
4. `en` and `sv` strings for the row, the step and its help.
5. No new interaction grammar (DC-114); the wizard keeps its guided screens.

## Implementation plan

1. Add the `:settings` row (platform-gated) + its locale keys.
2. Add the wizard step (platform-gated) + its locale keys.
3. Wire both to `ui.windows_shell`.
4. Tests: the row/step appears on Windows and not elsewhere; the value round-trips
   into config; `scripts/i18n_check.py` passes.

## Open questions

None.

## Definition of done

- [ ] `:settings` and the wizard both expose the Windows shell style (DC-050),
      Windows only.
- [ ] The value round-trips into `ui.windows_shell`.
- [ ] `en` + `sv` strings present; `scripts/i18n_check.py` passes.
- [ ] **Verified on Windows** (the row is platform-gated).
- [ ] `cargo fmt --check` clean; version bumped per `AGENTS.md`.
- [ ] Session summary in `CHANGELOG.md` `[Unreleased]`; card moved to
      `tasks/done/`; working tree clean.

## References

- `plans/113-windows-bash-shell.md`; DC-050, DC-114.
- Cards 170 (the seam), 174 (the provisioning entry points share these surfaces).
