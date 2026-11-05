//! The Tools screen: Open Terminal (required, always on) and the SearXNG
//! toggle with its base URL.
//!
//! On first entry the screen starts a background sidecar install (for LLM
//! setups) and renders its live progress on the Open Terminal row. The
//! install is non-blocking and non-fatal: a failure never prevents
//! finishing the wizard — a later agent turn retries and surfaces the
//! error in the transcript.

use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::Frame;

use crate::sidecar::SidecarStage;
use crate::theme;

use super::{dim_style, draw, field_row, focused_style, plain_style, Flow, WizardShared};

/// Default SearXNG base URL (matches the config schema default).
const DEFAULT_SEARXNG: &str = "http://localhost:8888";

/// Spinner frames for the in-progress install status (the wizard repaints
/// ~10 times a second while an install is in flight).
const SPINNER_FRAMES: &[&str] = &["|", "/", "-", "\\"];

/// Shared state of the background sidecar install: written by the install
/// thread, read by the Tools screen (progress) and the wizard loop
/// (in-flight check).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallState {
    /// The last reported stage (`None` = the thread has not reported yet).
    pub stage: Option<SidecarStage>,
    /// Human-readable detail of the last report.
    pub detail: String,
    /// The failure reason, set once the install fails.
    pub error: Option<String>,
}

/// The status suffix for the Open Terminal row: `None` while nothing has
/// been reported yet, the live detail while the install runs, the running
/// port when it is ready, and a short failure reason when it failed.
#[must_use]
pub fn sidecar_status_line(state: &InstallState) -> Option<String> {
    match state.stage {
        None => None,
        Some(SidecarStage::Failed) => Some(format!(
            "install failed: {}",
            state.error.as_deref().unwrap_or("unknown error")
        )),
        Some(_) => Some(state.detail.clone()).filter(|detail| !detail.is_empty()),
    }
}

/// The current spinner frame (time-based; advances every 250 ms).
#[must_use]
fn spinner_frame() -> &'static str {
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    SPINNER_FRAMES[(millis / 250 % SPINNER_FRAMES.len() as u128) as usize]
}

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

    /// Paint the screen: the required Open Terminal row (with the live
    /// sidecar install progress, when one is tracked), the SearXNG toggle
    /// and URL, the curl hint, and the action hints.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared, install: Option<&InstallState>) {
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
        let base = "required · always on";
        draw(f, 4, 3, base, dim_style());
        // The live install status, drawn right after the base text.
        if let Some(state) = install {
            if let Some(status) = sidecar_status_line(state) {
                let (text, status_style) = match state.stage {
                    Some(SidecarStage::Ready) => {
                        (format!(" · {status}"), Style::default().fg(theme::ANSI[2]))
                    }
                    Some(SidecarStage::Failed) => {
                        (format!(" · {status}"), Style::default().fg(theme::ANSI[1]))
                    }
                    Some(_) => (format!(" · {} {status}", spinner_frame()), dim_style()),
                    None => (String::new(), dim_style()),
                };
                let x = 4 + base.chars().count() as u16;
                draw(f, x, 3, &text, status_style);
            }
        }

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

    #[test]
    fn status_line_is_empty_before_any_report() {
        assert_eq!(sidecar_status_line(&InstallState::default()), None);
    }

    #[test]
    fn status_line_shows_the_live_detail_while_installing() {
        let installing = InstallState {
            stage: Some(SidecarStage::UvBootstrap),
            detail: "installing uv…".to_owned(),
            error: None,
        };
        assert_eq!(
            sidecar_status_line(&installing),
            Some("installing uv…".to_owned())
        );
        let starting = InstallState {
            stage: Some(SidecarStage::Starting),
            detail: "starting Open Terminal (first run downloads it)…".to_owned(),
            error: None,
        };
        assert_eq!(
            sidecar_status_line(&starting),
            Some("starting Open Terminal (first run downloads it)…".to_owned())
        );
    }

    #[test]
    fn status_line_shows_the_port_when_ready() {
        let state = InstallState {
            stage: Some(SidecarStage::Ready),
            detail: "✓ running on port 43695".to_owned(),
            error: None,
        };
        assert_eq!(
            sidecar_status_line(&state),
            Some("✓ running on port 43695".to_owned())
        );
    }

    #[test]
    fn status_line_shows_the_failure_reason() {
        let state = InstallState {
            stage: Some(SidecarStage::Failed),
            detail: String::new(),
            error: Some("no network".to_owned()),
        };
        assert_eq!(
            sidecar_status_line(&state),
            Some("install failed: no network".to_owned())
        );
    }

    #[test]
    fn status_line_falls_back_when_the_error_is_missing() {
        let state = InstallState {
            stage: Some(SidecarStage::Failed),
            detail: String::new(),
            error: None,
        };
        assert_eq!(
            sidecar_status_line(&state),
            Some("install failed: unknown error".to_owned())
        );
    }

    /// The text of row `y` of a freshly rendered Tools screen.
    fn rendered_row(
        screen: &Tools,
        shared: &WizardShared,
        install: Option<&InstallState>,
        y: u16,
    ) -> String {
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|f| screen.render(f, shared, install))
            .expect("draw");
        let row = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .skip(usize::from(y) * 80)
            .take(80)
            .map(|cell| cell.symbol().to_owned())
            .collect::<String>();
        row.trim().to_owned()
    }

    #[test]
    fn tools_row_shows_the_install_progress() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        let install = InstallState {
            stage: Some(SidecarStage::UvBootstrap),
            detail: "installing uv…".to_owned(),
            error: None,
        };
        let row = rendered_row(&screen, &shared, Some(&install), 3);
        assert!(row.starts_with("required · always on"), "row was: {row}");
        assert!(row.contains("installing uv…"), "row was: {row}");
    }

    #[test]
    fn tools_row_shows_the_running_port_when_ready() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        let install = InstallState {
            stage: Some(SidecarStage::Ready),
            detail: "✓ running on port 43695".to_owned(),
            error: None,
        };
        let row = rendered_row(&screen, &shared, Some(&install), 3);
        assert!(row.contains("✓ running on port 43695"), "row was: {row}");
    }

    #[test]
    fn tools_row_shows_the_failure_when_failed() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        let install = InstallState {
            stage: Some(SidecarStage::Failed),
            detail: String::new(),
            error: Some("no network".to_owned()),
        };
        let row = rendered_row(&screen, &shared, Some(&install), 3);
        assert!(row.contains("install failed: no network"), "row was: {row}");
    }

    #[test]
    fn tools_row_is_plain_without_install_state() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        let row = rendered_row(&screen, &shared, None, 3);
        assert_eq!(row, "required · always on");
    }
}
