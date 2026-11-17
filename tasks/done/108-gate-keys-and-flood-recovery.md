# 108 — A "y" can land in a program instead of the gate, and the screen fills

- **Type**: bugfix (input routing + recovery) — with one new surface (a built-in and a chord), so the version is a *feature* bump
- **Phase**: Phase 3 — routing/trust (the app-mode and foreground branches).
- **Status**: **Done (0.16.0).**
- **Origin**: owner, live — *"After some back-and-forth all of a sudden after
  pressing `y` to confirm a command, the screen was filled with `y` and I can't
  scroll anymore."*

## Description

The owner answered an approval prompt with `y`, and instead of the command
running once, the screen filled with `y` lines and the viewport stopped
scrolling. Two facts in the code make this reachable; the exact program that
echoed the `y`s is not yet identified, and this card treats "identify it" as
part of the work rather than a guess.

**Fact 1 — the gate does not own the keyboard.** The event loop's branch order
(`src/app.rs` 2507+) is:

```
undo/history/resume views → exit choice → quote choice → palette → panel (focus) →
app_owns_screen → !shell_foreground → panel key → copy key → turn+modal →
turn.is_some() → … → watcher → shell path
```

`app_owns_screen` and `!shell_foreground` sit **before** `turn.is_some()`, so
while a full-screen app owns the screen (or a program owns the tty) *every* key
is forwarded byte-for-byte (`input::app_mode_key_action` → `Forward(bytes)`,
`src/input/mod.rs` 241-252) and the approval handler is never reached. The panel
is the only exception, and only while the panel has focus: `panel_key_action`
routes `Approval` when `approval_pending` is true (`src/input/mod.rs` 291-300),
and `Esc` hands focus back to the app (`BackToApp`) **with the approval still
pending**. From that moment the approval prompt is visible in the panel and
unanswerable — and the `y` meant for it goes into the app.

This is not hypothetical: a panel turn can run in the background while an app
owns the screen (task 058), the panel can be open while a shell program owns the
tty, and `Esc` deliberately returns focus to the app. A gate raised in that
window is a Basher modal shown over a keyboard that isn't Basher's.

> `Esc` therefore has three owners, and the card that defines each must agree:
> *this card* (focus), card 111 (cancel a running command), and the approval
> deny (unchanged). The precedence table belongs in 111; this card supplies the
> rule that a gate is never shown where its keys cannot reach it.

**Fact 2 — scrolling is unreachable exactly there.** `Ctrl+Alt+Up/Down`
(`input::from_key` → `ScrollUp`/`ScrollDown`) and `PageUp/PageDown` are only
handled in the shell path and in the focused panel; in app mode and over a
foreground program they are forwarded too. The wheel is forwarded whenever the
app tracks the mouse (`route_mouse`, `src/app.rs` 3415-3455; only Shift+wheel
escapes), and over an alt-screen app that does *not* track the mouse the wheel
scrolls Basher's viewport — which has no history, because the alt screen has no
scrollback. So "can't scroll" is structural in both variants.

**Fact 3 — nothing contains an output flood.** Shell output is fed straight to
the grid; DC-038's "don't scroll while the user is scrolled back" rule covers
the *model's* streaming, not a command that prints thousands of lines. A `yes`,
a `while read` loop, a program echoing stdin (a `y` per line), or a package
manager spamming progress can fill the screen faster than the user can react,
and nothing pins the viewport or offers a way back.

**Fact 4 — a dead full-screen app strands Basher in app mode.** `app_owns_screen`
is read from the grid's alt-screen bit (`sync_app_mode`, `src/app.rs` 3724-3728,
fed only by PTY output). A program killed while inside the alt screen never
sends the reset sequence, so Basher keeps believing an app owns the screen: keys
are forwarded as app keys, the wheel has no scrollback, and the mode never
clears. The user's only way out today is to guess that the shell is fine and
type a command that resets the screen.

The three ranked explanations for the incident: (a) the `y` went to an app or
program that was still running while the gate was up (Fact 1), and that program
echoes input; (b) the approved command itself printed `y` lines (a `yes`-like
command or a loop) and the flood made the screen useless (Fact 3); (c) a program
had left the terminal in a state Basher no longer models (Fact 4). All three are
fixed or made impossible/diagnosable by this card.

## Architecture

- **Key order** — `src/app.rs` 2507-2665, the four branches above; comments
  there explain DC-047 (`app_owns_screen`) and DC-083 (`!shell_foreground`).
  Both branches are correct about *content* keys and wrong about *Basher's own
  modal keys*.
- **Gate state** — `turn.approval_pending` (`ActiveTurn`), `classify_approval_key`
  (`src/ai/trust.rs`), `resolve_approval` (`src/app.rs` 7723), the approval line
  in `head_lines`/`approval_line` (1468).
- **Scroll** — `scroll_up`/`scroll_down` (`3662/3670`), `input::from_key`,
  `route_mouse` (`3415`), `input::AppKeyAction` (`src/input/mod.rs` 241), the
  panel's `PanelKeyAction::ScrollUp/ScrollDown` (`276-278`), DC-022 (mouse
  ownership), DC-038 (streaming scroll rule).
- **Alt screen** — `TerminalState::mouse_mode` (`src/terminal/state.rs` 66-78),
  `sync_app_mode` (`3720-3730`), `app_owns_screen` consumers (2325, 2364, 2586,
  2869, 2933, 3879, 4134, 4144, 4289, 4627, 5210, 5869, 6385, 7085).
- **Foreground** — `sync_foreground` (`4105`), `Pty::shell_owns_foreground`
  (`src/terminal/pty.rs` 253), DC-083.
- **Flood** — `feed_grid` (`2313-2375`), the filter, `capture`, `dirty`, the
  `Scroll::Delta` viewport.

## Requirements

1. **A pending gate owns its keys.** While `approval_pending` (or a quote/exit
   choice) is up, the gate is classified **before** `app_owns_screen` and
   `!shell_foreground`. If a program or app currently owns the tty, the gate
   must not be shown at all: queue the approval until the shell owns the tty
   again (the turn is already waiting; nothing is lost), with a strip line
   saying why (`approval waits for the program to exit`). Printable keys must
   never be forwarded to a program while a Basher gate is pending — a `y` may
   confirm something inside that program.
2. **Content keys keep their owner.** Once no gate is pending, DC-047 (app owns
   every key except the panel chord) and DC-083 (a foreground program owns its
   input) are unchanged. The fix is the precedence of Basher's own modals, not
   a retreat from passthrough.
3. **Scrolling is always Basher's.** `Ctrl+Alt+Up/Down` and `PageUp/PageDown`
   scroll Basher's viewport in every mode — app mode, foreground program, turn
   running, panel closed — and are never forwarded. Shift+wheel keeps working;
   plain wheel keeps DC-022's rule (a mouse-tracking app gets it). Bindings and
   labels come from the `Chord` policy (DC-078), never hardcoded.
4. **The viewport says what it can do.** When Basher is over an alt-screen app
   with no scrollback, the strip says so (`app owns the screen · no
   scrollback`) instead of silently ignoring the wheel; over a mouse-tracking
   app it names the escape (`Shift+wheel to scroll`).
5. **A flood never takes the viewport hostage.** If the user has scrolled back
   while a command streams output, the viewport stays pinned (the shell path,
   not just the model path), and a one-line affordance says what arrived
   (`↓ 1 234 new lines`). Sending `End`/the bottom chord returns to live
   output. No automatic yank to the bottom, ever.
6. **An ownership escape exists.** A Basher chord (and a `:reset` built-in for
   discovery) sends `Ctrl+C` to the foreground job, then `reset` + `stty sane`
   + a newline to the shell, and forces `app_owns_screen = false` locally so
   the interface is usable again even if the alt-screen bit is stuck (Fact 4).
   It must be safe over a password prompt too (Ctrl+C, then reset — no typing
   of the password anywhere).
7. **Diagnostics for the next incident.** Under `BASHER_TRACE=1`, log: every
   foreground-group transition (`shell_owns_foreground` old → new), every
   `app_owns_screen` transition, every key *class* forwarded to a program
   (code + modifier, never the printable character), every approval decision,
   and the output rate (lines/s) with a flood marker. The next report is then
   one log away.
8. **Reproduction first.** Before changing behaviour, a PTY harness reproduces
   each fact: (a) a stub turn with an approval pending while a foreground
   program runs → `y` must not reach the program once the fix lands; (b) the
   same while an alt-screen app owns the screen and the panel is unfocused →
   `y` must not reach the app; (c) a command that prints 5 000 lines while the
   test scrolls back → the viewport stays put and the affordance appears;
   (d) an app that dies inside the alt screen → `:reset` recovers.
9. **No new config**, and no change to the approval key set (`y/n/d/a`,
   DC-028). Card 109 owns the "just go" lever.

## Implementation plan

1. Write the reproduction harness (requirement 8) against today's build; record
   which cases fail. This is the deliverable that closes the "what actually
   happened" question.
2. Add the `BASHER_TRACE` lines from requirement 7 (cheap, no behaviour change)
   and re-run the harness to capture a baseline log.
3. Reorder the event loop: extract the gate classification
   (`approval_pending`/choice state) into one function called before
   `app_owns_screen`/`!shell_foreground`; when a program owns the tty, defer
   the gate (`approval_deferred` flag) and swallow printable keys with a strip
   notice. Re-run (a)/(b).
4. Move the scroll chords ahead of the passthrough branches (a pure key-policy
   function in `src/input`, unit-tested), so they are reachable everywhere;
   route the wheel through the same policy. Re-run (c).
5. Pin the viewport on shell-output floods: track "user scrolled back" in the
   grid feed and skip the bottom-follow there, then add the `↓ N new lines`
   affordance and the bottom key.
6. `:reset` (built-in + chord) with the force-clear of `app_owns_screen`; guard
   it against a running turn and a foreground program (Ctrl+C first). Re-run
   (d).
7. Tests: unit tests for the key-order policy (gate beats app mode; scroll beats
   passthrough; plain wheel stays the app's), the deferral state machine, the
   flood pin, and `:reset`'s sequence. Harness asserts on real PTY bytes.
8. Version bump: this is a fix with new behaviour (the chord and `:reset`) —
   bump the fix digit if card 105/106 has already taken `0.15.0`, otherwise let
   the release card own the feature bump; CHANGELOG under Fixed and Added; a DC
   entry for "Basher's modals outrank a program's keyboard" (next free DC,
   DC-092 if card 106 keeps DC-091).

## Open questions

- Defer the approval until the program exits, or keep it in the panel and let
  `Esc` back to the app *hide* it until the app is left? Recommendation: defer
  — a visible but unanswerable prompt is what caused the confusion.
- Swallow printable keys while deferred, or forward them? Recommendation:
  swallow, with the strip notice; forwarding is what lets a `y` confirm
  something inside a program. `Ctrl+C` stays forwarded so the program can
  always be interrupted.
- Which chord for `:reset`? It must be one every target's default terminal can
  send (DC-078) — propose `Ctrl+Alt+X` via the `Chord` policy, and put the
  label wherever chords are listed.
- Does the owner remember what the command was? (A `yes`/loop would confirm
  hypothesis (b) immediately.) Ask before implementing 5, but the harness
  covers both paths regardless.

## Definition of done

- [ ] Reproduction harness written; each fact demonstrably fixed by its test
- [ ] `y` at a pending gate never reaches a program or app, in every window the
      harness can construct
- [ ] Scroll works over a foreground program, in app mode, and during a turn;
      the strip explains what is possible in each case
- [ ] Flood pin + `↓ N new lines` + `:reset` recovery verified in a PTY
- [ ] `BASHER_TRACE` log recorded for the reproduced incident, committed as a
      note in the card's Landed section
- [ ] `cargo test`, `cargo fmt --check` clean; no `unwrap`
- [ ] CONVENTIONS.md rules respected; DC-083/DC-047 regressions checked
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped
- [ ] ADR: modal precedence over program keyboard ownership
- [ ] Task card moved to `tasks/done/`

## References

- DC-022 (mouse ownership), DC-038 (streaming vs. a scrolled-back viewport),
  DC-047 (app-mode keyboard), DC-072 (the app owns the screen), DC-075 (copy),
  DC-076 (the panel chord), DC-078 (chords), DC-083 (foreground passthrough),
  DC-028 (approval keys).
- `src/app.rs`: the branch order 2507-2665, `route_mouse` 3415,
  `scroll_up/down` 3662/3670, `sync_app_mode` 3720, `sync_foreground` 4105,
  `handle_turn_key` 7666, `resolve_approval` 7723, `feed_grid` 2313.
- `src/input/mod.rs`: `app_mode_key_action` 241, `panel_key_action` 291,
  `AppKeyAction`/`PanelKeyAction`.
- `src/terminal/state.rs` (alt screen/mouse modes), `src/terminal/pty.rs`
  (`shell_owns_foreground`), `src/hud/strip.rs` (where a state note belongs).
- Cards 107 (the same "input went to the wrong place" family), 109 (the "let
  the agent go" lever).

## Landed

- **Status**: **Done (0.16.0).**
- **Reproduction first — `scripts/smoke_gate_ownership.py`** (new, 22 checks,
  stub LLM + isolated config, pyte for every screen assertion; `BASHER_BIN`
  overrides the binary so the same harness can be pointed at the pre-fix
  build). It reproduces each fact on its own: **(a)** a stub turn raises an
  approval while a foreground program owns the tty, **(b)** the same while an
  alt-screen app owns the screen with the panel unfocused, **(c)** a command
  printing 5 000 lines while the viewport is scrolled back, **(d)** an app that
  dies inside the alt screen. The mocks are stdlib Python programs in raw mode
  that report every chunk they read as `EV:<hex>`, so "did the key reach the
  program" is a byte-level question (raw mode turns the PTY's echo off — a
  substring search over the screen could not tell the two apart).
- **Baseline (0.15.2, HEAD `b6c25b2`) — 10 of 22 checks fail:**

  ```
  [FAIL] (a) the gate is raised, deferred, and says why
  [FAIL] (a) the strip carries the deferral notice
  [FAIL] (a) `y` at a pending gate never reaches the foreground program
  [FAIL] (b) the gate is raised, deferred, and says why
  [FAIL] (b) `y` at a pending gate never reaches the app
  [FAIL] (c) PageUp scrolls Basher's viewport into the history
  [FAIL] (c) 5 000 lines of output do not drag the viewport
  [FAIL] (c) the strip says what arrived (`↓ N new lines`)
  [FAIL] (d) the app takes the alternate screen, with no scrollback
  [FAIL] (d) a mouse-tracking app is told about Shift+wheel
  [FAIL] (d) the panel is the shell's again after the reset
  ```

  The **incident itself** is `(a)`/`(b)`: with the gate up, `y` reaches the
  program and the app (`EV:79`), the approval is shown as answerable
  (`allow? [y/N/d/a]`) and no strip note explains it. `(c)` shows `PageUp`
  forwarded to the shell (the viewport never moves) and the 5 000-line flood
  dragging the viewport to the bottom. `(d)` shows the alt-screen bit
  surviving the reset — the panel chord still opens an *app-mode* split after
  it. The checks that pass on **both** builds are the reproduction, not the
  fix: the `EV:7a` ownership probes, the `Ctrl+C` forwarding control, "the
  gate is answerable once the program exits", "a program that dies inside the
  alt screen strands app mode", and "the shell answers after the reset"
  (which passes trivially pre-fix — the shell does answer; only the *mode* is
  stuck, which is what the panel-header probe catches).
- **After the fix: 22/22.** Recorded trace for the reproduced incident
  (`BASHER_TRACE=1`, the harness's own run):

  ```
  app_owns_screen: false → true (panel false)
  foreground: shell_owns_foreground true → false
  gate: deferred false → true (owner App, approval true)
  forward: app mode Char+KeyModifiers(CONTROL) (1 bytes)
  ```

  (the `Char` is the class only — the printable character is never logged).
- **What landed**: Basher's own keys are classified **before** the
  `app_owns_screen` (DC-047) and `!shell_foreground` (DC-083) passthrough
  branches, in one pure function — `input::key_ownership(key, gate_pending,
  owner, scrolled_back)`, order `Scroll → Bottom → Reset → GateDeferred →
  Normal` — with `input::gate_state` as the deferral state machine and
  `input::TtyOwner` as the owner. A pending gate over a program or an app is
  **deferred**: the approval line swaps its marker for `⏸ approval waits for
  the program to exit · <command>` (dim, no reverse video, no `[y/N/d/a]`),
  the strip carries `approval waits for the program to exit`, printable keys
  are swallowed, `Ctrl+C` is still forwarded, and the same gate is answerable
  the moment the shell owns the tty again.
- **Scroll is Basher's**: `Ctrl+Alt+↑/↓` (macOS `Ctrl+Shift+↑/↓`) and
  `PageUp`/`PageDown` scroll the viewport in every mode and are never
  forwarded (`PageUp`/`PageDown` a page, the chords a wheel step); the panel
  branch stays ahead of it, so the panel keeps its own `PageUp`/`PageDown`.
  `Shift`+wheel and DC-022's plain-wheel rule are unchanged.
- **The strip says what is possible**: `hud::strip::state_note(deferred,
  app_owns_screen, mouse_tracking, new_lines)` — the deferred notice, then
  `app owns the screen · no scrollback`, then `Shift+wheel to scroll`, then
  `↓ 1 234 new lines` (thousands grouped with a space, as the card reads).
- **Flood containment**: `feed_grid` counts the newline-terminated lines that
  arrive while the viewport is scrolled back and never touches the offset
  (alacritty already keeps the *visible* lines fixed); `End` — only while
  scrolled back, so it stays readline's end-of-line at the prompt — returns to
  the live output (`Scroll::Bottom`) and clears the count. **Never an
  automatic yank.** Pinned by a unit test against a real `TerminalState`.
- **`:reset` + `Ctrl+Alt+X`** (macOS `Ctrl+Shift+X`, via `Chord::Reset`, so no
  label is hardcoded): `input::RESET_SEQUENCE` = `\x03reset\nstty sane\n` —
  `Ctrl+C` first (interrupts whatever owns the tty, types nothing, so a
  password prompt is safe), then `reset` and `stty sane`, each on its own
  line. It then feeds `ESC[?1049l` into the state machine and lets the normal
  `sync_app_mode` transition run, so a **stuck** alt-screen bit is cleared for
  real (a local-only clear would be read straight back on the next drain). It
  refuses while a turn runs (visible notice; `Esc` stops the turn first), and
  is reachable from the palette and from the panel — the panel being the one
  surface still usable when the bit is wrong.
- **Trace (`BASHER_TRACE=1`)**: foreground-group transitions,
  `app_owns_screen` transitions, gate deferral transitions, every approval
  decision (and whether it was made while deferred), every key *class*
  forwarded (code + modifiers; `Char` never carries the character), and the
  output rate per second with a `FLOOD` marker at 200 lines/s.
- **Verification**: `cargo test` **1412 passed / 0 failed / 3 ignored** (12
  new: the key-order policy, the deferral state machine, the answer/interrupt
  sets, the scroll chords and the bottom key, the reset chord and its byte
  sequence, the deferred gate line, the note priority, the thousands grouping,
  `:reset`'s parse, and the flood pin); `cargo fmt --check` clean; `cargo
  build --release` clean; `scripts/i18n_check.py` OK (2 locales, 510 keys).
  Existing smokes unchanged: `smoke_foreground_passthrough.py` **4/4**
  (DC-083's password rule intact), `smoke_palette.py` 7/7,
  `smoke_ai_output.py` 5/5, `smoke_turn_control.py` 7/7,
  `smoke_selection.py` 10/10; `smoke_split_panel.py` **27/30** and
  `smoke_app_mode.py` **17/20** — the *same* failures as on the pre-fix build
  (3 each, verified by running both smokes against a 0.15.2 binary).
- **Deviations & risks**: `:reset` refuses while a turn runs — the card's
  "guard against a running turn"; the card's own recovery case (a dead app,
  no turn) is unaffected. The bottom key is `End` and only while scrolled
  back. `PageUp`/`PageDown` are Basher's in app mode too, so an app that binds
  them for its own paging (vim, less) loses them — `Ctrl+Alt+↑/↓` and the
  wheel remain the app's paths, and DC-093 records the trade. The flood count
  is per-drain, so a chunk with no newline (a progress bar) is not counted.
  The deferral treats a shell *builtin* that reads the tty (`read -p`,
  `select`) as the shell — the DC-083 residual this card inherits.
- **ADR**: DC-093 (modal precedence over a program's keyboard; deferral
  instead of an unanswerable prompt; the scrollback is always Basher's;
  `:reset`'s contract).
