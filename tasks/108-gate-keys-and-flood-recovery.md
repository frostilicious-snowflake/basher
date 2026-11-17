# 108 — A "y" can land in a program instead of the gate, and the screen fills

- **Type**: bugfix (input routing + recovery)
- **Phase**: Phase 3 — routing/trust (the app-mode and foreground branches).
- **Status**: **Open**.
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
