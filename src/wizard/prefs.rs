//! The Preferences screen: theme and splash mode, both cycled with
//! left/right arrows.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use crate::config::SplashMode;

use super::{
    dim_style, draw, draw_footer, draw_header, focused_style, plain_style, Flow, Screen,
    WizardShared,
};

/// The footer legend ([`PRIMARY_PREFS`] is rendered bright).
const PREFS_HINTS: &[(&str, &str)] = &[
    ("↑/↓", "field"),
    ("←/→", "change"),
    ("⏎", "continue"),
    ("Esc", "back"),
];

/// Index of the footer hint that continues the flow.
const PRIMARY_PREFS: usize = 2;

/// The theme options, in cycle order (placeholder: stored but no effect yet).
const THEMES: [&str; 3] = ["light", "dark", "auto"];

/// The Preferences screen: one focus position over the option rows.
#[derive(Debug, Clone)]
pub struct Prefs {
    focus: usize,
}

impl Prefs {
    /// A new screen focused on the Theme row.
    #[must_use]
    pub fn new() -> Self {
        Self { focus: 0 }
    }

    /// Translate a key press into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        match key.code {
            KeyCode::Up => {
                self.focus = self.focus.saturating_sub(1);
                Flow::Stay
            }
            KeyCode::Down => {
                self.focus = (self.focus + 1).min(1);
                Flow::Stay
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.focus = self.focus.saturating_sub(1);
                Flow::Stay
            }
            KeyCode::Tab => {
                self.focus = (self.focus + 1).min(2);
                Flow::Stay
            }
            KeyCode::Left | KeyCode::Right => {
                let dir = if key.code == KeyCode::Right { 1 } else { -1 };
                self.cycle(dir, shared);
                Flow::Stay
            }
            KeyCode::Enter => Flow::Next,
            KeyCode::Esc => Flow::Back,
            _ => Flow::Stay,
        }
    }

    /// Cycle the value of the focused row.
    fn cycle(&self, dir: isize, shared: &mut WizardShared) {
        match self.focus {
            0 => {
                let index = THEMES
                    .iter()
                    .position(|t| *t == shared.config.ui.theme.as_str())
                    .unwrap_or(1); // unknown values fall back to "dark"
                let next = (index as isize + dir).rem_euclid(THEMES.len() as isize) as usize;
                shared.config.ui.theme = THEMES[next].to_owned();
            }
            1 => {
                shared.config.ui.splash = match shared.config.ui.splash {
                    SplashMode::FirstLaunch => {
                        if dir > 0 {
                            SplashMode::Always
                        } else {
                            SplashMode::Never
                        }
                    }
                    SplashMode::Always => {
                        if dir > 0 {
                            SplashMode::Never
                        } else {
                            SplashMode::FirstLaunch
                        }
                    }
                    SplashMode::Never => {
                        if dir > 0 {
                            SplashMode::FirstLaunch
                        } else {
                            SplashMode::Always
                        }
                    }
                };
            }
            _ => {}
        }
    }

    /// Paint the screen: the two options, the "more coming" line, and the
    /// action hints.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        draw_header(f, Screen::Prefs);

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
            &format!(
                "{marker} Theme: {} (placeholder — themes come later)",
                shared.config.ui.theme
            ),
            style,
        );

        let marker = if self.focus == 1 { ">" } else { " " };
        let style = if self.focus == 1 {
            focused_style()
        } else {
            plain_style()
        };
        draw(
            f,
            2,
            3,
            &format!(
                "{marker} Splash intro: {}",
                splash_label(shared.config.ui.splash)
            ),
            style,
        );

        draw(f, 2, 5, "(more options coming soon)", dim_style());

        draw_footer(f, PREFS_HINTS, PRIMARY_PREFS);
    }
}

/// The splash-mode label, in the order it cycles.
#[must_use]
pub fn splash_label(mode: SplashMode) -> &'static str {
    match mode {
        SplashMode::FirstLaunch => "first launch",
        SplashMode::Always => "always",
        SplashMode::Never => "never",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn theme_cycles_forward_and_back() {
        let mut screen = Prefs::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(shared.config.ui.theme, "dark");
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.theme, "auto");
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.theme, "light");
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.ui.theme, "auto");
    }

    #[test]
    fn splash_cycles() {
        let mut screen = Prefs::new();
        screen.focus = 1;
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.splash, SplashMode::Always);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.splash, SplashMode::Never);
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.ui.splash, SplashMode::Always);
    }

    #[test]
    fn enter_advances_and_esc_goes_back() {
        let mut screen = Prefs::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Back
        );
    }

    #[test]
    fn focus_moves_with_arrows() {
        let mut screen = Prefs::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, 1);
        // Two rows only: Down from the last row clamps instead of falling off.
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, 1);
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, 0);
    }
}
