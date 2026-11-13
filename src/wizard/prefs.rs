//! The Appearance screen: theme and splash mode, both cycled with
//! left/right arrows.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use crate::config::SplashMode;

use super::{
    choice_row, continue_row, dim_style, draw, draw_footer, draw_header, Flow, Screen, WizardShared,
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

/// The focus index of the screen's continue action (task 044).
const CONTINUE_ROW: usize = 2;

/// The theme options, in cycle order (task 048: the real palettes).
const THEMES: [&str; 4] = ["tokyo-night", "gruvbox-dark", "nord", "solarized-light"];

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
                self.focus = (self.focus + 1).min(CONTINUE_ROW);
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
                    .unwrap_or(0);
                let next = (index as isize + dir).rem_euclid(THEMES.len() as isize) as usize;
                shared.config.ui.theme = THEMES[next].to_owned();
                // Live preview: the whole wizard repaints in the new palette.
                crate::theme::set_by_name(&shared.config.ui.theme);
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

    /// Paint the screen: the two options, the "more coming" line, the
    /// continue action, and the action hints.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        draw_header(f, Screen::Prefs);

        choice_row(
            f,
            2,
            "Theme",
            &format!(
                "{} — {}",
                crate::theme::current().name,
                crate::theme::current().description
            ),
            self.focus == 0,
        );
        choice_row(
            f,
            3,
            "Splash intro",
            splash_label(shared.config.ui.splash),
            self.focus == 1,
        );

        draw(
            f,
            2,
            5,
            "Text width, the AI, and every tool are in  :settings  once you're in.",
            dim_style(),
        );

        continue_row(f, "Continue", self.focus == CONTINUE_ROW);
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
        // The pre-048 default name resolves to the first real theme, and the
        // row cycles the real list (task 048).
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.theme, "gruvbox-dark");
        assert_eq!(crate::theme::current().name, "gruvbox-dark");
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.ui.theme, "nord");
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.ui.theme, "gruvbox-dark");
        // A full cycle comes back around (from index 1, four steps).
        for _ in 0..4 {
            screen.handle_key(press(KeyCode::Right), &mut shared);
        }
        assert_eq!(shared.config.ui.theme, "gruvbox-dark");
        // Left walks back one theme (and the first theme wraps to the last).
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.ui.theme, "tokyo-night");
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.ui.theme, "solarized-light");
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
        // The continue action is the last focus position (task 044): Down
        // reaches it and clamps there instead of falling off.
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, CONTINUE_ROW);
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, CONTINUE_ROW);
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, 1);
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, 0);
    }
}
