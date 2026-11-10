# 049 — The web-search sub-flow: explicit rows, and stop advertising what it
# does not need

- **Type**: bugfix (owner feedback on the approved mockups: "Why are we even
  telling the user of the things we DON'T have, like 'no root * no docker'.
  wtf man? Skip the whole 'Notes' line." plus the mockup's explicit action rows)
- **Origin**: the sub-flow's consent and failure screens listed their ways out
  in a hint line at the bottom rather than on the screen.

## Changes

1. **No negation**: the consent screen says what the install *is* ("uv + a
   private Python environment, run by granian", the size, the directory, the
   exact commands) and never what it does not need; the mode option's note and
   the settings panel's meta line dropped "no root"/"no docker" too. A test
   now asserts those words cannot come back.
2. **Explicit rows** on the two screens where the way out mattered:
   `▸ Install and continue` / `Continue without web search (s)` on the consent
   screen, and `▸ Retry the install` / `Connect to an instance I run (c)` /
   `Continue without web search (s)` on the failure screen — the footer keeps
   the same keys, so nothing new has to be learned.
3. The skip test now accepts either form (row or hint) and still asserts that
   `s` closes the sub-flow and leaves web search off in every phase.

## Verification

- `cargo test`: 999 pass (including the new "no negation" assertion).
- `scripts/smoke_wizard_searxng.py` 14/14; the opt-in real-install smoke
  (`scripts/smoke_searxng_real.py`) was updated for the new consent wording.
