//! The Tools screen: Open Terminal (required, always on) and the SearXNG
//! toggle with its base URL.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::Frame;

use crate::theme;

use super::{dim_style, draw, field_row, focused_style, plain_style, Flow, WizardShared};

/// Default SearXNG base URL (matches the config schema default).
const DEFAULT_SEARXNG: &str = "http://localhost:8888";

/// The Tools screen: one focus position over the tool rows
/// (0 = Open Terminal, 1 = SearXNG toggle, 2 = SearXNG base URL when on).
#[derive(Debug, Clone)]
pub struct Tools {
    focus: usize,
}

impl Tools {
    /// A new screen focused on the SearXNG toggle.
    #[must_use]
    pub fn new() -> Self {
        Self { focus: 1 }
    }

    /// The number of enabled rows (the URL row only when SearXNG is on).
    fn row_count(searxng_on: bool) -> usize {
        if searxng_on {
            3
        } else {
            2
        }
    }

    /// Translate a key press into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        let searxng = &mut shared.config.tools.searxng;
        let on = searxng.enabled;

        match key.code {
            KeyCode::Up => {
                self.move_focus(-1, on);
                Flow::Stay
            }
            KeyCode::Down => {
                self.move_focus(1, on);
                Flow::Stay
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.move_focus(-1, on);
                Flow::Stay
            }
            KeyCode::Tab => {
                self.move_focus(1, on);
                Flow::Stay
            }
            // Enter on the toggle row toggles; anywhere else it advances.
            KeyCode::Enter => {
                if self.focus == 1 {
                    searxng.enabled = !searxng.enabled;
                    if !searxng.enabled && self.focus == 2 {
                        self.focus = 1;
                    }
                    Flow::Stay
                } else {
                    Flow::Next
                }
            }
            KeyCode::Left | KeyCode::Right if self.focus == 1 => {
                searxng.enabled = !searxng.enabled;
                if !searxng.enabled && self.focus == 2 {
                    self.focus = 1;
                }
                Flow::Stay
            }
            KeyCode::Esc => Flow::Back,
            KeyCode::Char(c) if self.focus == 2 => {
                searxng
                    .base_url
                    .get_or_insert_with(|| DEFAULT_SEARXNG.to_owned())
                    .push(c);
                Flow::Stay
            }
            KeyCode::Backspace if self.focus == 2 => {
                if let Some(url) = &mut searxng.base_url {
                    url.pop();
                }
                Flow::Stay
            }
            _ => Flow::Stay,
        }
    }

    fn move_focus(&mut self, delta: isize, searxng_on: bool) {
        let count = Self::row_count(searxng_on) as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(count) as usize;
    }

    /// Paint the screen: the required Open Terminal row, the SearXNG toggle
    /// and URL, the curl hint, and the action hints.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        let area = f.area();
        let title = Style::default().fg(theme::ANSI[15]).bold();
        draw(f, 2, 0, "Tools", title);

        // Open Terminal: required, always on (not toggleable).
        let marker = if self.focus == 0 { ">" } else { " " };
        let style = if self.focus == 0 {
            focused_style()
        } else {
            plain_style()
        };
        draw(
            f,
            2,
            2,
            &format!("{marker} ✓ Open Terminal — let the AI run shell commands"),
            style,
        );
        draw(f, 4, 3, "required · always on", dim_style());

        // SearXNG toggle (and URL when on).
        let on = shared.config.tools.searxng.enabled;
        let state = if on { "on" } else { "off" };
        field_row(f, 5, "Web search (SearXNG)", state, self.focus == 1);
        if on {
            let url = shared
                .config
                .tools
                .searxng
                .base_url
                .as_deref()
                .unwrap_or(DEFAULT_SEARXNG);
            field_row(f, 6, "Base URL", url, self.focus == 2);
        }

        draw(
            f,
            4,
            8,
            "web fetch is covered by plain curl for now (no separate tool in v1)",
            dim_style(),
        );

        let bottom = area.height.saturating_sub(2);
        draw(f, 2, bottom, "Enter — Continue · Esc — Back", dim_style());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn shared_searxng(on: bool) -> WizardShared {
        let mut config = Config::default();
        config.tools.searxng.enabled = on;
        WizardShared::from_prefill(&config, true)
    }

    #[test]
    fn enter_on_searxng_row_toggles() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        assert_eq!(screen.focus, 1);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(shared.config.tools.searxng.enabled);
    }

    #[test]
    fn left_right_toggles_searxng() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        assert_eq!(
            screen.handle_key(press(KeyCode::Left), &mut shared),
            Flow::Stay
        );
        assert!(shared.config.tools.searxng.enabled);
    }

    #[test]
    fn enter_on_required_row_advances() {
        let mut screen = Tools::new();
        screen.focus = 0;
        let mut shared = shared_searxng(false);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
    }

    #[test]
    fn esc_goes_back() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Back
        );
    }

    #[test]
    fn typing_url_row_edits_base_url() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(true);
        screen.focus = 2;
        screen.handle_key(press(KeyCode::Char('x')), &mut shared);
        assert!(shared
            .config
            .tools
            .searxng
            .base_url
            .as_deref()
            .unwrap_or("")
            .ends_with('x'));
    }

    #[test]
    fn prefill_keeps_default_url() {
        let shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(
            shared.config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
    }

    #[test]
    fn disabling_searxng_keeps_focus_valid() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(true);
        screen.focus = 2;
        screen.handle_key(press(KeyCode::Up), &mut shared); // → toggle row
        screen.handle_key(press(KeyCode::Left), &mut shared); // toggle off
        assert!(!shared.config.tools.searxng.enabled);
        assert_ne!(screen.focus, 2);
    }
}
