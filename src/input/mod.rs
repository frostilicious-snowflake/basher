//! Input: translate crossterm events into PTY bytes or application commands.

pub mod builtins;
pub mod editor;
pub mod ghost;
pub mod intent;
pub mod palette;
pub mod shell_defs;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::hud::TopbarAction;

/// An action produced by translating a crossterm event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputAction {
    /// Send these raw bytes to the PTY.
    Raw(Vec<u8>),
    /// Quit Basher.
    Quit,
    /// Scroll the terminal view up by `n` lines.
    ScrollUp(usize),
    /// Scroll the terminal view down by `n` lines.
    ScrollDown(usize),
    /// No action (event ignored).
    None,
}

/// Mouse-wheel scroll step (lines per notch).
pub const WHEEL_STEP: usize = 3;

// ---- Basher's chords (tasks 057/058/091, DC-047/DC-076/DC-078) -------------
//
// The chords that must stay Basher's even while a full-screen app owns the
// keyboard (and that a shell's readline does not need) are the `Ctrl+Alt+*`
// namespace on Linux and Windows — the space the scrollback already used — plus,
// on macOS, the forms a Mac's terminals can actually deliver. macOS is the
// platform whose terminals *compose* `Option`-modified keys into text (`⌥B` is
// `∫`, `⌥S` is `ß`) and never send `⌘` to an application, so `Ctrl+Alt+B` only
// exists for a user who enabled "Use Option as Meta key" (Terminal.app) or
// "Left Option key: Esc+" (iTerm2). Two more forms are accepted there:
// `Ctrl+Shift+<key>` (the family `Ctrl+Shift+C` already uses, reported by
// terminals with the extended keyboard protocol — iTerm2's "Report modifiers
// using CSI u", kitty, WezTerm, Ghostty) and a plain function key for the panel
// (the one thing a *default* macOS terminal always delivers; F1 is Basher's
// palette and the common TUIs claim F1–F10, so `F12` is the pick).

/// Whether Basher was built for macOS (task 091, DC-078).
pub const MACOS: bool = cfg!(target_os = "macos");

/// A Basher chord whose key (and whose user-facing text) depends on the
/// platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chord {
    /// The side panel toggle.
    Panel,
    /// The topbar's settings segment.
    Settings,
    /// The topbar's AI-mode segment (also `Ctrl+Space`).
    AiMode,
    /// The topbar's read-only segment.
    ReadOnly,
    /// The scrollback (task 108, DC-093): `Ctrl+Alt+↑/↓`, plus
    /// `Ctrl+Shift+↑/↓` on macOS (DC-078). This chord is Basher's in *every*
    /// mode and is never forwarded to a program or an app.
    Scroll,
    /// The ownership escape (task 108, DC-093): `Ctrl+Alt+X`, plus
    /// `Ctrl+Shift+X` on macOS. Sends `Ctrl+C` to the foreground job, then
    /// `reset` + `stty sane` to the shell, and clears a stuck alt-screen bit.
    Reset,
}

/// The panel's chord text, chosen at compile time (task 091): the palette's
/// row for it and the notices that point at it must not name a key the
/// platform cannot send.
pub const PANEL_CHORD_TEXT: &str = if MACOS { "F12" } else { "Ctrl+Alt+B" };

impl Chord {
    /// The chord in prose (`Ctrl+Alt+B`, `F12`, `Ctrl+Shift+↑/↓`) — for
    /// notices, the palette and documentation.
    ///
    /// `const` so the palette's static table can read it (task 108, DC-093).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Panel => PANEL_CHORD_TEXT,
            Self::Settings => {
                if MACOS {
                    "Ctrl+Shift+S"
                } else {
                    "Alt+S"
                }
            }
            Self::AiMode => "Ctrl+Space",
            Self::ReadOnly => {
                if MACOS {
                    "Ctrl+Shift+R"
                } else {
                    "Alt+R"
                }
            }
            Self::Scroll => {
                if MACOS {
                    "Ctrl+Shift+↑/↓"
                } else {
                    "Ctrl+Alt+↑/↓"
                }
            }
            Self::Reset => {
                if MACOS {
                    "Ctrl+Shift+X"
                } else {
                    "Ctrl+Alt+X"
                }
            }
        }
    }

    /// The compact topbar hint, parentheses included — empty when the
    /// platform's *default* terminal cannot deliver the chord (the mouse and
    /// the palette are the paths there, so a hint would be a lie).
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Panel => {
                if MACOS {
                    "(F12)"
                } else {
                    "(Ctrl+Alt+B)"
                }
            }
            Self::Settings => {
                if MACOS {
                    ""
                } else {
                    "(S)"
                }
            }
            Self::AiMode => {
                if MACOS {
                    "(Ctrl+Space)"
                } else {
                    "(A)"
                }
            }
            Self::ReadOnly => {
                if MACOS {
                    ""
                } else {
                    "(R)"
                }
            }
            // No topbar segment advertises these two: the hint stays empty
            // rather than naming a chord in a place that has no room for it
            // (the palette and the notices carry the `label`).
            Self::Scroll | Self::Reset => "",
        }
    }
}

/// Whether `key` is the chord `code` with Basher's modifiers: `Ctrl+Alt`
/// everywhere, plus `Ctrl+Shift` on macOS (see the section comment above).
fn is_chord(key: &KeyEvent, code: KeyCode, macos: bool) -> bool {
    if key.kind != KeyEventKind::Press || key.code != code {
        return false;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    (control && alt) || (macos && control && shift)
}

/// [`is_chord`] for a letter, accepting the shifted code point some terminals
/// report (`B` as well as `b`).
fn is_chord_char(key: &KeyEvent, letter: char, macos: bool) -> bool {
    is_chord(key, KeyCode::Char(letter.to_ascii_lowercase()), macos)
        || is_chord(key, KeyCode::Char(letter.to_ascii_uppercase()), macos)
}

/// Whether the key toggles Basher's side panel (tasks 057/058/091, DC-047/
/// DC-076/DC-078): `Ctrl+Alt+B` on Linux and Windows, plus `Ctrl+Shift+B` and a
/// plain `F12` on macOS.
///
/// `F1` was rejected for this (many TUIs use it for help) and double-Esc was
/// rejected (vim and readline both claim `Esc`). SHIFT is tolerated in the
/// `Ctrl+Alt` form because some terminals report `Ctrl+Alt+Shift+B` as a
/// shifted code point.
#[must_use]
pub fn is_panel_key(key: &KeyEvent) -> bool {
    if is_chord_char(key, 'b', MACOS) {
        return true;
    }
    MACOS
        && key.kind == KeyEventKind::Press
        && key.code == KeyCode::F(12)
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// Translate a key event into an [`InputAction`].
///
/// Only `Press` events are forwarded; repeats and releases are ignored so the
/// shell sees exactly what a real terminal would send.
pub fn from_key(event: KeyEvent) -> InputAction {
    if event.kind != KeyEventKind::Press {
        return InputAction::None;
    }

    // Basher's quit key: Ctrl+Q (avoids clashing with the shell's Ctrl+C/Ctrl+D).
    if event.modifiers.contains(KeyModifiers::CONTROL) && event.code == KeyCode::Char('q') {
        return InputAction::Quit;
    }

    // Scrollback: `Ctrl+Alt+↑/↓` (chosen to avoid common shell and vim
    // bindings), or `Ctrl+Shift+↑/↓` on macOS (task 091, DC-078). The
    // `PageUp`/`PageDown` forms are the loop's policy (task 108, DC-093) and
    // are deliberately not part of this byte-level translator: a page needs
    // the grid's height, which only the app knows.
    if is_chord(&event, KeyCode::Up, MACOS) {
        return InputAction::ScrollUp(WHEEL_STEP);
    }
    if is_chord(&event, KeyCode::Down, MACOS) {
        return InputAction::ScrollDown(WHEEL_STEP);
    }

    // Everything else is forwarded to the shell verbatim.
    match key_to_bytes(event.code, event.modifiers) {
        Some(bytes) => InputAction::Raw(bytes),
        None => InputAction::None,
    }
}

// ---- Basher's own keys vs. a program's keyboard (task 108, DC-093) ---------
//
// Basher's modals and its viewport outrank a program's or a full-screen app's
// keyboard. The classification lives here — pure and unit-tested — so the
// event loop can consult it *before* the `app_owns_screen` / `!shell_foreground`
// passthrough branches (DC-047/DC-083) instead of re-deriving the order.

/// A Basher scrollback gesture (task 108, DC-093): the direction and how far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollGesture {
    /// `Ctrl+Alt+↑` (macOS `Ctrl+Shift+↑`): one wheel-sized step towards older
    /// output.
    Up(usize),
    /// `Ctrl+Alt+↓`: one wheel-sized step towards the live prompt.
    Down(usize),
    /// `PageUp`: a whole page towards older output.
    PageUp,
    /// `PageDown`: a whole page towards the live prompt.
    PageDown,
}

/// Basher's scrollback chords (task 108, DC-093): `Ctrl+Alt+↑/↓` (macOS
/// `Ctrl+Shift+↑/↓`, DC-078) and `PageUp`/`PageDown`.
///
/// The `Ctrl+Alt` chords are Basher's in **every** mode — app mode, over a
/// foreground program, during a turn and with the panel closed — and are never
/// forwarded. That deliberately amends DC-047, which had forwarded them to the
/// app: "can't scroll" was structural without it.
///
/// [`key_ownership`] gives the page keys back to an alt-screen app (DC-097):
/// the alternate screen has no scrollback, so a page key scrolled nothing
/// there and broke every ncurses pager. This function still reports the
/// gesture; the owner-aware exception lives in the ordering policy.
#[must_use]
pub fn scroll_key_action(key: &KeyEvent) -> Option<ScrollGesture> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    if is_chord(key, KeyCode::Up, MACOS) {
        return Some(ScrollGesture::Up(WHEEL_STEP));
    }
    if is_chord(key, KeyCode::Down, MACOS) {
        return Some(ScrollGesture::Down(WHEEL_STEP));
    }
    match key.code {
        KeyCode::PageUp => Some(ScrollGesture::PageUp),
        KeyCode::PageDown => Some(ScrollGesture::PageDown),
        _ => None,
    }
}

/// Whether `key` is the ownership escape (task 108, DC-093): `Ctrl+Alt+X`
/// everywhere, plus `Ctrl+Shift+X` on macOS (DC-078). It never reaches the
/// program or the app.
#[must_use]
pub fn is_reset_key(key: &KeyEvent) -> bool {
    is_chord_char(key, 'x', MACOS)
}

/// The ownership escape's byte sequence (task 108, DC-093), written to the
/// shell's PTY verbatim.
///
/// `Ctrl+C` first: it interrupts whatever foreground job owns the tty — a
/// password prompt, a stuck `cat`, a program that never left the alternate
/// screen — and never types anything, so no secret can be echoed. Then
/// `reset` (ncurses: restores the terminal and clears the screen) and
/// `stty sane` (the modes `reset` may not cover), each on its own line, so the
/// shell runs them at its fresh prompt.
pub const RESET_SEQUENCE: &[u8] = b"\x03reset\nstty sane\n";

/// `Ctrl+C` — the one key a deferred gate still forwards, so the foreground
/// program can always be interrupted and the shell (and the gate) regained
/// (task 108, DC-093).
#[must_use]
pub fn is_interrupt_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
}

/// The `End` key — "return to live output" while the viewport is scrolled
/// back (task 108, DC-093). The caller gates it on a non-zero display offset,
/// so at the live prompt `End` stays readline's end-of-line.
#[must_use]
pub fn is_bottom_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::End
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// Who owns the terminal right now, from Basher's point of view
/// (DC-047/DC-083), for the gate precedence of DC-093.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtyOwner {
    /// The shell's readline: Basher's keyboard is live.
    Shell,
    /// A foreground program owns the tty (DC-083) — `scp`, `ssh`, `sudo`,
    /// `cat`, a REPL, a script.
    Program,
    /// A full-screen app owns the alternate screen (DC-047).
    App,
}

/// The gate's state (task 108, DC-093): answerable only while the shell owns
/// the tty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateState {
    /// No Basher gate is waiting.
    Idle,
    /// A gate is pending and Basher owns the keyboard: answerable.
    Answerable,
    /// A gate is pending but a program or an app owns the tty: queued. The
    /// prompt must not be shown as answerable, and printable keys must not
    /// reach the owner.
    Deferred,
}

/// The deferral state machine (task 108, DC-093): `Idle` → (`Answerable` ⇄
/// `Deferred`) → `Idle`. Pure, so "defer → the shell returns → answerable" is
/// a unit test.
#[must_use]
pub fn gate_state(pending: bool, owner: TtyOwner) -> GateState {
    if !pending {
        GateState::Idle
    } else if owner == TtyOwner::Shell {
        GateState::Answerable
    } else {
        GateState::Deferred
    }
}

/// Whether this press is an *answer* a pending gate must keep away from a
/// program or an app (task 108, DC-093): a printable character or `Enter`.
///
/// `Ctrl+C` is deliberately not one — it must always reach the program.
#[must_use]
pub fn is_gate_answer_key(key: &KeyEvent) -> bool {
    if key.kind != KeyEventKind::Press {
        return false;
    }
    match key.code {
        KeyCode::Enter => true,
        KeyCode::Char(_) => !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
        _ => false,
    }
}

/// Who owns one key press, in the order Basher must consult **before** its
/// program/app passthrough branches (task 108, DC-093).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOwnership {
    /// Basher's scrollback chord: the viewport scrolls, the key is never
    /// forwarded.
    Scroll(ScrollGesture),
    /// `End` while the viewport is scrolled back: return to the live output
    /// (task 108, DC-093). At the live prompt `End` stays readline's.
    Bottom,
    /// Basher's ownership escape: interrupt the foreground job and reset.
    Reset,
    /// A Basher gate is pending and a program or an app owns the tty: this
    /// key is an answer, so it is swallowed.
    GateDeferred,
    /// Nothing above applies: the ordinary routing, including DC-047's and
    /// DC-083's passthrough, is unchanged.
    Normal,
}

/// The precedence of Basher's own keys over a program's or an app's keyboard
/// (task 108, DC-093): **scroll** (always Basher's, and it can never confirm
/// anything) → **the bottom key while scrolled back** → **the ownership
/// escape** → **a pending gate** → the ordinary routing. One pure function, so
/// the order is unit-tested rather than spread across the event loop's
/// branches.
///
/// Over a full-screen app the page keys and `End` are the app's: the alternate
/// screen has no scrollback, so claiming `PageUp`/`PageDown` there scrolled
/// nothing and made every ncurses pager ("less", "man", "htop") unusable. The
/// scroll chords (`Ctrl+Alt+↑/↓`) and the ownership escape stay Basher's
/// everywhere.
#[must_use]
pub fn key_ownership(
    key: &KeyEvent,
    gate_pending: bool,
    owner: TtyOwner,
    scrolled_back: bool,
) -> KeyOwnership {
    if let Some(gesture) = scroll_key_action(key) {
        // An alt-screen app has no scrollback: give its paging keys back.
        let app_page = owner == TtyOwner::App
            && matches!(gesture, ScrollGesture::PageUp | ScrollGesture::PageDown);
        if !app_page {
            return KeyOwnership::Scroll(gesture);
        }
    }
    if owner != TtyOwner::App && scrolled_back && is_bottom_key(key) {
        return KeyOwnership::Bottom;
    }
    if is_reset_key(key) {
        return KeyOwnership::Reset;
    }
    if gate_state(gate_pending, owner) == GateState::Deferred && is_gate_answer_key(key) {
        return KeyOwnership::GateDeferred;
    }
    KeyOwnership::Normal
}

/// Translate a paste event into an [`InputAction`].
#[must_use]
pub fn from_paste(text: &str) -> InputAction {
    InputAction::Raw(text.as_bytes().to_vec())
}

/// Where a bracketed paste lands (task 127, DC-095): the pure policy the
/// event loop's `Event::Paste` branch applies, so the whole table is a unit
/// test rather than a chain of `if`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteTarget {
    /// An open gate owns the keyboard (DC-020/DC-093): the paste is
    /// swallowed, silently — it must never confirm something inside a program
    /// or an app.
    Swallowed,
    /// The panel's prompt editor (the panel has focus, task 058).
    Panel,
    /// The human lane's editor — a turn is running and Basher owns the prompt
    /// row (task 110, DC-095).
    Lane,
    /// The AI editor (AI mode at the prompt, no turn, DC-021).
    AiEditor,
    /// Raw bytes to the PTY, no mirror: a full-screen app (task 057) or a
    /// foreground program (task 098) owns the tty.
    Raw,
    /// Raw bytes to the PTY **and** a mirror update: the shell's readline
    /// (task 064).
    ShellLine,
    /// Nothing can take the paste: refused with a notice (never silent).
    Refused,
}

/// The bracketed-paste policy (task 127, DC-095): which surface a paste
/// belongs to. The order mirrors the key router ([`key_ownership`]): an open
/// gate first (a paste must never confirm anything, DC-093), then the focused
/// panel, then the tty's owner.
///
/// While a turn runs, Basher owns the prompt row and the paste lands in the
/// human lane (task 110/DC-095) — the surface that owns the keyboard during a
/// turn. A full-screen app or a foreground program is *not* the paste's target
/// while a turn runs (the turn's overlay is Basher's), so such a paste is
/// refused with a notice rather than written into a program the user is not
/// interacting with — never silently dropped (`BR-002`).
#[must_use]
pub fn paste_target(
    gates_open: bool,
    panel_focused: bool,
    owner: TtyOwner,
    turn_running: bool,
    ai_mode: bool,
) -> PasteTarget {
    if gates_open {
        return PasteTarget::Swallowed;
    }
    if panel_focused {
        return PasteTarget::Panel;
    }
    match owner {
        TtyOwner::App | TtyOwner::Program => {
            if turn_running {
                PasteTarget::Refused
            } else {
                PasteTarget::Raw
            }
        }
        TtyOwner::Shell => {
            if turn_running {
                PasteTarget::Lane
            } else if ai_mode {
                PasteTarget::AiEditor
            } else {
                PasteTarget::ShellLine
            }
        }
    }
}

/// What a key press does while a full-screen app owns the alternate screen
/// (task 057, DC-047).
///
/// In app mode the app owns the keyboard: exactly one chord is Basher's
/// ([`AppKeyAction::PanelToggle`]) and everything else is the app's, byte for
/// byte. The router turns this into either a PTY write or the one Basher
/// action; the type exists so that "what is forwarded in app mode" is one
/// pure, unit-tested function instead of an scattered set of key gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppKeyAction {
    /// The one reserved escape gesture — `Ctrl+Alt+B` — toggles the AI side
    /// panel (task 058, DC-048). It never reaches the app.
    PanelToggle,
    /// Forward these bytes to the app's PTY verbatim.
    Forward(Vec<u8>),
    /// Nothing to forward (a release event, or a chord that has no byte
    /// encoding).
    None,
}

/// Translate a key event for a full-screen app (task 057, DC-047): the one
/// reserved Basher chord, or the bytes the app receives.
///
/// This is the whole app-mode keyboard policy in one pure place:
/// - `Ctrl+Alt+B` → [`AppKeyAction::PanelToggle`] (never forwarded);
/// - every other press → [`AppKeyAction::Forward`] with the app encoder's
///   bytes — including `Ctrl+Q` (0x11, never `InputAction::Quit`) and
///   `Ctrl+X` (0x18, never "explain");
/// - releases → [`AppKeyAction::None`], exactly like a real terminal.
///
/// `app_cursor` is the terminal's DECCKM bit
/// (`TerminalState::app_cursor_keys`): when the app asked for application
/// cursor keys, the cursor keys are encoded as `ESC O A`/`ESC O B` instead of
/// `ESC [ A`/`ESC [ B`. That is what a real terminal does, and ncurses apps
/// (`less`, `htop`, `tmux`) bind only the application form — ignoring the mode
/// is why their arrow keys did nothing.
#[must_use]
pub fn app_mode_key_action(key: &KeyEvent, app_cursor: bool) -> AppKeyAction {
    if key.kind != KeyEventKind::Press {
        return AppKeyAction::None;
    }
    if is_panel_key(key) {
        return AppKeyAction::PanelToggle;
    }
    match app_key_to_bytes(key.code, key.modifiers, app_cursor) {
        Some(bytes) if !bytes.is_empty() => AppKeyAction::Forward(bytes),
        _ => AppKeyAction::None,
    }
}

/// What a key press does while the side panel has focus (task 058, DC-048).
///
/// The panel is the only surface that receives keys while an app owns the
/// screen, so its routing is one pure function: the approval prompt wins
/// every key (the user must be able to answer it), `Ctrl+Alt+B` closes the
/// panel, `Esc` hands the keyboard back to the app without losing the
/// conversation, and everything else edits the panel prompt or scrolls the
/// transcript. No panel key is ever written to the app's PTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKeyAction {
    /// The approval prompt owns this key (`y`/`n`/`d`/`a`/`Esc`); it must
    /// go to the turn handler, never to the editor.
    Approval,
    /// `Ctrl+Alt+B`: close the panel and restore the app's full width.
    TogglePanel,
    /// `Esc`: focus the app, leaving the panel visible.
    BackToApp,
    /// `F1`: the command palette.
    Palette,
    /// `Enter`: submit the panel prompt.
    Submit,
    /// `PageUp`: scroll the transcript towards older lines.
    ScrollUp,
    /// `PageDown`: scroll towards the live tail.
    ScrollDown,
    /// `Ctrl+Q`: quit Basher (the panel is a Basher surface).
    Quit,
    /// Everything else: the panel editor (typing, cursor movement).
    Edit,
    /// A release event (or a key with no panel meaning): swallowed.
    Ignore,
}

/// Classify one key for the panel-focused routing (task 058). Pure, so the
/// precedence — approval > panel toggle > palette > Esc/Enter/scroll/quit >
/// editor — is unit-tested rather than scattered through the event loop.
#[must_use]
pub fn panel_key_action(key: &KeyEvent, approval_pending: bool) -> PanelKeyAction {
    if key.kind != KeyEventKind::Press {
        return PanelKeyAction::Ignore;
    }
    // The approval prompt is impossible to miss and impossible to type past.
    if approval_pending {
        return PanelKeyAction::Approval;
    }
    if is_panel_key(key) {
        return PanelKeyAction::TogglePanel;
    }
    if is_palette_key(key) {
        return PanelKeyAction::Palette;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') => return PanelKeyAction::Quit,
            _ => {}
        }
    }
    match key.code {
        KeyCode::Esc => PanelKeyAction::BackToApp,
        KeyCode::Enter => PanelKeyAction::Submit,
        KeyCode::PageUp => PanelKeyAction::ScrollUp,
        KeyCode::PageDown => PanelKeyAction::ScrollDown,
        _ => PanelKeyAction::Edit,
    }
}

/// Encode a key for a full-screen app, preserving the ALT modifier as
/// Meta's ESC prefix (task 057).
///
/// [`key_to_bytes`] silently drops ALT for `Alt+letter` (it falls through to
/// the plain character). That is harmless at the shell prompt, where ALT is
/// either a Basher hotkey or unused, but a full-screen app expects a real
/// terminal: vim/emacs/nano and readline users bind Alt/Meta, and the
/// conventional encoding is `ESC` followed by the unmodified key bytes
/// (`Alt+x` = `ESC x`, `Ctrl+Alt+b` = `ESC 0x02`, `Alt+Enter` = `ESC CR`).
///
/// A dedicated encoder rather than a change to [`key_to_bytes`]: fixing the
/// shared mapper would silently change what Alt+letter types at the normal
/// shell prompt (today the bare letter). The shell path keeps its behavior;
/// the app path gets the verbatim one.
///
/// `app_cursor` (DECCKM) switches the cursor keys to their application form,
/// which is the encoding a real terminal sends once the app has set the mode.
fn app_key_to_bytes(code: KeyCode, mods: KeyModifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if !mods.contains(KeyModifiers::ALT) {
        return app_key_base(code, mods, app_cursor);
    }
    let without_alt = mods - KeyModifiers::ALT;
    let bytes = app_key_base(code, without_alt, app_cursor)
        // A control chord with no byte of its own (e.g. Ctrl+Alt+Up, which
        // is Basher's scrollback chord in shell mode) is still the app's
        // key: fall back to the unmodified sequence, so the app receives
        // `ESC ESC [ A` (or `ESC ESC O A` under DECCKM) instead of nothing.
        .or_else(|| app_key_base(code, without_alt - KeyModifiers::CONTROL, app_cursor))?;
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.push(0x1b);
    out.extend_from_slice(&bytes);
    Some(out)
}

/// The base encoding for one app key: the DECCKM form for the cursor keys when
/// the app asked for it, and the ordinary mapping for everything else.
fn app_key_base(code: KeyCode, mods: KeyModifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if app_cursor && !mods.contains(KeyModifiers::CONTROL) {
        if let Some(bytes) = application_cursor_bytes(code) {
            return Some(bytes);
        }
    }
    key_to_bytes(code, mods)
}

/// The cursor keys in **application cursor keys mode** (DECCKM,
/// `ESC[?1h`): `ESC O` instead of `ESC [`. PageUp/PageDown/Insert/Delete are
/// deliberately absent — DECCKM does not change them.
fn application_cursor_bytes(code: KeyCode) -> Option<Vec<u8>> {
    match code {
        KeyCode::Up => Some(vec![0x1b, b'O', b'A']),
        KeyCode::Down => Some(vec![0x1b, b'O', b'B']),
        KeyCode::Right => Some(vec![0x1b, b'O', b'C']),
        KeyCode::Left => Some(vec![0x1b, b'O', b'D']),
        KeyCode::Home => Some(vec![0x1b, b'O', b'H']),
        KeyCode::End => Some(vec![0x1b, b'O', b'F']),
        _ => None,
    }
}

/// Whether the key toggles AI mode (DC-021): Ctrl+Space.
///
/// Crossterm parses the Ctrl+Space byte (0x00) as `Char(' ')` with the
/// CONTROL modifier. CONTROL is the signal — no other modifier is required.
#[must_use]
pub fn is_ai_mode_toggle(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::Char(' ')
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Whether the key requests "explain the last output" (task 017): Ctrl+X.
///
/// CONTROL is the signal (SHIFT is tolerated — some terminals report
/// Ctrl+Shift+X as a shifted code point). In the shell, Ctrl+X is unbound
/// by default in bash (a transient prefix only in emacs mode); Basher
/// takes it (documented in the CHANGELOG).
#[must_use]
pub fn is_explain_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('x') | KeyCode::Char('X'))
}

/// The explain key's routing gate (task 017): the key is taken only at the
/// shell prompt — a running turn or an open choice owns the keyboard before
/// this point in the routing, and in AI mode the key does nothing (AI-mode
/// users already have the conversation).
#[must_use]
pub fn explain_key_gate(key: &KeyEvent, ai_mode: bool, turn_running: bool) -> bool {
    !turn_running && !ai_mode && is_explain_key(key)
}

/// Whether the key opens the fuzzy history picker (task 019): Ctrl+R.
///
/// CONTROL is the signal (SHIFT is tolerated — some terminals report
/// Ctrl+Shift+R as a shifted code point). In bash, Ctrl+R is reverse
/// history search; Basher takes it (documented in the CHANGELOG) — while
/// Basher owns the terminal the shell's own search is unreachable, so the
/// key gives up nothing to take the journal picker.
#[must_use]
pub fn is_history_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
}

/// Whether the key opens the compaction steering prompt (task 022):
/// Ctrl+K.
///
/// CONTROL is the signal (SHIFT is tolerated — some terminals report
/// Ctrl+Shift+K as a shifted code point). In bash, Ctrl+K kills from the
/// cursor to the end of the line; Basher takes it at the prompt (the
/// steering prompt re-creates that line as its own editor, so the
/// capability is not lost while Basher owns the terminal).
#[must_use]
pub fn is_compact_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K'))
}

/// The command palette's key (task 046): `F1` opens the list of every
/// command and key binding. Taken in shell mode and AI mode alike — it is
/// information, never input.
#[must_use]
pub fn is_palette_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press && matches!(key.code, KeyCode::F(1))
}

/// The copy key (task 088, DC-075): `Ctrl+Shift+C` copies the current text
/// selection. It is Basher's at the prompt, in AI mode and while a turn runs
/// (the drag already copies on release, so this is the keyboard path for a
/// selection that a later click would replace) — but never in app mode, where
/// every key is the app's (DC-047).
///
/// Both cases are accepted: a terminal that forwards the chord at all may
/// report it as `c` or `C` with Control+Shift, and many terminals (iTerm2,
/// GNOME Terminal) keep it for their own copy instead.
#[must_use]
pub fn is_copy_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && matches!(key.code, KeyCode::Char('c' | 'C'))
        && key
            .modifiers
            .contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
}
/// The compaction key's routing gate (task 022): the key is taken at the
/// prompt in shell mode AND AI mode alike (both have a conversation to
/// compact); a running turn owns the keyboard before this point in the
/// routing.
#[must_use]
pub fn compact_key_gate(key: &KeyEvent, turn_running: bool) -> bool {
    !turn_running && is_compact_key(key)
}

/// The topbar action of a hotkey, if any (task 008): Alt+S → settings,
/// Alt+A → AI-mode toggle, Alt+R → read-only toggle — or, on macOS (task 091,
/// DC-078), `Ctrl+Shift+S/A/R`, since a default Mac terminal composes `⌥` into
/// text (`⌥S` is `ß`).
///
/// This is the one mapping shared with the clickable topbar segments
/// (Requirement 4): the segment labels carry the same letters. The `Ctrl+Alt+*`
/// namespace is never a hotkey (it is the panel and the scrollback); `None`
/// lets the key fall through to the normal routing.
#[must_use]
pub fn topbar_action(key: &KeyEvent) -> Option<TopbarAction> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt_only = alt && !control;
    let mac_chord = MACOS && control && shift;
    if !alt_only && !mac_chord {
        return None;
    }
    match key.code {
        KeyCode::Char('s') | KeyCode::Char('S') => Some(TopbarAction::Settings),
        KeyCode::Char('a') | KeyCode::Char('A') => Some(TopbarAction::ToggleAi),
        KeyCode::Char('r') | KeyCode::Char('R') => Some(TopbarAction::ToggleReadOnly),
        _ => None,
    }
}

/// Whether `line` ends inside an unterminated quote (DC-020).
///
/// `'` and `"` are tracked; each quote type is literal inside the other
/// (`echo "it's fine"` is balanced) and a backslash escapes the next character
/// outside single quotes (where it is literal). Such a line would swallow the
/// Enter into the shell's PS2 continuation — Basher asks about it before
/// handing the Enter over.
#[must_use]
pub fn has_unbalanced_quote(line: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_single {
            // Only a closing `'` exits; everything else is literal.
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' if !in_double => in_single = true,
            '"' => in_double = !in_double,
            _ => {}
        }
    }
    in_single || in_double
}

/// Translate a mouse event into an [`InputAction`] (wheel scrolling only).
#[must_use]
pub fn from_mouse(event: MouseEvent) -> InputAction {
    match event.kind {
        MouseEventKind::ScrollUp => InputAction::ScrollUp(WHEEL_STEP),
        MouseEventKind::ScrollDown => InputAction::ScrollDown(WHEEL_STEP),
        _ => InputAction::None,
    }
}

/// The button bytes xterm uses for wheel scroll-up / scroll-down reports.
const WHEEL_UP: u16 = 64;
const WHEEL_DOWN: u16 = 65;

/// Encode a mouse event the way a real terminal (xterm) would report it to
/// an app that asked for mouse tracking (task 009).
///
/// `sgr` selects the encoding the app requested: with DECSET `1006` the SGR
/// form `\x1b[<{b};{x};{y}{M|m}` (releases end in `m`), otherwise the X10
/// form `\x1b[M` + three bytes `(b+32)(x+32)(y+32)` — 1-based coordinates
/// clamped to 223 (the largest value that still fits in a byte offset by 32).
///
/// Button bytes: left/right/middle press = 0/1/2, any release = 3, motion
/// (drag) = 32 + button, wheel up/down = 64/65. `pos` is 0-based, relative
/// to the terminal-grid origin: the caller has already subtracted the HUD
/// row and clamped to the grid size.
///
/// Returns `None` for events that carry no reportable button.
#[must_use]
pub fn encode_mouse_report(event: MouseEvent, sgr: bool, pos: (u16, u16)) -> Option<Vec<u8>> {
    let (x, y) = (pos.0.saturating_add(1), pos.1.saturating_add(1));
    let button: u16 = match event.kind {
        MouseEventKind::Down(MouseButton::Left) => 0,
        MouseEventKind::Down(MouseButton::Right) => 1,
        MouseEventKind::Down(MouseButton::Middle) => 2,
        MouseEventKind::Up(_) => 3,
        MouseEventKind::Moved => 32,
        MouseEventKind::ScrollUp => WHEEL_UP,
        MouseEventKind::ScrollDown => WHEEL_DOWN,
        _ => return None,
    };
    if sgr {
        let terminator = if matches!(event.kind, MouseEventKind::Up(_)) {
            'm'
        } else {
            'M'
        };
        Some(format!("\x1b[<{button};{x};{y}{terminator}").into_bytes())
    } else {
        // The button byte never overflows (the largest is wheel-down 65);
        // only the coordinates need the 223 clamp.
        let clamp = |v: u16| v.clamp(1, 223);
        Some(vec![
            0x1b,
            b'M',
            32 + button as u8,
            32 + clamp(x) as u8,
            32 + clamp(y) as u8,
        ])
    }
}

/// Map a crossterm key to the byte sequence a real terminal would emit.
fn key_to_bytes(code: KeyCode, mods: KeyModifiers) -> Option<Vec<u8>> {
    // Control characters: Ctrl+letter produces 0x00..0x1f.
    if mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) {
        return match code {
            KeyCode::Char(c) => Some(ctrl_char(c)),
            KeyCode::Backspace => Some(vec![0x7f]),
            KeyCode::Tab => Some(vec![0x09]),
            KeyCode::Enter => Some(vec![0x0d]),
            _ => None,
        };
    }

    match code {
        KeyCode::Enter => Some(vec![0x0d]),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Tab => Some(vec![0x09]),
        KeyCode::BackTab => Some(vec![0x1b, b'[', b'Z']),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Left => Some(vec![0x1b, b'[', b'D']),
        KeyCode::Right => Some(vec![0x1b, b'[', b'C']),
        KeyCode::Up => Some(vec![0x1b, b'[', b'A']),
        KeyCode::Down => Some(vec![0x1b, b'[', b'B']),
        KeyCode::Home => Some(vec![0x1b, b'[', b'H']),
        KeyCode::End => Some(vec![0x1b, b'[', b'F']),
        KeyCode::PageUp => Some(vec![0x1b, b'[', b'5', b'~']),
        KeyCode::PageDown => Some(vec![0x1b, b'[', b'6', b'~']),
        KeyCode::Delete => Some(vec![0x1b, b'[', b'3', b'~']),
        KeyCode::Insert => Some(vec![0x1b, b'[', b'2', b'~']),
        KeyCode::F(n) if (1..=12).contains(&n) => Some(f_key(n)),
        KeyCode::F(_) => None,
        KeyCode::Char(c) => Some(c.to_string().into_bytes()),
        _ => None,
    }
}

/// Ctrl+letter control code.
fn ctrl_char(c: char) -> Vec<u8> {
    match c {
        'a'..='z' => vec![c as u8 - b'a' + 1],
        'A'..='Z' => vec![c.to_ascii_lowercase() as u8 - b'a' + 1],
        // Ctrl+Space is NUL, as every terminal sends it. At the prompt the
        // key is Basher's AI-mode toggle and never reaches this mapper; in
        // app mode (task 057) it must reach the app verbatim.
        ' ' => vec![0x00],
        // Common non-letter Ctrl combos.
        '[' => vec![0x1b],
        '\\' => vec![0x1c],
        ']' => vec![0x1d],
        '^' => vec![0x1e],
        '_' => vec![0x1f],
        '?' => vec![0x7f],
        _ => vec![],
    }
}

/// F-key escape sequence.
fn f_key(n: u8) -> Vec<u8> {
    match n {
        1 => vec![0x1b, b'O', b'P'],
        2 => vec![0x1b, b'O', b'Q'],
        3 => vec![0x1b, b'O', b'R'],
        4 => vec![0x1b, b'O', b'S'],
        5..=12 => {
            // F5..F12 -> ESC [ 1 n ~ where n = (Fkey - 4).
            let n = n - 4;
            vec![0x1b, b'[', b'1', n, b'~']
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// Task 091 (DC-078): the panel chord is `Ctrl+Alt+B` everywhere, and on
    /// macOS also the forms a Mac's terminals can actually deliver.
    #[test]
    fn the_panel_chord_is_ctrl_alt_everywhere_plus_the_mac_forms() {
        let ctrl_alt_b = KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert!(is_chord_char(&ctrl_alt_b, 'b', false));
        assert!(
            is_chord_char(&ctrl_alt_b, 'b', true),
            "the Option-as-Meta form stays accepted"
        );
        // Shifted code point (some terminals report `B`).
        let shifted = KeyEvent::new(
            KeyCode::Char('B'),
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
        );
        assert!(is_chord_char(&shifted, 'b', false));
        // `Ctrl+Shift+B`: macOS only — on Linux/Windows it belongs to the
        // shell (it is the control byte with a shift flag).
        let ctrl_shift_b = KeyEvent::new(
            KeyCode::Char('B'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert!(!is_chord_char(&ctrl_shift_b, 'b', false));
        assert!(is_chord_char(&ctrl_shift_b, 'b', true));
        // A release is never a chord.
        let mut release = ctrl_alt_b;
        release.kind = KeyEventKind::Release;
        assert!(!is_chord_char(&release, 'b', false));
        assert!(!is_chord_char(&release, 'b', true));
    }

    /// `Ctrl+B` alone must stay readline's (and the app's) — which is why the
    /// macOS default-terminal answer is `F12` and not a subtler claim.
    #[test]
    fn plain_ctrl_b_is_never_the_panel_chord() {
        let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert!(!is_chord_char(&ctrl_b, 'b', false));
        assert!(!is_chord_char(&ctrl_b, 'b', true));
    }

    /// The matcher this build actually uses: platform-dependent, and `F12` is
    /// macOS-only.
    #[test]
    fn the_panel_key_matches_the_platforms_chords() {
        let ctrl_alt_b = KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert!(is_panel_key(&ctrl_alt_b), "the shared form");
        let ctrl_shift_b = KeyEvent::new(
            KeyCode::Char('B'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert_eq!(is_panel_key(&ctrl_shift_b), MACOS);
        let f12 = KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE);
        assert_eq!(
            is_panel_key(&f12),
            MACOS,
            "F12 is the macOS default-terminal key"
        );
        // Modifier-carrying F12, a bare letter and Ctrl+B are not the chord.
        assert!(!is_panel_key(&KeyEvent::new(
            KeyCode::F(12),
            KeyModifiers::CONTROL
        )));
        assert!(!is_panel_key(&KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE
        )));
        assert!(!is_panel_key(&KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL
        )));
    }

    /// The scrollback follows the same policy (macOS: `Ctrl+Shift+↑/↓`).
    #[test]
    fn the_scrollback_chord_follows_the_platform() {
        let ctrl_alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL | KeyModifiers::ALT);
        assert!(matches!(from_key(ctrl_alt_up), InputAction::ScrollUp(_)));
        let ctrl_alt_down = KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL | KeyModifiers::ALT);
        assert!(matches!(
            from_key(ctrl_alt_down),
            InputAction::ScrollDown(_)
        ));
        let ctrl_shift_up = KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(
            matches!(from_key(ctrl_shift_up), InputAction::ScrollUp(_)),
            MACOS
        );
        // Plain Ctrl+Up stays the shell's.
        assert!(!matches!(
            from_key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL)),
            InputAction::ScrollUp(_)
        ));
    }

    /// The topbar hotkeys: plain `Alt+letter` everywhere, `Ctrl+Shift+letter`
    /// on macOS as well — and `Ctrl+Alt+letter` never (it is the panel's and
    /// the scrollback's namespace).
    #[test]
    fn the_topbar_hotkeys_follow_the_platform() {
        for (code, action) in [
            (KeyCode::Char('s'), TopbarAction::Settings),
            (KeyCode::Char('a'), TopbarAction::ToggleAi),
            (KeyCode::Char('r'), TopbarAction::ToggleReadOnly),
        ] {
            assert_eq!(
                topbar_action(&KeyEvent::new(code, KeyModifiers::ALT)),
                Some(action)
            );
        }
        let mac_form = topbar_action(&KeyEvent::new(
            KeyCode::Char('S'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert_eq!(mac_form == Some(TopbarAction::Settings), MACOS);
        assert_eq!(
            topbar_action(&KeyEvent::new(
                KeyCode::Char('s'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            None
        );
        assert_eq!(
            topbar_action(&KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            None
        );
    }

    /// The user-facing text names a key the platform can send (task 091).
    #[test]
    fn the_chord_labels_name_a_deliverable_key() {
        assert_eq!(Chord::Panel.label(), PANEL_CHORD_TEXT);
        assert_eq!(
            Chord::Panel.hint(),
            if MACOS { "(F12)" } else { "(Ctrl+Alt+B)" }
        );
        assert_eq!(Chord::Settings.hint(), if MACOS { "" } else { "(S)" });
        assert_eq!(
            Chord::AiMode.hint(),
            if MACOS { "(Ctrl+Space)" } else { "(A)" }
        );
        assert_eq!(Chord::ReadOnly.hint(), if MACOS { "" } else { "(R)" });
        if MACOS {
            // macOS never advertises `⌥`-based text: the terminal composes it.
            assert!(!Chord::Panel.label().contains("Alt+"));
            assert!(!Chord::Settings.label().contains("Alt+"));
            assert!(!Chord::ReadOnly.label().contains("Alt+"));
        }
    }

    #[test]
    fn sgr_encodes_presses_and_wheel() {
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
                true,
                (0, 0)
            ),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Right), 4, 3),
                true,
                (4, 3)
            ),
            Some(b"\x1b[<1;5;4M".to_vec())
        );
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Middle), 0, 0),
                true,
                (0, 0)
            ),
            Some(b"\x1b[<2;1;1M".to_vec())
        );
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::ScrollUp, 10, 5), true, (10, 5)),
            Some(b"\x1b[<64;11;6M".to_vec())
        );
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::ScrollDown, 0, 0), true, (0, 0)),
            Some(b"\x1b[<65;1;1M".to_vec())
        );
    }

    #[test]
    fn sgr_uses_m_for_releases_and_32_for_motion() {
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Up(MouseButton::Left), 2, 1),
                true,
                (2, 1)
            ),
            Some(b"\x1b[<3;3;2m".to_vec())
        );
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::Moved, 7, 3), true, (7, 3)),
            Some(b"\x1b[<32;8;4M".to_vec())
        );
    }

    #[test]
    fn x10_encodes_presses_wheel_and_release() {
        // \x1b[M + (32+b)(32+x)(32+y), 1-based coordinates.
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
                false,
                (0, 0)
            ),
            Some(vec![0x1b, b'M', 32, 33, 33])
        );
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Right), 0, 0),
                false,
                (0, 0)
            ),
            Some(vec![0x1b, b'M', 33, 33, 33])
        );
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::ScrollUp, 0, 0), false, (0, 0)),
            Some(vec![0x1b, b'M', 32 + 64, 33, 33])
        );
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::ScrollDown, 0, 0), false, (0, 0)),
            Some(vec![0x1b, b'M', 32 + 65, 33, 33])
        );
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Up(MouseButton::Left), 0, 0),
                false,
                (0, 0)
            ),
            Some(vec![0x1b, b'M', 35, 33, 33])
        );
        // Motion adds 32 to the button byte (left drag = 32).
        assert_eq!(
            encode_mouse_report(mouse(MouseEventKind::Moved, 0, 0), false, (0, 0)),
            Some(vec![0x1b, b'M', 64, 33, 33])
        );
    }

    #[test]
    fn x10_clamps_coordinates_to_223() {
        // 1-based 301/501 would overflow the byte encoding: clamp to 223.
        assert_eq!(
            encode_mouse_report(
                mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
                false,
                (300, 500)
            ),
            Some(vec![0x1b, b'M', 32, 32 + 223, 32 + 223])
        );
    }

    #[test]
    fn natural_language_with_apostrophe_is_unbalanced() {
        // The owner's failing input: bash swallowed the Enter into a PS2
        // continuation prompt.
        assert!(has_unbalanced_quote("what's the current folder"));
    }

    #[test]
    fn balanced_quotes_pass_through() {
        assert!(!has_unbalanced_quote("echo \"it's fine\""));
        assert!(!has_unbalanced_quote("echo 'say \"hi\"'"));
        assert!(!has_unbalanced_quote("grep -r \"TODO\" src/"));
        assert!(!has_unbalanced_quote("cd ~/dev/basher"));
    }

    #[test]
    fn escaped_quote_does_not_close_the_context() {
        assert!(has_unbalanced_quote(r#"echo "a\"b"#));
        assert!(!has_unbalanced_quote(r#"echo "a\"b""#));
    }

    #[test]
    fn backslash_is_literal_inside_single_quotes() {
        // bash agrees: the backslash is literal here, so the trailing '
        // opens a NEW quote and the line ends in a PS2 continuation.
        assert!(has_unbalanced_quote(r"echo 'it\'s fine'"));
        assert!(has_unbalanced_quote(r"echo 'unterminated"));
    }

    #[test]
    fn empty_line_is_balanced() {
        assert!(!has_unbalanced_quote(""));
        assert!(!has_unbalanced_quote("plain command"));
    }

    fn ctrl_space() -> KeyEvent {
        KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL)
    }

    #[test]
    fn ctrl_space_toggles_ai_mode() {
        assert!(is_ai_mode_toggle(&ctrl_space()));
    }

    #[test]
    fn a_plain_space_does_not_toggle_ai_mode() {
        assert!(!is_ai_mode_toggle(&KeyEvent::new(
            KeyCode::Char(' '),
            KeyModifiers::NONE
        )));
    }

    #[test]
    fn ctrl_space_with_extra_modifiers_still_toggles() {
        assert!(is_ai_mode_toggle(&KeyEvent::new(
            KeyCode::Char(' '),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
    }

    #[test]
    fn the_ctrl_space_release_does_not_toggle() {
        let mut key = ctrl_space();
        key.kind = KeyEventKind::Release;
        assert!(!is_ai_mode_toggle(&key));
    }

    #[test]
    fn other_keys_are_not_toggles() {
        assert!(!is_ai_mode_toggle(&KeyEvent::new(
            KeyCode::Char('q'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_ai_mode_toggle(&KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
    }

    fn alt(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
    }

    #[test]
    fn the_alt_hotkeys_map_to_the_topbar_actions() {
        assert_eq!(topbar_action(&alt('s')), Some(TopbarAction::Settings));
        assert_eq!(topbar_action(&alt('S')), Some(TopbarAction::Settings));
        assert_eq!(topbar_action(&alt('a')), Some(TopbarAction::ToggleAi));
        assert_eq!(topbar_action(&alt('A')), Some(TopbarAction::ToggleAi));
        assert_eq!(topbar_action(&alt('r')), Some(TopbarAction::ToggleReadOnly));
        assert_eq!(topbar_action(&alt('R')), Some(TopbarAction::ToggleReadOnly));
    }

    #[test]
    fn plain_letters_are_not_topbar_hotkeys() {
        assert_eq!(
            topbar_action(&KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            topbar_action(&KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            topbar_action(&KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
            None
        );
    }

    #[test]
    fn ctrl_alt_letters_stay_scrollback_not_hotkeys() {
        for c in ['s', 'a', 'r'] {
            let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT);
            assert_eq!(topbar_action(&key), None, "{c}");
        }
    }

    #[test]
    fn other_alt_letters_and_releases_are_not_hotkeys() {
        assert_eq!(topbar_action(&alt('e')), None);
        let mut key = alt('s');
        key.kind = KeyEventKind::Release;
        assert_eq!(topbar_action(&key), None);
    }

    fn ctrl_x(shifted: bool) -> KeyEvent {
        let mods = if shifted {
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        } else {
            KeyModifiers::CONTROL
        };
        KeyEvent::new(KeyCode::Char('x'), mods)
    }

    #[test]
    fn ctrl_x_is_the_explain_key() {
        assert!(is_explain_key(&ctrl_x(false)));
        // Some terminals report Ctrl+Shift+X as a shifted code point.
        assert!(is_explain_key(&ctrl_x(true)));
        assert!(is_explain_key(&KeyEvent::new(
            KeyCode::Char('X'),
            KeyModifiers::CONTROL
        )));
    }

    #[test]
    fn the_ctrl_x_release_is_not_the_explain_key() {
        let mut key = ctrl_x(false);
        key.kind = KeyEventKind::Release;
        assert!(!is_explain_key(&key));
    }

    #[test]
    fn plain_x_and_other_ctrl_keys_are_not_the_explain_key() {
        assert!(!is_explain_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::NONE
        )));
        assert!(!is_explain_key(&KeyEvent::new(
            KeyCode::Char('q'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_explain_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::ALT
        )));
    }

    fn ctrl_r(shifted: bool) -> KeyEvent {
        let mods = if shifted {
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        } else {
            KeyModifiers::CONTROL
        };
        KeyEvent::new(KeyCode::Char('r'), mods)
    }

    #[test]
    fn ctrl_r_is_the_history_key() {
        assert!(is_history_key(&ctrl_r(false)));
        // Some terminals report Ctrl+Shift+R as a shifted code point.
        assert!(is_history_key(&ctrl_r(true)));
        assert!(is_history_key(&KeyEvent::new(
            KeyCode::Char('R'),
            KeyModifiers::CONTROL
        )));
    }

    #[test]
    fn the_ctrl_r_release_is_not_the_history_key() {
        let mut key = ctrl_r(false);
        key.kind = KeyEventKind::Release;
        assert!(!is_history_key(&key));
    }

    #[test]
    fn plain_r_and_other_ctrl_keys_are_not_the_history_key() {
        assert!(!is_history_key(&KeyEvent::new(
            KeyCode::Char('r'),
            KeyModifiers::NONE
        )));
        assert!(!is_history_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_history_key(&KeyEvent::new(
            KeyCode::Char('r'),
            KeyModifiers::ALT
        )));
    }

    fn ctrl_k(shifted: bool) -> KeyEvent {
        let mods = if shifted {
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        } else {
            KeyModifiers::CONTROL
        };
        KeyEvent::new(KeyCode::Char('k'), mods)
    }

    #[test]
    fn ctrl_k_is_the_compact_key() {
        assert!(is_compact_key(&ctrl_k(false)));
        // Some terminals report Ctrl+Shift+K as a shifted code point.
        assert!(is_compact_key(&ctrl_k(true)));
        assert!(is_compact_key(&KeyEvent::new(
            KeyCode::Char('K'),
            KeyModifiers::CONTROL
        )));
    }

    #[test]
    fn the_ctrl_k_release_is_not_the_compact_key() {
        let mut key = ctrl_k(false);
        key.kind = KeyEventKind::Release;
        assert!(!is_compact_key(&key));
    }

    #[test]
    fn plain_k_and_other_ctrl_keys_are_not_the_compact_key() {
        assert!(!is_compact_key(&KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::NONE
        )));
        assert!(!is_compact_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_compact_key(&KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::ALT
        )));
    }

    #[test]
    fn the_copy_key_needs_control_and_shift() {
        // Task 088 (DC-075): Ctrl+Shift+C, either case (wide terminals report
        // the shifted code point).
        for code in [KeyCode::Char('c'), KeyCode::Char('C')] {
            assert!(is_copy_key(&KeyEvent::new(
                code,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )));
        }
        for modifiers in [
            KeyModifiers::NONE,
            KeyModifiers::CONTROL,
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ] {
            assert!(
                !is_copy_key(&KeyEvent::new(KeyCode::Char('c'), modifiers)),
                "{modifiers:?} alone is not the copy key"
            );
        }
        // A release is not a press (crossterm sends both).
        let mut release = KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        release.kind = KeyEventKind::Release;
        assert!(!is_copy_key(&release));
    }

    #[test]
    fn the_compact_gate_needs_no_turn_and_works_in_both_modes() {
        let key = ctrl_k(false);
        assert!(compact_key_gate(&key, false));
        // A running turn owns the keyboard.
        assert!(!compact_key_gate(&key, true));
        // A non-compact key never fires the gate.
        assert!(!compact_key_gate(
            &KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            false
        ));
    }

    #[test]
    fn the_explain_gate_requires_the_shell_prompt() {
        let key = ctrl_x(false);
        assert!(explain_key_gate(&key, false, false));
        // AI mode: the key does nothing.
        assert!(!explain_key_gate(&key, true, false));
        // A running turn owns the keyboard.
        assert!(!explain_key_gate(&key, false, true));
        // A non-explain key never fires the gate.
        assert!(!explain_key_gate(
            &KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            false,
            false
        ));
    }

    fn app_forward(key: KeyEvent) -> Vec<u8> {
        match app_mode_key_action(&key, false) {
            AppKeyAction::Forward(bytes) => bytes,
            other => panic!("expected a forward, got {other:?}"),
        }
    }

    fn app_forward_with_cursor(key: KeyEvent) -> Vec<u8> {
        match app_mode_key_action(&key, true) {
            AppKeyAction::Forward(bytes) => bytes,
            other => panic!("expected a forward, got {other:?}"),
        }
    }

    #[test]
    fn app_mode_forwards_control_keys_verbatim() {
        // The owner's nano bug: Ctrl+X must be the editor's exit, not
        // "explain last output"; Ctrl+Q must be 0x11, not Basher's quit.
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            vec![0x11]
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL)),
            vec![0x18]
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            vec![0x12]
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            vec![0x0b]
        );
        // Ctrl+Space is NUL, as a real terminal sends it.
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL)),
            vec![0x00]
        );
    }

    #[test]
    fn app_mode_preserves_alt_as_the_meta_escape_prefix() {
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
            b"\x1bx".to_vec()
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::ALT)),
            b"\x1bX".to_vec()
        );
        // Ctrl+Alt+letter = ESC + the control byte.
        assert_eq!(
            app_forward(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            vec![0x1b, 0x01]
        );
        // Meta+Enter / Meta+Backspace.
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
            vec![0x1b, 0x0d]
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT)),
            vec![0x1b, 0x7f]
        );
        // A control chord with no control byte still reaches the app
        // (Meta+Up), rather than vanishing.
        assert_eq!(
            app_forward(KeyEvent::new(
                KeyCode::Up,
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            b"\x1b\x1b[A".to_vec()
        );
    }

    #[test]
    fn app_mode_leaves_plain_input_unchanged() {
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            b"a".to_vec()
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            vec![0x0d]
        );
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
            vec![0x7f]
        );
        // F1 belongs to the app in app mode (many TUIs bind it to help).
        assert_eq!(
            app_forward(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE)),
            b"\x1bOP".to_vec()
        );
    }

    #[test]
    fn ctrl_alt_b_is_the_only_basher_key_in_app_mode() {
        for key in [
            KeyEvent::new(
                KeyCode::Char('b'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
            // Some terminals report the shifted code point.
            KeyEvent::new(
                KeyCode::Char('B'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
            KeyEvent::new(
                KeyCode::Char('b'),
                KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
            ),
        ] {
            assert_eq!(app_mode_key_action(&key, false), AppKeyAction::PanelToggle);
        }
        // Plain Alt+B is the app's Meta-b, not the menu.
        assert_eq!(
            app_mode_key_action(&KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT), false),
            AppKeyAction::Forward(b"\x1bb".to_vec())
        );
        // The old Basher chords are app input now.
        for code in [
            KeyCode::Char('x'),
            KeyCode::Char('q'),
            KeyCode::Char('r'),
            KeyCode::Char('k'),
        ] {
            assert!(
                matches!(
                    app_mode_key_action(&KeyEvent::new(code, KeyModifiers::CONTROL), false),
                    AppKeyAction::Forward(_)
                ),
                "{code:?} must reach the app"
            );
        }
        assert!(matches!(
            app_mode_key_action(&KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE), false),
            AppKeyAction::Forward(_)
        ));
        // The topbar hotkeys (Alt+S/A/R) are Meta-letters for the app.
        for c in ['s', 'a', 'r'] {
            assert_eq!(
                app_mode_key_action(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT), false),
                AppKeyAction::Forward(vec![0x1b, c as u8])
            );
        }
        // Typed text and Enter reach the app exactly as typed.
        assert_eq!(
            app_mode_key_action(
                &KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
                false
            ),
            AppKeyAction::Forward(b"l".to_vec())
        );
    }

    /// BR-012: an ncurses app that sets DECCKM binds `ESC O A`/`ESC O B`, not
    /// `ESC [ A`/`ESC [ B`; sending the normal form made its arrow keys do
    /// nothing (reproduced in `less`).
    #[test]
    fn app_mode_honours_application_cursor_keys() {
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(app_forward(down.clone()), b"\x1b[B".to_vec());
        assert_eq!(app_forward_with_cursor(down), b"\x1bOB".to_vec());
        for (code, normal, application) in [
            (KeyCode::Up, b"\x1b[A".as_slice(), b"\x1bOA".as_slice()),
            (KeyCode::Down, b"\x1b[B", b"\x1bOB"),
            (KeyCode::Right, b"\x1b[C", b"\x1bOC"),
            (KeyCode::Left, b"\x1b[D", b"\x1bOD"),
            (KeyCode::Home, b"\x1b[H", b"\x1bOH"),
            (KeyCode::End, b"\x1b[F", b"\x1bOF"),
        ] {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert_eq!(app_forward(key.clone()), normal, "{code:?} normal");
            assert_eq!(
                app_forward_with_cursor(key),
                application,
                "{code:?} application"
            );
        }
        // Meta+Down keeps its ESC prefix in front of the application form.
        assert_eq!(
            app_forward_with_cursor(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT)),
            b"\x1b\x1bOB".to_vec()
        );
        // DECCKM does not change PageUp/PageDown: the app still gets `ESC [ 6~`.
        assert_eq!(
            app_forward_with_cursor(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)),
            b"\x1b[6~".to_vec()
        );
        // A control chord has no DECCKM form; it still reaches the app with
        // the ordinary fallback rather than vanishing.
        assert_eq!(
            app_forward_with_cursor(KeyEvent::new(
                KeyCode::Down,
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            b"\x1b\x1bOB".to_vec()
        );
    }

    #[test]
    fn app_mode_ignores_releases() {
        let mut key = KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        key.kind = KeyEventKind::Release;
        assert_eq!(app_mode_key_action(&key, false), AppKeyAction::None);
        let mut plain = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        plain.kind = KeyEventKind::Release;
        assert_eq!(app_mode_key_action(&plain, false), AppKeyAction::None);
    }

    #[test]
    fn the_panel_toggle_is_the_only_crossing_key() {
        // The app-focus routing (task 057) and the panel-focus routing
        // (task 058) agree on the one chord: Ctrl+Alt+B opens and closes the
        // panel, and every other key stays on its own side.
        let chord = KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert_eq!(panel_key_action(&chord, false), PanelKeyAction::TogglePanel);
        assert_eq!(
            panel_key_action(
                &KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL),
                false
            ),
            PanelKeyAction::Quit
        );
        // A panel-focused Ctrl+Q never reaches the app's PTY: the routing
        // returns Quit (and the caller tears down), not Edit/Forward.
        assert_eq!(
            panel_key_action(
                &KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
                false
            ),
            PanelKeyAction::Edit
        );
    }

    #[test]
    fn the_panel_approval_prompt_wins_every_key() {
        for code in [
            KeyCode::Char('y'),
            KeyCode::Char('n'),
            KeyCode::Char('d'),
            KeyCode::Char('a'),
            KeyCode::Esc,
            KeyCode::Enter,
            KeyCode::Char('q'),
        ] {
            assert_eq!(
                panel_key_action(&KeyEvent::new(code, KeyModifiers::NONE), true),
                PanelKeyAction::Approval,
                "{code:?} must reach the approval prompt, not the editor"
            );
        }
        // Even the panel chord is subordinate: while an approval is pending
        // the user answers it first (Esc denies, Ctrl+Alt+B would leave it
        // hanging and invisible behind a closed panel).
        assert_eq!(
            panel_key_action(
                &KeyEvent::new(
                    KeyCode::Char('b'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT
                ),
                true
            ),
            PanelKeyAction::Approval
        );
    }

    #[test]
    fn the_panel_keys_are_esc_enter_scroll_and_palette() {
        let cases = [
            (
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                PanelKeyAction::BackToApp,
            ),
            (
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                PanelKeyAction::Submit,
            ),
            (
                KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
                PanelKeyAction::ScrollUp,
            ),
            (
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                PanelKeyAction::ScrollDown,
            ),
            (
                KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE),
                PanelKeyAction::Palette,
            ),
            (
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
                PanelKeyAction::Edit,
            ),
            (
                KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
                PanelKeyAction::Edit,
            ),
        ];
        for (key, expected) in cases {
            assert_eq!(panel_key_action(&key, false), expected, "{key:?}");
        }
        // A release is swallowed, never edited.
        let mut release = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(panel_key_action(&release, false), PanelKeyAction::Ignore);
    }

    /// Task 108 (DC-093): the key-order policy, in one place.
    ///
    /// Gate beats app mode; scroll beats passthrough; the ownership escape is
    /// never forwarded; a plain key with no gate is still the app's.
    #[test]
    fn key_ownership_orders_the_gate_scroll_and_passthrough() {
        let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let ctrl_alt_up = KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL | KeyModifiers::ALT);
        let page_down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
        let ctrl_alt_x = KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );

        // Gate beats app mode: an answer is swallowed, never forwarded.
        assert_eq!(
            key_ownership(&y, true, TtyOwner::App, false),
            KeyOwnership::GateDeferred
        );
        assert_eq!(
            key_ownership(&enter, true, TtyOwner::App, false),
            KeyOwnership::GateDeferred
        );
        // ... and the same over a foreground program.
        assert_eq!(
            key_ownership(&y, true, TtyOwner::Program, false),
            KeyOwnership::GateDeferred
        );
        // With no gate, the app keeps its key (DC-047 unchanged).
        assert_eq!(
            key_ownership(&y, false, TtyOwner::App, false),
            KeyOwnership::Normal
        );
        // Ctrl+C is never an answer: the program can always be interrupted.
        assert_eq!(
            key_ownership(&ctrl_c, true, TtyOwner::Program, false),
            KeyOwnership::Normal
        );
        // Scroll beats passthrough, in every mode and even under a gate.
        assert_eq!(
            key_ownership(&ctrl_alt_up, false, TtyOwner::App, false),
            KeyOwnership::Scroll(ScrollGesture::Up(WHEEL_STEP))
        );
        assert_eq!(
            key_ownership(&page_down, true, TtyOwner::Program, false),
            KeyOwnership::Scroll(ScrollGesture::PageDown)
        );
        // ... but an alt-screen app has no scrollback: its page keys are the
        // app's, so an ncurses pager stays usable (BR-012).
        assert_eq!(
            key_ownership(&page_down, false, TtyOwner::App, false),
            KeyOwnership::Normal
        );
        assert_eq!(
            key_ownership(&page_down, true, TtyOwner::App, false),
            KeyOwnership::Normal,
            "a page key is not a gate answer: it stays the app's"
        );
        // The Ctrl+Alt scroll chords stay Basher's even over an app.
        assert_eq!(
            key_ownership(&ctrl_alt_up, true, TtyOwner::App, false),
            KeyOwnership::Scroll(ScrollGesture::Up(WHEEL_STEP))
        );
        // The ownership escape outranks a deferred gate and the app.
        assert_eq!(
            key_ownership(&ctrl_alt_x, true, TtyOwner::App, false),
            KeyOwnership::Reset
        );
        assert_eq!(
            key_ownership(&ctrl_alt_x, false, TtyOwner::Program, false),
            KeyOwnership::Reset
        );
        // `End` is Basher's only while the viewport is scrolled back, and
        // never over an alt-screen app (no scrollback there; the app needs it).
        let end = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        assert_eq!(
            key_ownership(&end, false, TtyOwner::Program, true),
            KeyOwnership::Bottom
        );
        assert_eq!(
            key_ownership(&end, false, TtyOwner::App, true),
            KeyOwnership::Normal
        );
        assert_eq!(
            key_ownership(&end, false, TtyOwner::App, false),
            KeyOwnership::Normal
        );
    }

    /// Task 108 (DC-093): the deferral state machine — defer, the shell
    /// returns, answerable again.
    #[test]
    fn the_gate_defers_only_while_a_program_or_an_app_owns_the_tty() {
        assert_eq!(gate_state(false, TtyOwner::Shell), GateState::Idle);
        assert_eq!(gate_state(false, TtyOwner::App), GateState::Idle);
        assert_eq!(gate_state(true, TtyOwner::Shell), GateState::Answerable);
        assert_eq!(gate_state(true, TtyOwner::Program), GateState::Deferred);
        assert_eq!(gate_state(true, TtyOwner::App), GateState::Deferred);
        // The transition the card asks for: deferred → the shell returns →
        // answerable (nothing about the gate itself changed).
        assert_eq!(gate_state(true, TtyOwner::App), GateState::Deferred);
        assert_eq!(gate_state(true, TtyOwner::Shell), GateState::Answerable);
    }

    /// Task 108 (DC-093): what counts as an answer, and what is always the
    /// program's.
    #[test]
    fn answers_are_printable_keys_and_enter_but_never_ctrl_c() {
        assert!(is_gate_answer_key(&KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::NONE
        )));
        assert!(is_gate_answer_key(&KeyEvent::new(
            KeyCode::Char(' '),
            KeyModifiers::NONE
        )));
        assert!(is_gate_answer_key(&KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
        assert!(!is_gate_answer_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_gate_answer_key(&KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::NONE
        )));
        assert!(is_interrupt_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_interrupt_key(&KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::NONE
        )));
    }

    /// Task 108 (DC-093): the scrollback chords and the bottom key.
    #[test]
    fn the_scroll_chords_and_the_bottom_key() {
        assert_eq!(
            scroll_key_action(&KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)),
            Some(ScrollGesture::PageUp)
        );
        assert_eq!(
            scroll_key_action(&KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)),
            Some(ScrollGesture::PageDown)
        );
        // The `Ctrl+Alt` form is a wheel-sized step, and the macOS
        // `Ctrl+Shift` form is the same gesture (DC-078).
        assert_eq!(
            scroll_key_action(&KeyEvent::new(
                KeyCode::Up,
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            Some(ScrollGesture::Up(WHEEL_STEP))
        );
        let ctrl_shift_down =
            KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(
            scroll_key_action(&ctrl_shift_down),
            if MACOS {
                Some(ScrollGesture::Down(WHEEL_STEP))
            } else {
                None
            },
            "Ctrl+Shift+↓ is the scrollback only on macOS"
        );
        // A plain arrow is not a scrollback chord.
        assert_eq!(
            scroll_key_action(&KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            None
        );
        // The bottom key: a plain End, never a modified one.
        assert!(is_bottom_key(&KeyEvent::new(
            KeyCode::End,
            KeyModifiers::NONE
        )));
        assert!(!is_bottom_key(&KeyEvent::new(
            KeyCode::End,
            KeyModifiers::CONTROL
        )));
        assert!(!is_bottom_key(&KeyEvent::new(
            KeyCode::Home,
            KeyModifiers::NONE
        )));
    }

    /// Task 108 (DC-093): the ownership escape's chord, and that a *plain*
    /// `Ctrl+X` (explain) is never it.
    #[test]
    fn the_reset_chord_is_ctrl_alt_x_never_plain_ctrl_x() {
        assert!(is_reset_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
        assert!(is_reset_key(&KeyEvent::new(
            KeyCode::Char('X'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
        // A default macOS terminal collapses `Ctrl+Shift+X` into the plain
        // control byte, so only a terminal that reports SHIFT matches — the
        // explain key is never stolen.
        assert!(!is_reset_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_reset_key(&KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::NONE
        )));
        // A release is never a chord.
        let mut release = KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        release.kind = KeyEventKind::Release;
        assert!(!is_reset_key(&release));
    }

    /// Task 108 (DC-093): the ownership escape's byte sequence — `Ctrl+C`
    /// first (the foreground job is interrupted and no secret is ever typed),
    /// then `reset` and `stty sane`, each on its own line, so the shell runs
    /// them at its fresh prompt.
    #[test]
    fn the_reset_sequence_interrupts_first_and_never_types_a_password() {
        assert_eq!(RESET_SEQUENCE, b"\x03reset\nstty sane\n");
        // The first byte is Ctrl+C: the foreground job is interrupted before
        // anything is written that the shell could read as input.
        assert_eq!(RESET_SEQUENCE.first(), Some(&0x03));
        // `reset` and `stty sane` are complete lines, never one run-together
        // word, so the shell executes them.
        assert!(RESET_SEQUENCE.ends_with(b"\n"));
        let text = std::str::from_utf8(&RESET_SEQUENCE[1..]).unwrap_or_default();
        assert_eq!(text.lines().collect::<Vec<_>>(), vec!["reset", "stty sane"]);
    }

    /// Task 127 (DC-095): a bracketed paste lands in the surface that owns the
    /// keyboard — and never silently. An open gate swallows it; the focused
    /// panel takes it; at the prompt it is the AI editor (AI mode) or the
    /// shell's readline; a full-screen app / foreground program gets raw bytes;
    /// and during a turn it is the human lane, not a dropped paste (`BR-002`).
    #[test]
    fn the_paste_target_mirrors_the_key_ownership() {
        use TtyOwner::{App, Program, Shell};

        // An open gate owns the keyboard: the paste is swallowed, whatever
        // else is true (it must never confirm something).
        for owner in [Shell, Program, App] {
            assert_eq!(
                paste_target(true, true, owner, true, true),
                PasteTarget::Swallowed,
                "an open gate swallows the paste"
            );
        }

        // The focused panel wins at the prompt and during a turn alike.
        assert_eq!(
            paste_target(false, true, Shell, false, false),
            PasteTarget::Panel
        );
        assert_eq!(
            paste_target(false, true, Shell, true, false),
            PasteTarget::Panel
        );

        // At the prompt, no turn: AI mode uses its editor, the shell line its
        // readline (raw bytes plus a mirror).
        assert_eq!(
            paste_target(false, false, Shell, false, true),
            PasteTarget::AiEditor
        );
        assert_eq!(
            paste_target(false, false, Shell, false, false),
            PasteTarget::ShellLine
        );

        // An app or a foreground program owns the tty: raw bytes, no mirror.
        assert_eq!(
            paste_target(false, false, App, false, false),
            PasteTarget::Raw
        );
        assert_eq!(
            paste_target(false, false, Program, false, false),
            PasteTarget::Raw
        );

        // During a turn Basher owns the prompt row: the paste lands in the
        // human lane — never dropped (BR-002).
        assert_eq!(
            paste_target(false, false, Shell, true, false),
            PasteTarget::Lane
        );
        assert_eq!(
            paste_target(false, false, Shell, true, true),
            PasteTarget::Lane,
            "AI mode does not change the turn's lane target"
        );

        // A turn running over an app or a foreground program: nothing can take
        // the paste, so it is refused with a notice rather than written into a
        // program the user is not interacting with.
        assert_eq!(
            paste_target(false, false, App, true, false),
            PasteTarget::Refused
        );
        assert_eq!(
            paste_target(false, false, Program, true, false),
            PasteTarget::Refused
        );
    }
}
