//! The wizard's first screen: the wordmark, the pitch, and Start/Skip.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Style};
use ratatui::Frame;

use crate::brand;
use crate::theme;

use super::{
    continue_row, dim_style, draw_centered, draw_footer, draw_header, plain_style, Flow, Screen,
    WizardShared,
};

/// The footer legend ([`PRIMARY_START`] is rendered bright).
const WELCOME_HINTS: &[(&str, &str)] = &[
    ("⏎", "start setup"),
    ("s", "skip, no AI"),
    ("Ctrl+Q", "quit"),
];

/// Index of the footer hint that starts the setup.
const PRIMARY_START: usize = 0;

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

    /// Paint the wordmark, the pitch, the notes, and the footer.
    pub fn render(&self, f: &mut Frame) {
        draw_header(f, Screen::Welcome);
        let mid = f.area().height / 2;
        // One shared, legible wordmark (card 040): the big art when it fits and
        // colour is allowed, plain bold otherwise. Never drawn twice.
        draw_wordmark(f, mid.saturating_sub(11));

        let pitch = Style::default().fg(theme::ansi(14));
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
            "· AI fallback — anything the shell can't run goes to the AI",
            plain_style(),
        );
        draw_centered(
            f,
            mid.saturating_add(1),
            "about a minute · you can change any of it later with :settings",
            dim_style(),
        );

        continue_row(f, "Start setup", true);
        draw_footer(f, WELCOME_HINTS, PRIMARY_START);
    }
}

/// Draw the shared wordmark, centered, tinted with the active theme's gradient
/// (plain bold when colour is off or even the compact art will not fit).
fn draw_wordmark(f: &mut Frame, top: u16) {
    let width = f.area().width;
    let height = f.area().height;
    let plain = || Style::default().fg(theme::ansi(15)).bold();
    let fallback = |f: &mut Frame, top: u16, plain: Style| {
        draw_centered(f, top.saturating_add(2), "Basher", plain);
    };

    if !brand::color_ok() {
        fallback(f, top, plain());
        return;
    }
    let Some(art) = brand::wordmark_for(width, brand::unicode_ok()) else {
        fallback(f, top, plain());
        return;
    };
    let art_w = brand::art_width(art);
    let art_h = art.len() as u16;
    if art_w + 2 > width || art_h + top > height {
        fallback(f, top, plain());
        return;
    }
    let x0 = (width - art_w) / 2;
    let stops = theme::gradient();
    for (row_i, row) in art.iter().enumerate() {
        for (col_i, ch) in row.chars().enumerate() {
            if ch == ' ' {
                continue;
            }
            let x = x0 + col_i as u16;
            let y = top + row_i as u16;
            if x >= width || y >= height {
                continue;
            }
            let rgb = brand::lerp3(
                stops[0],
                stops[1],
                stops[2],
                brand::diagonal(col_i as u16, row_i as u16, art_w, art_h),
            );
            let style = Style::default().fg(Color::Rgb(rgb.0, rgb.1, rgb.2)).bold();
            f.buffer_mut()[(x, y)].set_char(ch).set_style(style);
        }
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
