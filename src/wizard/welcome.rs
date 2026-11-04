//! The wizard's first screen: the wordmark, the pitch, and Start/Skip.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::Frame;

use crate::theme;

use super::{dim_style, draw_centered, plain_style, Flow, WizardShared};

/// The Welcome screen (stateless: all data lives in [`WizardShared`]).
#[derive(Debug, Clone, Default)]
pub struct Welcome;

impl Welcome {
    /// Enter → start; `s`/`S` → skip; Esc / Ctrl+C / Ctrl+Q → abort.
    pub fn handle_key(&mut self, key: KeyEvent, _shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }
        match key.code {
            KeyCode::Enter => Flow::Next,
            KeyCode::Char('s') | KeyCode::Char('S') => Flow::Skip,
            KeyCode::Esc => Flow::Abort,
            _ => Flow::Stay,
        }
    }

    /// Paint the wordmark, the pitch, the notes, and the two actions.
    pub fn render(&self, f: &mut Frame) {
        let mid = f.area().height / 2;
        let wordmark = Style::default().fg(theme::ANSI[15]).bold();
        // Double height for a "big" wordmark (buffers have no font scaling).
        draw_centered(f, mid.saturating_sub(7), "Basher", wordmark);
        draw_centered(f, mid.saturating_sub(6), "Basher", wordmark);

        let pitch = Style::default().fg(theme::ANSI[14]);
        draw_centered(
            f,
            mid.saturating_sub(4),
            "your terminal, with an AI in your corner.",
            pitch,
        );
        draw_centered(
            f,
            mid.saturating_sub(2),
            "· shell-first — every input runs in the real shell first",
            plain_style(),
        );
        draw_centered(
            f,
            mid.saturating_sub(1),
            "· AI fallback — unrecognized commands go to the AI",
            plain_style(),
        );
        draw_centered(
            f,
            mid.saturating_add(1),
            "takes about a minute · fully changeable later via :settings",
            dim_style(),
        );

        let bottom = f.area().height.saturating_sub(3);
        draw_centered(f, bottom, "[S] Skip — pure terminal, AI off", dim_style());
        draw_centered(f, bottom + 1, "Enter — Get started", plain_style());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn enter_starts() {
        let mut screen = Welcome;
        let mut shared = WizardShared::from_prefill(&crate::config::Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
    }

    #[test]
    fn s_and_capital_s_skip() {
        let mut screen = Welcome;
        let mut shared = WizardShared::from_prefill(&crate::config::Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('s')), &mut shared),
            Flow::Skip
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('S')), &mut shared),
            Flow::Skip
        );
    }

    #[test]
    fn esc_aborts() {
        let mut screen = Welcome;
        let mut shared = WizardShared::from_prefill(&crate::config::Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Abort
        );
    }

    #[test]
    fn other_keys_stay() {
        let mut screen = Welcome;
        let mut shared = WizardShared::from_prefill(&crate::config::Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('x')), &mut shared),
            Flow::Stay
        );
    }
}
