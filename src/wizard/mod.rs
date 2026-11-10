//! Onboarding wizard: a full-screen, six-step setup flow.
//!
//! Welcome → LLM → Tools → Prefs → Review → Done.
//!
//! [`run`] takes over the terminal exactly like [`crate::splash::run`] does
//! (raw mode + alternate screen), restores it on every exit path, and returns
//! a [`WizardOutcome`] that the caller persists (or discards, on abort). The
//! wizard is modal and never touches the PTY. When re-opened from the
//! in-shell `:settings` command (DC-011), the app instead calls [`run_modal`]
//! on its own terminal, which skips all terminal setup/teardown.
//!
//! All flow logic is pure and unit-testable: each screen translates a
//! [`KeyEvent`] into a [`Flow`], and [`Wizard::apply_flow`] maps flows to
//! screen transitions and outcomes. Rendering is a thin wrapper over that
//! state.
//!
//! Key bindings:
//! - Up/Down or Tab/Shift+Tab: move field focus (per screen).
//! - Enter: activate the focused item / advance.
//! - Esc: back one screen (closes an open dropdown first on the LLM screen).
//! - Printable chars / Backspace: edit the focused text field.
//! - `s`/`S` on Welcome: skip. Esc/Ctrl+C/Ctrl+Q on Welcome (or Ctrl+C/Ctrl+Q
//!   anywhere): abort.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Modifier, Style};
use ratatui::Terminal;

use crate::config::{Config, LlmMode};
use crate::error::AppError;
use crate::llm::Model;
use crate::sidecar::{Sidecar, SidecarProgress, SidecarStage};
use crate::terminal::liveness;
use crate::theme;

mod done;
mod llm;
mod prefs;
mod review;
mod tools;
mod welcome;

use self::tools::InstallState;

// The field-editing helpers, shared with the settings panel (task 027):
// the panel edits the same fields with the same conventions.
pub(crate) use self::llm::{context_text_to_u64, resolve_api_key};

/// Poll interval while a background sidecar install is in flight: the loop
/// wakes ~10 times a second so the progress line repaints with no key
/// input. When nothing is in flight the loop blocks on the event queue
/// (zero idle CPU).
const INSTALL_POLL_TIMEOUT: Duration = Duration::from_millis(100);

/// The outcome of the wizard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WizardOutcome {
    /// Completed or skipped; the caller persists this config.
    Saved(Box<Config>),
    /// Aborted (Esc on the welcome screen / Ctrl+C / Ctrl+Q): no changes.
    Aborted,
}

impl WizardOutcome {
    /// The saved config, if the wizard did not abort.
    // Callers match on the enum directly; the unit tests use this helper.
    #[allow(dead_code)]
    #[must_use]
    pub fn saved(self) -> Option<Config> {
        match self {
            Self::Saved(config) => Some(*config),
            Self::Aborted => None,
        }
    }
}

/// The wizard's screens, in flow order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Welcome,
    Llm,
    Tools,
    Prefs,
    Review,
    Done,
}

impl Screen {
    /// The next screen in the flow (`None` after [`Screen::Done`]).
    #[must_use]
    pub fn next(self) -> Option<Self> {
        match self {
            Screen::Welcome => Some(Screen::Llm),
            Screen::Llm => Some(Screen::Tools),
            Screen::Tools => Some(Screen::Prefs),
            Screen::Prefs => Some(Screen::Review),
            Screen::Review => Some(Screen::Done),
            Screen::Done => None,
        }
    }

    /// The previous screen (`None` at [`Screen::Welcome`]).
    #[must_use]
    pub fn previous(self) -> Option<Self> {
        match self {
            Screen::Welcome => None,
            Screen::Llm => Some(Screen::Welcome),
            Screen::Tools => Some(Screen::Llm),
            Screen::Prefs => Some(Screen::Tools),
            Screen::Review => Some(Screen::Prefs),
            Screen::Done => Some(Screen::Review),
        }
    }
}

/// What a screen wants the dispatcher to do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Redraw; the screen stayed put.
    Stay,
    /// Advance to the next screen.
    Next,
    /// Go back one screen (aborts at the first screen).
    Back,
    /// Skip the wizard (first launch: save a default config with AI off and
    /// show the Done screen; on re-open: same as abort).
    Skip,
    /// The Done screen was acknowledged: return the saved config.
    Finish,
    /// Abort the wizard: no changes.
    Abort,
}

/// The wizard's editable draft plus derived state, shared by all screens.
///
/// The draft is a clone of the prefilled [`Config`] (re-entrancy per DC-011:
/// re-opening the wizard edits the existing config, not the defaults). Text
/// fields that the config stores in another form (the context size, a `u64`)
/// keep a string draft here.
#[derive(Debug, Clone)]
pub struct WizardShared {
    /// The editable draft config.
    pub config: Config,
    /// Whether this is the first launch (skipping writes a disabled default).
    pub first_launch: bool,
    /// `BASHER_LLM_API_KEY` as read when the wizard started. The pure logic
    /// never reads the environment; [`run`] injects this.
    pub env_api_key: Option<String>,
    /// Draft text of the context-size field.
    pub context_text: String,
    /// The base URL the fetched model list refers to (`None` = no fetch yet,
    /// or the URL changed after the fetch).
    pub fetched_for: Option<String>,
    /// Models from the last successful fetch (empty when the fetch failed).
    pub models: Vec<Model>,
    /// Human-readable model-fetch failure (also "set the base URL first").
    pub fetch_error: Option<String>,
    /// True when the context size came from the endpoint, not the user.
    pub context_auto: bool,
    /// The result of the last connection test, if any.
    pub last_test: Option<llm::TestLine>,
}

impl WizardShared {
    /// Build a draft from a prefilled config. Pure: no environment access.
    #[must_use]
    pub fn from_prefill(config: &Config, first_launch: bool) -> Self {
        let context_text = if config.llm.context_size == 0 {
            String::new()
        } else {
            config.llm.context_size.to_string()
        };
        Self {
            config: config.clone(),
            first_launch,
            env_api_key: None,
            context_text,
            fetched_for: None,
            models: Vec::new(),
            fetch_error: None,
            context_auto: false,
            last_test: None,
        }
    }

    /// The state of the model fetch relative to the current base URL.
    #[must_use]
    pub fn fetch_state(&self) -> llm::FetchState {
        match self.fetched_for.as_deref() {
            Some(url) if url == self.config.llm.base_url.trim() => {
                if self.fetch_error.is_some() {
                    llm::FetchState::Failed
                } else {
                    llm::FetchState::Ready
                }
            }
            _ => llm::FetchState::Pending,
        }
    }
}

/// The config a first-launch "Skip" writes: all defaults with the AI off.
#[must_use]
pub fn skip_config() -> Config {
    let mut config = Config::default();
    config.llm.mode = LlmMode::Disabled;
    config
}

/// The wizard: shared draft state, one screen struct each, and the current
/// screen.
pub struct Wizard {
    /// The shared draft and derived state.
    pub shared: WizardShared,
    /// The screen currently shown.
    pub screen: Screen,
    /// True once the Tools screen has been entered (the sidecar install is
    /// started on first entry only, per wizard run).
    tools_visited: bool,
    /// The background sidecar install's shared state (`None` = not started).
    install: Option<Arc<Mutex<InstallState>>>,
    welcome: welcome::Welcome,
    llm: llm::LlmScreen,
    tools: tools::Tools,
    prefs: prefs::Prefs,
    review: review::Review,
    done: done::Done,
}

impl Wizard {
    /// A new wizard at the Welcome screen, with the draft prefilled.
    #[must_use]
    pub fn new(prefill: &Config, first_launch: bool) -> Self {
        Self {
            shared: WizardShared::from_prefill(prefill, first_launch),
            screen: Screen::Welcome,
            tools_visited: false,
            install: None,
            welcome: welcome::Welcome,
            llm: llm::LlmScreen::new(),
            tools: tools::Tools::new(),
            prefs: prefs::Prefs::new(),
            review: review::Review,
            done: done::Done,
        }
    }

    /// Translate a key press. `Some(outcome)` means the wizard is over.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<WizardOutcome> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        // Ctrl+C / Ctrl+Q abort from any screen.
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Some(WizardOutcome::Aborted);
        }

        let flow = match self.screen {
            Screen::Welcome => self.welcome.handle_key(key, &mut self.shared),
            Screen::Llm => self.llm.handle_key(key, &mut self.shared),
            Screen::Tools => self.tools.handle_key(key, &mut self.shared),
            Screen::Prefs => self.prefs.handle_key(key, &mut self.shared),
            Screen::Review => self.review.handle_key(key, &mut self.shared),
            Screen::Done => self.done.handle_key(key, &mut self.shared),
        };
        self.apply_flow(flow)
    }

    /// Paint the current screen.
    pub fn render(&self, f: &mut ratatui::Frame) {
        paint_background(f);
        match self.screen {
            Screen::Welcome => self.welcome.render(f),
            Screen::Llm => self.llm.render(f, &self.shared),
            Screen::Tools => {
                let install = self.install.as_deref().and_then(|state| state.lock().ok());
                self.tools.render(f, &self.shared, install.as_deref())
            }
            Screen::Prefs => self.prefs.render(f, &self.shared),
            Screen::Review => self.review.render(f, &self.shared),
            Screen::Done => self.done.render(f),
        }
    }

    /// Map a screen's [`Flow`] to a transition or a terminal outcome.
    fn apply_flow(&mut self, flow: Flow) -> Option<WizardOutcome> {
        match flow {
            Flow::Stay => None,
            Flow::Next => {
                let next = self.screen.next().unwrap_or(Screen::Done);
                self.screen = next;
                if next == Screen::Tools && !self.tools_visited {
                    self.tools_visited = true;
                    self.start_sidecar_install();
                }
                None
            }
            Flow::Back => match self.screen.previous() {
                Some(prev) => {
                    self.screen = prev;
                    None
                }
                None => Some(WizardOutcome::Aborted),
            },
            Flow::Skip => {
                if self.shared.first_launch {
                    self.shared.config = skip_config();
                    self.screen = Screen::Done;
                    None
                } else {
                    Some(WizardOutcome::Aborted)
                }
            }
            Flow::Finish => Some(WizardOutcome::Saved(Box::new(self.final_config()))),
            Flow::Abort => Some(WizardOutcome::Aborted),
        }
    }

    /// The config handed back on [`Flow::Finish`]: the draft with the API key
    /// resolved (field, then env var) and the context size parsed. A skipped
    /// (Disabled) config is returned as-is — a clean default with the AI off,
    /// never carrying an env key or a stale context-size draft.
    #[must_use]
    pub fn final_config(&self) -> Config {
        let mut config = self.shared.config.clone();
        if config.llm.mode == LlmMode::Disabled {
            return config;
        }
        config.llm.api_key =
            resolve_api_key(&config.llm.api_key, self.shared.env_api_key.as_deref());
        config.llm.context_size = context_text_to_u64(&self.shared.context_text);
        config
    }

    /// Pure decision: the background sidecar install starts only for LLM
    /// setups with the Open Terminal tool enabled (Native/Disabled Basher
    /// runs without a sidecar).
    #[must_use]
    fn should_start_sidecar_install(config: &Config) -> bool {
        config.llm.mode == LlmMode::OpenAiCompatible && config.tools.open_terminal.enabled
    }

    /// Start the background sidecar install for the Tools screen (first
    /// entry only). The thread never touches the terminal/stdout — progress
    /// goes through the shared [`InstallState`] only. It is deliberately
    /// detached and is never joined or cancelled: if the wizard is aborted
    /// (and the process exits) while a download is in flight, the thread
    /// dies with the process — that is fine, a partial install is never
    /// worse than the clean retry `ensure_running` performs next time.
    fn start_sidecar_install(&mut self) {
        if !Self::should_start_sidecar_install(&self.shared.config) {
            return;
        }
        let state = Arc::new(Mutex::new(InstallState::default()));
        let progress = state.clone();
        std::thread::spawn(move || {
            // A fresh manager: the state file paths are global, so a
            // healthy instance started earlier (e.g. a re-opened wizard)
            // is reused in ~1 s.
            let Some(sidecar) = Sidecar::new() else {
                set_install_failure(
                    &progress,
                    "no home directory: the sidecar cannot be installed",
                );
                return;
            };
            let report = |p: SidecarProgress| {
                if let Ok(mut current) = progress.lock() {
                    current.stage = Some(p.stage);
                    current.detail = p.detail;
                }
            };
            if let Err(err) = sidecar.ensure_running_with_progress(&report) {
                set_install_failure(&progress, &err.to_string());
            }
        });
        self.install = Some(state);
    }

    /// Whether the background install is still running (the event loop uses
    /// this to switch to the [`INSTALL_POLL_TIMEOUT`] repaint cadence).
    /// Covers the sidecar install and the SearXNG setup sub-flow (task 015).
    #[must_use]
    fn install_in_flight(&self) -> bool {
        let sidecar_in_flight = match self.install.as_deref().and_then(|state| state.lock().ok()) {
            Some(state) => !matches!(
                state.stage,
                Some(SidecarStage::Ready) | Some(SidecarStage::Failed)
            ),
            None => false,
        };
        sidecar_in_flight || self.tools.setup_in_flight()
    }

    /// Apply the background threads' reports between frames (the SearXNG
    /// setup sub-flow, task 015): a no-op while nothing is in flight.
    fn tick(&mut self) {
        if self.screen == Screen::Tools {
            self.tools.tick(&mut self.shared);
        }
    }
}

/// Record a failure in the shared install state (poison-tolerant: a
/// poisoned mutex simply means the reader gives up on this update).
fn set_install_failure(state: &Mutex<InstallState>, message: &str) {
    if let Ok(mut current) = state.lock() {
        current.stage = Some(SidecarStage::Failed);
        current.detail = message.to_owned();
        current.error = Some(message.to_owned());
    }
}

/// Run the onboarding wizard. Takes over the terminal exactly like
/// [`crate::splash::run`] (raw mode + alternate screen), restores it on every
/// exit path, and returns the outcome. The wizard is modal and never touches
/// the PTY.
pub fn run(prefill: &Config, first_launch: bool) -> Result<WizardOutcome, AppError> {
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Hide).map_err(AppError::Io)?;

    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;
    let result = run_modal(&mut terminal, prefill, first_launch);

    // Drain the events queued while the wizard owned the screen so they cannot
    // leak into the parent shell as type-ahead, then restore the terminal
    // even on error (mirrors splash::run; SGR state is reset explicitly so
    // the wizard's dark theme is not the parent shell's default styling).
    while !liveness::lost() && event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            break;
        }
    }
    let _ = execute!(
        stdout,
        Show,
        ResetColor,
        SetAttribute(Attribute::Reset),
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();

    result
}

/// Run the wizard's modal event loop on a terminal the caller already owns.
///
/// Unlike [`run`], this does **no** terminal setup or teardown: no raw-mode
/// changes, no alternate-screen enter/leave. The caller (the app's main loop,
/// via the in-shell `:settings` command) owns those, and its next frame
/// repaints over the wizard's last frame automatically.
pub fn run_modal(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    prefill: &Config,
    first_launch: bool,
) -> Result<WizardOutcome, AppError> {
    let mut wizard = Wizard::new(prefill, first_launch);

    // Seed the API key from the environment (the pure logic never reads the
    // environment itself): a pre-filled field keeps its value; an empty field
    // is seeded so the user can see that a key is in play.
    wizard.shared.env_api_key = std::env::var("BASHER_LLM_API_KEY")
        .ok()
        .filter(|value| !value.is_empty());
    if wizard.shared.config.llm.api_key.is_empty() {
        if let Some(key) = &wizard.shared.env_api_key {
            wizard.shared.config.llm.api_key = key.clone();
        }
    }

    // Initial paint; after that the screen repaints on every handled event,
    // and — while a background sidecar install is in flight — on every poll
    // wake so the progress line advances with no key input.
    terminal.draw(|f| wizard.render(f)).map_err(AppError::Io)?;

    loop {
        // The driving terminal can disappear while the wizard is open (a
        // scripted driver that exited): abort instead of spinning on the
        // hung-up tty.
        if liveness::lost() {
            return Ok(WizardOutcome::Aborted);
        }
        let event = if wizard.install_in_flight() {
            // Install in flight: poll so the progress repaints ~10 times a
            // second even without input.
            match event::poll(INSTALL_POLL_TIMEOUT).map_err(AppError::Io)? {
                true => Some(event::read().map_err(AppError::Io)?),
                false => None,
            }
        } else {
            // Nothing to animate: block on the event queue (zero idle CPU).
            Some(event::read().map_err(AppError::Io)?)
        };
        if let Some(event) = event {
            match event {
                Event::Resize(w, h) => {
                    terminal
                        .resize(ratatui::layout::Rect::new(0, 0, w, h))
                        .map_err(AppError::Io)?;
                }
                Event::Key(key) => {
                    if let Some(outcome) = wizard.handle_key(key) {
                        return Ok(outcome);
                    }
                }
                _ => {}
            }
        }
        // Background reports (SearXNG setup) apply between frames, so the
        // next draw reflects them even without a key press.
        wizard.tick();
        terminal.draw(|f| wizard.render(f)).map_err(AppError::Io)?;
    }
}

/// Paint the screen background (the theme's dark base everywhere).
fn paint_background(f: &mut ratatui::Frame) {
    let area = f.area();
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::BG));
}

/// Draw `text` at (x, y); ratatui clips at the frame edges.
fn draw(f: &mut ratatui::Frame, x: u16, y: u16, text: &str, style: Style) {
    f.buffer_mut().set_string(x, y, text, style);
}

/// Draw `text` horizontally centered on row `y`.
fn draw_centered(f: &mut ratatui::Frame, y: u16, text: &str, style: Style) {
    let x = f.area().width.saturating_sub(text.chars().count() as u16) / 2;
    draw(f, x, y, text, style);
}

/// Draw `text` at (x, y), clipped to the frame width with a trailing `…`
/// when it does not fit (task 036: no more silent mid-sentence truncation).
pub(crate) fn draw_truncated(f: &mut ratatui::Frame, x: u16, y: u16, text: &str, style: Style) {
    let width = f.area().width.saturating_sub(x).max(1);
    if text.chars().count() <= width as usize {
        draw(f, x, y, text, style);
        return;
    }
    let clipped: String = text.chars().take(width as usize - 1).collect();
    draw(f, x, y, &format!("{clipped}…"), style);
}

/// Word-wrap `text` starting at (x, y), fitting each line into `width`
/// columns, and return the first free row after the wrapped text (task 036:
/// long messages stay readable instead of hard-cut at a fixed column).
pub(crate) fn draw_wrapped(
    f: &mut ratatui::Frame,
    x: u16,
    y: u16,
    width: u16,
    text: &str,
    style: Style,
) -> u16 {
    let mut row = y;
    for line in text.split('\n') {
        let mut current = String::new();
        for word in line.split_inclusive(' ') {
            if !current.is_empty()
                && current.chars().count() + word.chars().count() > width as usize
            {
                draw(f, x, row, current.trim_end(), style);
                row += 1;
                current = word.trim_start().to_owned();
            } else {
                current.push_str(word);
            }
            // A single word wider than the row: hard-break it.
            while current.chars().count() > width as usize {
                let cut: String = current.chars().take(width as usize).collect();
                draw(f, x, row, &cut, style);
                row += 1;
                current = current.chars().skip(width as usize).collect();
            }
        }
        if !current.trim().is_empty() {
            draw(f, x, row, current.trim_end(), style);
            row += 1;
        } else if line.is_empty() {
            row += 1;
        }
    }
    row
}

/// Style of a focused row (reversed; bright text stays legible both ways).
#[must_use]
fn focused_style() -> Style {
    Style::default()
        .fg(theme::ANSI[15])
        .add_modifier(Modifier::REVERSED)
}

/// Style of an unfocused row.
#[must_use]
fn plain_style() -> Style {
    Style::default().fg(theme::FG)
}

/// Style for hints and secondary text.
#[must_use]
fn dim_style() -> Style {
    Style::default().fg(theme::ANSI[8])
}

/// Style for errors.
#[must_use]
fn error_style() -> Style {
    Style::default().fg(theme::ANSI[1])
}

/// A field row: `> label: value` when focused, `  label: value` otherwise.
fn field_row(f: &mut ratatui::Frame, y: u16, label: &str, value: &str, focused: bool) {
    let style = if focused {
        focused_style()
    } else {
        plain_style()
    };
    let marker = if focused { ">" } else { " " };
    draw(f, 2, y, &format!("{marker} {label}: {value}"), style);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn wizard(first_launch: bool) -> Wizard {
        Wizard::new(&Config::default(), first_launch)
    }

    #[test]
    fn skip_config_is_default_with_llm_disabled() {
        let config = skip_config();
        assert_eq!(config.llm.mode, LlmMode::Disabled);
        let mut default = Config::default();
        default.llm.mode = LlmMode::Disabled;
        assert_eq!(config, default);
    }

    #[test]
    fn screen_next_walks_the_whole_flow() {
        assert_eq!(Screen::Welcome.next(), Some(Screen::Llm));
        assert_eq!(Screen::Llm.next(), Some(Screen::Tools));
        assert_eq!(Screen::Tools.next(), Some(Screen::Prefs));
        assert_eq!(Screen::Prefs.next(), Some(Screen::Review));
        assert_eq!(Screen::Review.next(), Some(Screen::Done));
        assert_eq!(Screen::Done.next(), None);
    }

    #[test]
    fn screen_previous_walks_back_to_welcome() {
        assert_eq!(Screen::Llm.previous(), Some(Screen::Welcome));
        assert_eq!(Screen::Tools.previous(), Some(Screen::Llm));
        assert_eq!(Screen::Prefs.previous(), Some(Screen::Tools));
        assert_eq!(Screen::Review.previous(), Some(Screen::Prefs));
        assert_eq!(Screen::Done.previous(), Some(Screen::Review));
        assert_eq!(Screen::Welcome.previous(), None);
    }

    #[test]
    fn enter_on_welcome_advances_and_esc_goes_back() {
        let mut wizard = wizard(true);
        assert!(wizard.handle_key(press(KeyCode::Enter)).is_none());
        assert_eq!(wizard.screen, Screen::Llm);
        assert!(wizard.handle_key(press(KeyCode::Esc)).is_none());
        assert_eq!(wizard.screen, Screen::Welcome);
    }

    #[test]
    fn ctrl_c_aborts_anywhere() {
        let mut wizard = wizard(true);
        assert!(wizard.handle_key(press(KeyCode::Enter)).is_none());
        assert_eq!(
            wizard.handle_key(ctrl(KeyCode::Char('c'))),
            Some(WizardOutcome::Aborted)
        );
    }

    #[test]
    fn ctrl_q_aborts_anywhere() {
        let mut wizard = wizard(true);
        assert_eq!(
            wizard.handle_key(ctrl(KeyCode::Char('q'))),
            Some(WizardOutcome::Aborted)
        );
    }

    #[test]
    fn skip_on_first_launch_saves_disabled_config_after_done() {
        let mut wizard = wizard(true);
        assert!(wizard.handle_key(press(KeyCode::Char('s'))).is_none());
        assert_eq!(wizard.screen, Screen::Done);
        assert_eq!(wizard.shared.config.llm.mode, LlmMode::Disabled);

        let outcome = wizard.handle_key(press(KeyCode::Enter));
        let config = match outcome {
            Some(WizardOutcome::Saved(config)) => *config,
            other => panic!("expected Saved, got {other:?}"),
        };
        assert_eq!(config.llm.mode, LlmMode::Disabled);
    }

    #[test]
    fn skip_on_reopen_aborts() {
        let mut wizard = wizard(false);
        assert_eq!(
            wizard.handle_key(press(KeyCode::Char('S'))),
            Some(WizardOutcome::Aborted)
        );
    }

    #[test]
    fn final_config_applies_env_key_and_parses_context() {
        let mut wizard = wizard(true);
        wizard.shared.env_api_key = Some("sk-env".to_owned());
        wizard.shared.config.llm.api_key.clear();
        wizard.shared.context_text = "1234".to_owned();
        let config = wizard.final_config();
        assert_eq!(config.llm.api_key, "sk-env");
        assert_eq!(config.llm.context_size, 1234);
    }

    #[test]
    fn final_config_keeps_an_explicit_key() {
        let mut wizard = wizard(true);
        wizard.shared.env_api_key = Some("sk-env".to_owned());
        wizard.shared.config.llm.api_key = "sk-field".to_owned();
        assert_eq!(wizard.final_config().llm.api_key, "sk-field");
    }

    #[test]
    fn sidecar_install_starts_only_for_llm_setups() {
        let mut config = Config::default();
        assert!(Wizard::should_start_sidecar_install(&config));

        config.llm.mode = LlmMode::Native;
        assert!(!Wizard::should_start_sidecar_install(&config));

        config.llm.mode = LlmMode::Disabled;
        assert!(!Wizard::should_start_sidecar_install(&config));

        config.llm.mode = LlmMode::OpenAiCompatible;
        config.tools.open_terminal.enabled = false;
        assert!(!Wizard::should_start_sidecar_install(&config));
    }

    #[test]
    fn tools_entry_records_the_visit_and_skips_install_without_llm() {
        let mut wizard = wizard(true);
        wizard.shared.config.llm.mode = LlmMode::Disabled; // no thread spawn
        wizard.shared.context_text = "1234".to_owned(); // Llm validation
        assert!(wizard.handle_key(press(KeyCode::Enter)).is_none()); // → Llm
        assert!(wizard.handle_key(press(KeyCode::Enter)).is_none()); // → Tools
        assert_eq!(wizard.screen, Screen::Tools);
        assert!(
            wizard.install.is_none(),
            "no install thread without an LLM setup"
        );
        // Going back and re-entering must not change anything.
        assert!(wizard.handle_key(press(KeyCode::Esc)).is_none()); // → Llm
        assert!(wizard.handle_key(press(KeyCode::Enter)).is_none()); // → Tools
        assert!(wizard.install.is_none());
    }

    #[test]
    fn install_in_flight_tracks_the_stage() {
        let mut wizard = wizard(true);
        assert!(!wizard.install_in_flight(), "no install started");

        let state = Arc::new(Mutex::new(InstallState::default()));
        wizard.install = Some(state.clone());
        assert!(wizard.install_in_flight(), "no report yet = in flight");

        *state.lock().expect("state lock") = InstallState {
            stage: Some(SidecarStage::Ready),
            detail: "✓ running on port 1".to_owned(),
            error: None,
        };
        assert!(!wizard.install_in_flight(), "ready = not in flight");

        *state.lock().expect("state lock") = InstallState {
            stage: Some(SidecarStage::Failed),
            detail: String::new(),
            error: Some("boom".to_owned()),
        };
        assert!(!wizard.install_in_flight(), "failed = not in flight");
    }

    #[test]
    fn tick_is_a_noop_without_an_open_setup() {
        let mut wizard = wizard(true);
        // No setup sub-flow open: the tick must be a safe no-op on any screen.
        for _ in 0..3 {
            wizard.tick();
        }
        assert_eq!(wizard.screen, Screen::Welcome);
    }

    #[test]
    fn skipped_config_stays_clean_despite_stale_drafts() {
        // A user who typed into the LLM screen and then went back and skipped
        // must still get a pristine AI-off config.
        let mut wizard = wizard(true);
        wizard.shared.env_api_key = Some("sk-env".to_owned());
        wizard.shared.context_text = "999999".to_owned();
        wizard.shared.config.llm.api_key = "sk-typed".to_owned();
        wizard.shared.config.llm.base_url = "http://stale".to_owned();
        assert!(wizard.handle_key(press(KeyCode::Char('s'))).is_none()); // skip
        let outcome = wizard.handle_key(press(KeyCode::Enter)); // done
        let config = outcome
            .and_then(WizardOutcome::saved)
            .unwrap_or_else(|| panic!("expected Saved"));
        assert_eq!(config.llm.mode, LlmMode::Disabled);
        assert_eq!(config.llm.context_size, 0);
        assert_eq!(config.llm.api_key, "");
    }
}
