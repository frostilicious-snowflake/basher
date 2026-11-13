//! The Done screen: two lines, any key finishes.

use crossterm::event::KeyEvent;
use ratatui::style::Style;
use ratatui::Frame;

use crate::i18n::t;
use crate::theme;

use super::{dim_style, draw_centered, draw_footer, draw_header, Flow, Screen, WizardShared};

/// The footer legend (the only entry — any key finishes).
fn done_hints() -> Vec<(String, String)> {
    vec![(t("wizard-hint-any-key"), t("wizard-hint-finish"))]
}

/// The Done screen (stateless).
#[derive(Debug, Clone, Copy, Default)]
pub struct Done;

impl Done {
    /// Any key finishes the wizard (Ctrl+C/Ctrl+Q are intercepted upstream as
    /// an abort).
    pub fn handle_key(&mut self, _key: KeyEvent, _shared: &mut WizardShared) -> Flow {
        Flow::Finish
    }

    /// Paint the two lines, centered.
    pub fn render(&self, f: &mut Frame) {
        draw_header(f, Screen::Done);
        let mid = f.area().height / 2;
        let ok = Style::default().fg(theme::ansi(2)).bold();
        draw_centered(f, mid.saturating_sub(1), &t("wizard-done-title"), ok);
        draw_centered(
            f,
            mid.saturating_add(1),
            &t("wizard-done-hint"),
            dim_style(),
        );
        draw_footer(f, &done_hints(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn any_key_finishes() {
        let mut screen = Done;
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Finish
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('x')), &mut shared),
            Flow::Finish
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Finish
        );
    }
}
