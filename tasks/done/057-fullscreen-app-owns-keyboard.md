# 057 — Full-screen apps own the keyboard: stop Basher interception in alt-screen mode

- **Type**: bugfix (severe input-interception bug)
- **Phase**: Phase 1 (do before any more key-bound features)
- **Origin**: owner, 2026-11-10: "I edited a file in nano, but trying to exit it
  with ctrl+x started the agent and the agent is talking about what just
  happened (but seemingly hallucinating). Point is, I can't exit nano."
- **Status**: open — approved for the 2026-11-10 sprint (do first: the nano bug
  is a blocker).

## The bug in one sentence

Basher's hotkeys and line interception are applied to **every** key event, with
no notion of "a full-screen app currently owns the screen", so `Ctrl+X` in nano
runs *explain last output* instead of exiting nano, `Ctrl+Q` quits Basher, and
even plain typing plus Enter can be mistaken for a shell line.

## Evidence / investigation (2026-11-10)

- Basher starts the PTY with `TERM=xterm-256color`
  (`src/terminal/pty.rs`). Under that TERM, nano enters the alternate screen —
  verified by capturing a real nano session through `script`; the stream
  contains `ESC[?1049h`. `nano`, `vim`, `less`, `htop`, and friends all use the
  alternate screen. The vendored `alacritty_terminal` 0.26 tracks this as
  `TermMode::ALT_SCREEN` (`src/terminal/state.rs` already exposes
  `mouse_mode() -> TermMode`).
- The key router in `src/app.rs` (`Event::Key`, around lines 2060–2240) runs,
  in order: modal handlers, `is_history_key` (`Ctrl+R`), `topbar_action`
  (`Alt+S/A/R`), `explain_key_gate` (`Ctrl+X`), `compact_key_gate` (`Ctrl+K`),
  `is_ai_mode_toggle` (`Ctrl+Space`), palette (`F1`), ghost text, then the
  `LineWatcher` `:`-command interception and intent routing. **None of these
  checks whether the PTY is in the alternate screen.**
- `input::from_key` (`src/input/mod.rs`) also turns `Ctrl+Q` into
  `InputAction::Quit` unconditionally, before any PTY forwarding.
- The `LineWatcher` (`src/input/builtins.rs`) mirrors plain printable keys even
  while nano has the screen. Enter then yields a "submitted line": a line of
  editor text can hit `intent::route` and start an AI turn (the input is
  erased with `KILL_LINE` sent to nano), or a `:...` line can run a Basher
  builtin. This is broader than the hotkey bug and must be gated too.
- The `Ctrl+X` turn attached `OutputCapture` (`src/ai/capture.rs`) — a
  byte-stream capture that splits on newlines. A full-screen app renders with
  cursor-addressing escapes, not newlines, so the model received a misleading
  flattened screen. That explains "the agent is talking about what just
  happened (but seemingly hallucinating)".
- Secondary damage: app keystrokes can be recorded as shell submissions in
  `shell_log`, the pending-command state, and the journal; `KILL_LINE` can be
  written into an app's input; ghost text can fire from app typing.

## Decision to make

The owner offered two directions:

- **A (this card):** completely turn off Basher's keyboard surface while a
  full-screen app owns the screen. Every key goes to the app, with one explicit
  escape hatch back to Basher.
- **B (task 058):** split the display into the app's main pane and a Basher
  side panel that receives the main pane's screen as context at prompt entry.

**057 is required either way.** Even with the side panel, the app pane must
never have its keys intercepted when the app has focus. Build 057 first; 058
changes where the Basher surface lives, not whether app focus is exclusive.

## Resolving the split-view conflict (owner question, 2026-11-10)

057 must not be read as "Basher has zero keys in app mode" — that would make a
panel that is off by default impossible to open. The rule is:

> The app gets every key it needs. Basher keeps **exactly one deliberate,
> documented escape gesture**; every other key is forwarded.

That one gesture can be the panel toggle. Recommended:

- **Topbar `Panel` item (primary).** The topbar row is already Basher's over
  any app, including apps that track the mouse (DC-022). A click opens the
  panel with **no keyboard interception at all**.
- **`Ctrl+Alt+B` (keyboard path).** One reserved chord in the `Ctrl+Alt+*`
  namespace Basher already uses for terminal-level actions. It is unlikely to
  collide with nano/vim/htop. The topbar advertises it while in app mode:
  `Panel(Ctrl+Alt+B)`.
- When the panel is closed, the gate is strict: every key except
  `Ctrl+Alt+B` is raw app input. When the panel is focused, it is a normal
  Basher surface and `Esc` returns focus to the app.

This is a deliberate exception, not a leak: the routing test should assert
that `Ctrl+Alt+B` is the *only* key that never reaches the PTY in app mode.
If the owner prefers a literal zero-key policy, drop the chord and keep the
topbar item (mouse-only access), but then there is no keyboard-only path to
the panel.

## Proposed design

1. **One predicate, one place.** Add
   `TerminalState::app_owns_screen() -> bool` (or `screen_mode()`) reading
   `TermMode::ALT_SCREEN`. It is live state: set on `?1049h`, cleared on
   `?1049l`, so shortcuts return automatically when the app exits. Keep it as
   the single source of truth, like `mouse_mode()` for DC-022.
2. **Gate the whole keyboard path.** At the top of `Event::Key` (after any
   Basher modal that is already open, which cannot be opened from app mode),
   if `app_owns_screen()` then:
   - the **only** intercepted key is the escape gesture (`Ctrl+Alt+B`,
     recommended) — handle it, then return; nothing else is Basher's;
   - forward every other key to the PTY **verbatim**, including `Ctrl+Q`
     (0x11) and `Ctrl+X` (0x18) — do not use `from_key`'s `Quit` special case;
     use `input::key_to_bytes` directly or add `from_key_in_app`;
   - do not run `is_history_key`, `topbar_action`, `explain_key_gate`,
     `compact_key_gate`, `is_ai_mode_toggle`, `is_palette_key`, ghost text, the
     `LineWatcher`, intent routing, or shell/journal bookkeeping;
   - do not write `KILL_LINE` to the PTY for any reason.
3. **Disarm state on entry/exit.** Entering app mode disarms the `LineWatcher`
   and clears any pending line; leaving it re-arms the mirror at an empty
   prompt (`rearm_at_prompt()`), because the shell is back at its prompt and
   the app's keys must never become a fake command. Clear the pending state
   and abort ghost suggestions on both transitions.
4. **Forward ALT correctly.** The current `input::key_to_bytes` silently drops
   the ALT modifier for `Alt+letter` (it falls through to the plain character).
   That is tolerable for the shell prompt but not for a full-screen app: vim,
   emacs, nano, and readline users rely on Alt/Meta bindings. App-mode
   forwarding must emit the ESC prefix (`ESC` + the key bytes, and
   `ESC` + the control byte for Ctrl+Alt), with tests for Alt+letter and
   Ctrl+Alt+letter. This is the delta between "raw" and truly verbatim.
5. **Keep a deliberate escape hatch** (owner decision needed):
   - the topbar already remains Basher's over full-screen apps (DC-022), so
     the new `Panel` item (task 058), Commands item (task 056), Settings, AI,
     and RO are mouse-reachable;
   - add one keyboard escape that full-screen apps rarely claim, recommended
     **`Ctrl+Alt+B`** ("Basher panel": opens task 058's side panel; when no
     panel exists yet, it can open the command menu). Optionally
     `Ctrl+Alt+Q` quits Basher. Do **not** use `F1` (many TUIs bind it to
     help) and do not rely on double-Esc.
   - show a small `APP` badge or `Ctrl+Alt+B Basher` hint while the app owns
     the screen, so the escape is discoverable.
   - verify the chord actually arrives through the parent terminal/WM; if it
     is swallowed, fall back to `F12` or topbar-only.
6. **Mouse stays as decided in DC-022:** the topbar row is always Basher's;
   grid events are forwarded when the app tracks the mouse; Shift+wheel keeps
   the viewport escape. The bottom strip remains read-only.
7. **Paste:** while an app owns the screen, paste goes raw to the PTY, never
   into the AI editor.
8. **Explain context:** do not attach `OutputCapture` while in app mode. Either
   make `Ctrl+X` unreachable (recommended in 057) or, once 058 lands, attach a
   **grid snapshot** of the visible pane rather than the byte capture.

## Requirements

1. `app_owns_screen()` reads `TermMode::ALT_SCREEN` and is unit-tested with
   `\x1b[?1049h` / `\x1b[?1049l` (and the older `?47h/l` if alacritty maps it).
2. All Basher key interceptors are bypassed in app mode; every ordinary key and
   control key is forwarded.
3. `LineWatcher` / intent routing / shell log / journal never see app input.
4. State is re-armed cleanly on exit from the app.
5. The escape hatch is the only Basher key in app mode and is documented; the
   topbar `Panel(Ctrl+Alt+B)` item (task 058) is its persistent advertisement.
6. A visible indicator/hint tells the user they are in app mode and how to
   reach Basher. Until task 058 lands this is an `APP` badge/hint; after 058 it
   is the topbar `Panel(Ctrl+Alt+B)` item, which must stay visible while the app
   owns the screen.
7. `Ctrl+Q` inside an app does not quit Basher (the app may use it; `less`
   uses it to resume output). The user exits the app, then quits Basher, or
   uses the escape hatch.

## Implementation plan

1. Add the predicate + tests in `src/terminal/state.rs`.
2. Add the gate at the top of `Event::Key`; extract the "forward raw" path so
   the app-mode branch is small and testable.
3. Add a routing test: with `ALT_SCREEN` set, `Ctrl+X`, `Ctrl+Q`, `Ctrl+R`,
   `Ctrl+K`, `Ctrl+Space`, `F1`, `Alt+S`, `Alt+A`, `Alt+R`, `Enter` after
   plain text all produce raw PTY bytes and no Basher action; with it cleared,
   today's behaviour returns.
4. Add the escape hatch and the app-mode indicator.
5. E2E: a deterministic mock full-screen program (enter alt screen, print a
   known screen, read keys, exit) is better than depending on nano. Assert
   `Ctrl+X` reaches it, `Ctrl+Q` does not quit Basher, typed text + Enter does
   not start an AI turn, and after exit `F1` / `:` commands work again.
6. Manual smoke with real `nano`: `Ctrl+X` exits, `Ctrl+O` saves, text + Enter
   edits rather than talking to the AI.
7. Write the ADR (DC-0xx): "the app owns the keyboard in alt-screen mode; the
   topbar remains Basher's; one escape hatch". This extends DC-022's priority
   from mouse to keyboard.
8. Update README keyboard reference, topbar description, and CHANGELOG.

## Open questions for the owner

1. **Escape hatch key:** `Ctrl+Alt+B` (recommended), `Ctrl+Alt+Space`, or
   topbar-only (no keyboard escape)?
2. **`Ctrl+Alt+Up/Down` scrollback:** forward to the app too, or keep as
   Basher's keyboard scrollback escape? (Shift+wheel already exists.)
3. **Hard quit:** should `Ctrl+Alt+Q` remain a global quit, or is "exit the app
   first" acceptable?
4. **Detection fallback:** alt-screen is reliable for nano/vim/less/htop under
   Basher's TERM, but a TUI that does not use it would still lose keys. Add a
   manual "app mode/raw input" toggle, or treat `MOUSE_MODE`-without-prompt as
   a hint? (Recommended: alt-screen first, manual override if a real case
   appears.)
5. **Badge:** `APP` in the topbar, a hint line in the topbar, or nothing until
   discovered?

## Definition of done

- [ ] `nano` editing/exit works with all native keys; no AI turn starts
- [ ] No Basher hotkey fires inside a full-screen app
- [ ] Escape hatch reaches Basher and is documented
- [ ] Keys flow normally again after the app exits
- [ ] Unit + E2E tests pass (including a mock alt-screen app)
- [ ] ADR written; README/CHANGELOG updated
- [ ] Task card moved to `tasks/done/`

## References

- DC-022 (mouse routing priority: topbar > escape hatch > app forwarding)
- DC-019 (inline transcript; why explain currently attaches the byte capture)
- `src/app.rs` `Event::Key` routing; `src/input/mod.rs` gates;
  `src/input/builtins.rs` `LineWatcher`; `src/terminal/state.rs`;
  `src/ai/capture.rs`
- Task 058 (the split-panel alternative)
## Verification (2026-11-10)

- **Predicate**: `TerminalState::app_owns_screen()` reads
  `TermMode::ALT_SCREEN`; tested with `\x1b[?1049h` / `\x1b[?1049l`, plus a
  test pinning that alacritty_terminal 0.26 does not track `?47h`/`?47l`.
- **Router**: after Basher's already-open modals and the palette (moved above
  the gate so `Ctrl+Alt+B` can open it *over* an app), a single branch hands
  every app-mode key to the pure `input::app_mode_key_action(key) ->
  AppKeyAction` helper: `BasherMenu` for `Ctrl+Alt+B`, `Forward(bytes)` for
  everything else, `None` for releases. The PTY write is the only side effect;
  no watcher, ghost, intent, shell-log, journal, or `KILL_LINE` work happens.
- **Encoder**: a dedicated `app_key_to_bytes` keeps the shared
  `key_to_bytes` (and thus normal shell Alt behavior) untouched; ALT becomes
  an `ESC` prefix, `Ctrl+Space` becomes NUL.
- **Transitions**: `App::sync_app_mode()` runs after each PTY drain; entering
  disarms the line mirror and drops the pending line, leaving re-arms at an
  empty prompt (`rearm_at_prompt()`), and ghost text is aborted on both.
- **Paste** goes raw to the PTY while an app owns the screen.
- **Discoverability**: `TopbarState::app_owns_screen` adds a conditional
  `APP · Ctrl+Alt+B` right item (dropped before the version·RAM·clock block);
  task 058's `Panel(Ctrl+Alt+B)` hook is commented in `src/hud/mod.rs` and the
  router.
- **Tests**: `cargo test` — 1061 passed, 0 failed, 1 ignored. New unit tests
  cover the predicate, the encoder (Ctrl+Q→0x11, Ctrl+X→0x18, Ctrl+R/K/Space,
  Alt+letter, Alt+Enter, Ctrl+Alt+letter/Up, plain text/Enter, F1), the "only
  `Ctrl+Alt+B` reaches Basher" invariant (including Alt+S/A/R), releases, and
  `LineWatcher::disarm`; the topbar hint's presence, narrow-safety and
  `Commands(F1)` ordering. `cargo clippy --all-targets` shows only the two
  pre-existing `large_enum_variant` warnings in `src/settings/mod.rs`;
  `cargo fmt` clean.
- **E2E**: `scripts/smoke_app_mode.py` — 12/12 PASS against a deterministic
  mock alt-screen program (no nano): `Ctrl+Q` arrives as 0x11 without quitting
  Basher, `hello\r` arrives verbatim with zero stub LLM calls (no answer, no
  `command not found`), `Ctrl+Alt+B` opens the palette over the app, `Ctrl+X`
  arrives as 0x18 and exits it, the app's keys never reach the journal, and
  after exit the prompt/hint/F1/:help/Ctrl+Q all behave normally. Re-ran
  `smoke_palette` 7/7, `smoke_intent_routing` 5/5, `smoke_chrome` 4/4. The one
  `smoke_mobile_ux` failure ("wrap: the committed answer rows…") reproduces on
  a clean `HEAD` worktree, so it is pre-existing and unrelated.
- **ADR**: DC-047 (extends DC-022's priority from mouse to keyboard). README
  gained a "Full-screen apps" section and the `Ctrl+Alt+B`/`Ctrl+Q` rows;
  CHANGELOG `[Unreleased]` has the user-facing fix and the session summary.
- Not verified by hand: a real `nano` session (the deterministic mock covers
  the contract); `Ctrl+Alt+B` under every window manager/outer terminal (the
  chord is in Basher's existing `Ctrl+Alt+*` namespace; if a WM swallows it,
  the topbar remains the mouse path, per the card's open question).
