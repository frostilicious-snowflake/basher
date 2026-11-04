//! Input: translate crossterm events into PTY bytes or application commands.

pub mod builtins;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};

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
const WHEEL_STEP: usize = 3;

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

    // Scrollback: Ctrl+Alt+Up / Ctrl+Alt+Down (chosen to avoid common shell and
    // vim bindings).
    if event.modifiers.contains(KeyModifiers::CONTROL)
        && event.modifiers.contains(KeyModifiers::ALT)
    {
        return match event.code {
            KeyCode::Up => InputAction::ScrollUp(WHEEL_STEP),
            KeyCode::Down => InputAction::ScrollDown(WHEEL_STEP),
            _ => InputAction::None,
        };
    }

    // Everything else is forwarded to the shell verbatim.
    match key_to_bytes(event.code, event.modifiers) {
        Some(bytes) => InputAction::Raw(bytes),
        None => InputAction::None,
    }
}

/// Translate a paste event into an [`InputAction`].
#[must_use]
pub fn from_paste(text: &str) -> InputAction {
    InputAction::Raw(text.as_bytes().to_vec())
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
