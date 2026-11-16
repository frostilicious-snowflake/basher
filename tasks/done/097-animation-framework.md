# 097 — Animations: a master switch and a pluggable effect registry

- **Type**: feature
- **Phase**: Phase 4 — UI polish (new surface: `ui.animations`).
- **Status**: **Done (0.8.0).** The framework the effect cards (098–103) plug
  into. The registry, the master/per-effect switches, the frame clock and the
  `:settings` rows are live; the six effects are **registered and inert** —
  each card fills in its own `src/anim/<effect>.rs` (see *Landed* below).
- **Origin**: owner request — *"can we add animations for the panel … how about
  adding a nice smooth effect for some standard commands, like clear … ls -lh
  sort of drop each line down … For this we absolutely need a setting to turn it
  off! But something nice, tasteful would be nice."* Follow-up owner decision —
  *"why not adding all of them, but expose all of them individually under
  settings. One Animations on/off. If on, individually turn them on / off. If we
  add this in a nice modularized way, it might be easy to add more later on
  without making the code heavier … if we do it in a way so that they can
  completely plugged out."*

## Description

A **modular animation system**: one master switch plus one switch per effect,
behind a seam that makes every effect a self-contained, addable/removable unit.
The app already animates (the splash, the reasoning spinner, the ghost spinner,
the banner glide) inside the main render loop, but each does its own timing.
This card gives them — and the new effects — one home and one policy.

The design goals, in the owner's terms:

1. **One master switch** (`ui.animations`), on by default.
2. **A per-effect switch** for each effect, reachable in `:settings` (parity,
   DC-050) and on by default under the master.
3. **Fully pluggable**: adding an effect is one file plus one registration;
   removing one leaves no residue. "Completely plugged out" means the framework
   never assumes a fixed set — no `match` over an enum of effects in the hot
   path, no per-effect fields threaded through `App`.
4. **Zero cost when off**: an effect that is disabled (or whose preconditions
   fail) must add no per-frame work and must not keep the loop awake.

## Architecture

- **The seam**: a new `src/anim/` module with an `Effect` trait and a small
  `Animations` registry. Sketch (names to be finalised in implementation):

  ```rust
  /// One self-contained animation. An effect owns its own clock and state;
  /// the registry only decides when it runs and when it paints.
  pub trait Effect {
      /// The config key / settings-row action that toggles it (parity).
      fn id(&self) -> EffectId;
      /// Start (or restart) toward `goal`; called by the surface that changes.
      fn start(&mut self, goal: Goal, now: Instant);
      /// Advance; returns whether a repaint is needed and whether it is done.
      fn tick(&mut self, now: Instant) -> Step;
      /// Paint over/into the frame (usually a `Buffer` post-pass).
      fn paint(&self, buf: &mut Buffer, area: Rect, now: Instant);
      /// Whether the environment allows it at all (tty, not tmux, colour …).
      fn allowed(&self, env: &Env) -> bool;
  }
  ```

  `Animations` holds `Vec<Box<dyn Effect>>` (or an array of `Option<…>` behind
  an index by `EffectId`), a resolved on/off table from the config, and the
  environment gate. Registration is one line — the same shape as `theme::THEMES`
  and `i18n::LANGS`: a table plus a module per entry.
- **The frame clock**: effects report "animating" and the app loop uses a fast
  poll timeout (`ANIM_FRAME`, target ~60 fps, capped) only while at least one
  effect is active; otherwise the existing `POLL_TIMEOUT` and the zero-cost
  block-on-input path are unchanged. This mirrors the existing spinner tick
  (`src/app.rs:2345`) and the splash's own loop.
- **Where effects hook in**: the registry is ticked once per loop pass and
  painted once per frame (`App::draw`, after the grid, before the cursor).
  Surfaces call `animations.start(EffectId::…, goal)` at their event
  (panel open/close, transcript commit, `clear` seen, a new output burst, a
  modal opening, a line submitted).

## Requirements

1. `ui.animations` (master, `bool`, default `true`) and a per-effect table
   (e.g. `ui.animation.{panel,transcript,clear,output,modal,prompt}`, each
   `bool`, default `true`). Exact JSON shape decided at implementation; it must
   round-trip through `Config` and appear in `:settings` (DC-050).
2. `:settings` → **Appearance** gains an **Animations** row (master `[ ON ]` /
   `[ OFF ]`) and, indented under it, one row per effect — only shown while the
   master is on (the AI-mode rows' pattern, DC-053/DC-064).
3. Single source of truth for "may we animate": tty + colour + not
   `BASHER_REDUCE_MOTION` / `NO_ANIMATIONS` + not `tmux`/`screen` (reuse the
   splash's `capabilities()`), and per-effect preconditions (never over a
   full-screen app; never on a non-tty).
4. Adding an effect touches: one new `src/anim/<effect>.rs`, one row in the
   registration table, one `EffectId`, one config field, one settings row, its
   i18n keys. Nothing else.
5. Zero idle cost: with every effect off (or idle) there is no extra timer, no
   extra `Buffer` pass, no extra wake.

## Implementation plan

1. `src/config/mod.rs`: add the `ui.animations` shape + load/save + defaults +
   tests; keep old configs loading (serde default).
2. `src/anim/mod.rs`: the `Effect` trait, `EffectId`, `Animations` registry,
   the environment gate, and a pure unit-testable `tick`/`paint` dispatch.
3. `src/app.rs`: tick the registry each pass; extend the frame loop to the fast
   timeout only while animating; paint in `draw`; wire the surfaces' `start`.
4. `src/settings/*`: the Animations master row + per-effect rows (layout +
   key/mouse), with tests.
5. `locales/{en,sv}`: the new keys; README § Configuration + § Settings panel;
   a DC for the design; CHANGELOG; version bump (feature → `y`).

## Open questions

- Config shape: `ui.animations: bool` + `ui.animation: {…}` map, or a single
  nested object `ui.animations: { enabled, effects: {…} }`? Decide before step 1
  (serialization + parity both ride on it).
- Should the splash/spinner/banner be migrated *into* the registry in this card,
  or left as-is and only the new effects registered? (Recommend: register the new
  effects here; migrate the existing ones in a small follow-up so the diff stays
  reviewable.)
- Defaults for the riskier effects (the output cascade delays output): all on
  under the master, or cascade default off? (Recommend: all on; the master is the
  one switch the owner asked for.)

## Landed

- `src/anim/{mod,panel,transcript,clear,output,modal,prompt}.rs`: the `Effect`
  trait (`start` / `cancel` / `tick` / `paint`), `EffectId`, `Goal`, `Step`, the
  `Animations` registry (resolve / start / tick / paint) and `allowed()`. The
  six effects are registered; each paints nothing until its card.
- `src/config/mod.rs`: `AnimationConfig`, `ui.animations` (master, default on)
  and `ui.animation.*` (per effect, default on).
- `src/settings/{layout.rs,mod.rs}`: `RowAction::ToggleAnimations` and
  `ToggleAnimation(&'static str)`; the Appearance rows are built from `EFFECTS`.
- `src/splash/mod.rs`: `animated_ok()` — one environment policy for the splash
  and the registry.
- `src/app.rs`: the `animations` field, `apply_config` re-resolve, the loop tick
  (`dirty` while running), `ANIM_FRAME`, and the `draw` post-pass.
- `locales/{en,sv}/settings.ftl` (7 keys each); README § Configuration and
  § Settings panel; **DC-084**; the stdlib-only
  `scripts/smoke_animation_settings.py` (the live panel renders the master and
  all six effect rows; the master toggle persists to the config file and hides
  them on reopen).

Verified: `cargo test` 1331 passed / 0 failed / 3 ignored, `cargo fmt --check`
clean, `scripts/i18n_check.py` OK (508 keys). Version 0.7.2 → 0.8.0.

## Definition of done

- [x] Code written and run (smoke-verified)
- [x] All affected tests pass; `cargo fmt --check` clean
- [x] New config options reachable from `:settings` (DC-050)
- [x] ADR written (the framework's seam + the master/per-effect policy — DC-084)
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] Card moved to `tasks/done/`

## References

- `src/app.rs` (the loop + `draw`), `src/splash/mod.rs` (`capabilities()`,
  `env_flag`), `src/theme.rs` / `src/i18n.rs` (the table-plus-module pattern to
  copy), `src/settings/layout.rs` (`RowAction`).
- Effect cards: 098 (panel slide/wipe), 099 (transcript flow), 100 (`clear`
  vacuum), 101 (output cascade), 102 (modal fade/slide), 103 (prompt accent).
