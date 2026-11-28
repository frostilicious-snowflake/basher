//! Onboarding wizard: a full-screen, step-based setup flow.
//!
//! Welcome → AI → Tools → Review → Done. The Appearance step (the theme and
//! the splash) was removed in task 075: appearance lives in `:settings`, where
//! it carries no second "step" in onboarding.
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
//! Key bindings (card 037: `Enter` never has a side effect outside the modes):
//! - Up/Down or Tab/Shift+Tab: move field focus (per screen).
//! - Enter: continue to the next screen (validating the draft first).
//! - `t`: run the current screen's connection test. It runs on a background
//!   thread and reports through a spinner line, so the loop never blocks.
//! - Esc: back one screen (closes an open dropdown first on the LLM screen).
//! - Printable chars / Backspace: edit the focused text field.
//! - `s`/`S` on Welcome: skip. Esc/Ctrl+C/Ctrl+Q on Welcome (or Ctrl+C/Ctrl+Q
//!   anywhere): abort.
//!
//! Every screen renders through the shared chrome ([`draw_header`],
//! [`draw_footer`]): the header carries the step (`step 2 of 5`) and the
//! footer one legend line, so navigation is always visible and identical.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
use crate::i18n::{t, ta};
use crate::llm::Model;
use crate::sidecar::{Sidecar, SidecarProgress, SidecarStage};
use crate::terminal::liveness;
use crate::theme;

mod done;
mod job;
mod llm;
mod review;
mod tools;
mod welcome;

use self::tools::InstallState;

pub(crate) use self::job::{AsyncJob, TestLine};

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
    Review,
    Done,
}

/// How many steps the header advertises (`Welcome` … `Review`).
pub(crate) const TOTAL_STEPS: u16 = 4;

/// The short step labels of the four wizard steps, shown in the header's step
/// bar (task 044; the Appearance step was removed in task 075).
pub(crate) fn step_labels() -> [String; 4] {
    [
        t("wizard-step-welcome"),
        t("wizard-step-ai"),
        t("wizard-step-tools"),
        t("wizard-step-review"),
    ]
}

impl Screen {
    /// The next screen in the flow (`None` after [`Screen::Done`]).
    #[must_use]
    pub fn next(self) -> Option<Self> {
        match self {
            Screen::Welcome => Some(Screen::Llm),
            Screen::Llm => Some(Screen::Tools),
            Screen::Tools => Some(Screen::Review),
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
            Screen::Review => Some(Screen::Tools),
            Screen::Done => Some(Screen::Review),
        }
    }

    /// The screen's name, shown in the header.
    #[must_use]
    pub fn title(self) -> String {
        match self {
            Screen::Welcome => t("wizard-title-welcome"),
            Screen::Llm => t("wizard-title-llm"),
            Screen::Tools => t("wizard-title-tools"),
            Screen::Review => t("wizard-title-review"),
            Screen::Done => t("wizard-title-done"),
        }
    }

    /// The 1-based step shown in the header (`Done` keeps the last step).
    #[must_use]
    pub fn step(self) -> u16 {
        match self {
            Screen::Welcome => 1,
            Screen::Llm => 2,
            Screen::Tools => 3,
            Screen::Review | Screen::Done => TOTAL_STEPS,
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
    /// The LLM endpoint connection test, running off the UI thread (card 037).
    pub llm_test: AsyncJob<TestLine>,
    /// The model-list fetch, running off the UI thread (card 037). The value
    /// is `(base_url, outcome)` so a result that lands after the user edited
    /// the URL is still self-describing.
    pub model_fetch: AsyncJob<(String, Result<Vec<Model>, String>)>,
    /// What GPU detection found (card 073/074, DC-062/DC-063): the wizard
    /// preselects the model and the context from it instead of asking which
    /// backend to use. `None` in the pure constructors (the tests), where the
    /// defaults stay as they were.
    pub detection: Option<&'static crate::sidecar::gpu::Detection>,
    /// The debounced, keyless reachability probe of the endpoint (card 164,
    /// DC-114): armed on commit and fired between frames. Its result lands in
    /// [`WizardShared::llm_test`].
    pub endpoint_probe: crate::setup::probe::Debounce,
}

impl WizardShared {
    /// Build a draft from a prefilled config. Pure: no environment access.
    #[must_use]
    pub fn from_prefill(config: &Config, first_launch: bool) -> Self {
        let mut config = config.clone();
        // A local-model setup always carries a model and a context size; the
        // wizard must never open on an empty local screen (card 041).
        if config.llm.mode == LlmMode::Native {
            if config.llm.local_model.is_none() {
                config.llm.local_model =
                    Some(crate::sidecar::llamacpp::default_model().id.to_owned());
            }
            if config.llm.context_size == 0 {
                config.llm.context_size = crate::sidecar::llamacpp::DEFAULT_CONTEXT_SIZE;
            }
        }
        let context_text = if config.llm.context_size == 0 {
            String::new()
        } else {
            config.llm.context_size.to_string()
        };
        Self {
            config,
            first_launch,
            env_api_key: None,
            detection: None,
            context_text,
            fetched_for: None,
            models: Vec::new(),
            fetch_error: None,
            context_auto: false,
            llm_test: AsyncJob::new(),
            model_fetch: AsyncJob::new(),
            endpoint_probe: crate::setup::probe::Debounce::new(),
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
    review: review::Review,
    done: done::Done,
}

impl Wizard {
    /// A new wizard at the Welcome screen, with the draft prefilled.
    #[must_use]
    pub fn new(prefill: &Config, first_launch: bool) -> Self {
        Self {
            shared: {
                let mut shared = WizardShared::from_prefill(prefill, first_launch);
                shared.detection = Some(crate::sidecar::gpu::detection());
                shared
            },
            screen: Screen::Welcome,
            tools_visited: false,
            install: None,
            welcome: welcome::Welcome,
            llm: {
                let mut llm = llm::LlmScreen::new();
                // Land the cursor on the active mode radio (task 075).
                llm.focus_mode(prefill.llm.mode);
                llm
            },
            tools: tools::Tools::new(),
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
        // Ctrl+← / Ctrl+→ step back / forward from any screen (the draft is
        // kept), so the wizard can be walked freely instead of only linearly.
        // The synthetic keys reuse the screen's own Back/Next (and its
        // validation) rather than bypassing it.
        if ctrl && key.code == KeyCode::Right {
            return self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        if ctrl && key.code == KeyCode::Left {
            return self.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }

        let flow = match self.screen {
            Screen::Welcome => self.welcome.handle_key(key, &mut self.shared),
            Screen::Llm => self.llm.handle_key(key, &mut self.shared),
            Screen::Tools => self.tools.handle_key(key, &mut self.shared),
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
            Screen::Tools => self.tools.render(f, &self.shared),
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
        if config.llm.mode == LlmMode::OpenAiCompatible {
            config.llm.api_key =
                resolve_api_key(&config.llm.api_key, self.shared.env_api_key.as_deref());
        } else {
            // A managed local model needs no key and no endpoint: the runtime
            // injects the live loopback URL and the curated model id.
            config.llm.api_key.clear();
            config.llm.base_url.clear();
            if let Some(local) = config.llm.local_model.clone() {
                config.llm.model = local;
            }
        }
        config.llm.context_size = context_text_to_u64(&self.shared.context_text);
        config
    }

    /// Pure decision: the background sidecar install starts only for LLM
    /// setups with the Open Terminal tool enabled (Native/Disabled Basher
    /// runs without a sidecar).
    #[must_use]
    fn should_start_sidecar_install(config: &Config) -> bool {
        config.llm.mode != LlmMode::Disabled && config.tools.open_terminal.enabled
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
                set_install_failure(&progress, &t("wizard-sidecar-no-home"));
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

    /// Whether any background work is in flight (the event loop uses this to
    /// switch to the [`INSTALL_POLL_TIMEOUT`] repaint cadence, so spinners and
    /// progress lines animate with no key input). Covers the sidecar install,
    /// the SearXNG setup sub-flow, the LLM connection test and the model-list
    /// fetch (card 037).
    #[must_use]
    fn animating(&self) -> bool {
        self.install_in_flight()
            || self.shared.llm_test.running().is_some()
            || self.shared.model_fetch.running().is_some()
            || self.shared.endpoint_probe.pending()
            || self.llm.downloading()
    }

    /// Whether the background sidecar install is still running.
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

    /// Apply the background threads' reports between frames (card 037): the
    /// LLM connection test, the model fetch (both consumed by the LLM screen)
    /// and the SearXNG setup sub-flow. A no-op while nothing is in flight.
    fn tick(&mut self) {
        // DC-114: fire the debounced, keyless reachability probe once the
        // endpoint field has been quiet. It never sends the API key and never
        // blocks a save; its result lands in `llm_test` and paints the
        // Connection line.
        if let Some(url) = self.shared.endpoint_probe.take_due(Instant::now()) {
            self.shared
                .llm_test
                .start(url.clone(), move || {
                    match crate::setup::llm::reachability(&url) {
                        Ok(message) => TestLine::ok(message),
                        Err(message) => TestLine::failed(message),
                    }
                });
        }
        self.shared.llm_test.poll();
        self.shared.model_fetch.poll();
        self.llm.tick(&mut self.shared);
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

    // The wizard owns its own frame loop, so the app's animation registry
    // cannot reach it (task 102, DC-089): a *local* registry runs the modal
    // entrance over ~120 ms — an exit is unnecessary, the caller's frame
    // takes over the screen when the wizard closes.
    let mut animations = crate::anim::Animations::new(&prefill.ui);

    // Initial paint; after that the screen repaints on every handled event,
    // and — while a background sidecar install is in flight — on every poll
    // wake so the progress line advances with no key input.
    terminal
        .draw(|f| {
            wizard.render(f);
            // The entrance starts with the wizard's own first composed frame as
            // its source cells (the frame is not the effect's source until it
            // exists).
            let area = f.area();
            animations.start(
                crate::anim::EffectId::Modal,
                crate::anim::Goal::Modal {
                    rect: area,
                    open: true,
                    cells: crate::anim::snapshot(f.buffer_mut(), area),
                },
                Instant::now(),
            );
        })
        .map_err(AppError::Io)?;

    loop {
        // The driving terminal can disappear while the wizard is open (a
        // scripted driver that exited): abort instead of spinning on the
        // hung-up tty.
        if liveness::lost() {
            return Ok(WizardOutcome::Aborted);
        }
        let event = if wizard.animating() || animations.animating() {
            // Something is in flight (sidecar install, SearXNG setup, a
            // connection test or a model fetch) or the entrance is running:
            // poll so its progress line repaints ~10 times a second even
            // without input.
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
                    // A keypress snaps the entrance to the settled frame (no
                    // trail) and then reaches the wizard unchanged.
                    animations.cancel_all();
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
        let anim_now = Instant::now();
        animations.tick(anim_now);
        terminal
            .draw(|f| {
                wizard.render(f);
                let area = f.area();
                animations.paint(f.buffer_mut(), area, anim_now);
            })
            .map_err(AppError::Io)?;
    }
}

/// Paint the screen background (the theme's dark base everywhere).
fn paint_background(f: &mut ratatui::Frame) {
    let area = f.area();
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::bg()));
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

/// The style of a screen title in the header.
#[must_use]
fn title_style() -> Style {
    Style::default().fg(theme::ansi(15)).bold()
}

/// The style of the footer's primary action (the key that continues the flow).
#[must_use]
fn primary_style() -> Style {
    Style::default().fg(theme::ansi(15)).bold()
}

/// The spinner frames every "working…" indicator shares (card 037): the loop
/// repaints ~10 times a second while a job is in flight, so motion is visible.
const SPINNER_FRAMES: &[&str] = &["|", "/", "-", "\\"];

/// The current spinner frame, advanced every 250 ms (time-based, so every
/// spinner on the screen agrees).
#[must_use]
pub(crate) fn spinner() -> &'static str {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    SPINNER_FRAMES[(millis / 250 % SPINNER_FRAMES.len() as u128) as usize]
}

/// Draw a full-width rule (under the header, above the footer).
pub(crate) fn draw_rule(f: &mut ratatui::Frame, y: u16) {
    let width = f.area().width as usize;
    draw(f, 0, y, &"─".repeat(width), dim_style());
}

/// Draw the shared header on row 0 — `Basher setup › <title>` left, `step N of
/// 5` right — with a rule under it (row 1). Every screen calls this instead of
/// drawing its own title.
pub(crate) fn draw_header(f: &mut ratatui::Frame, screen: Screen) {
    let area = f.area();
    let title = screen.title();
    let brand = t("wizard-header-brand");
    draw(f, 2, 0, &brand, dim_style());
    let title_x = 2 + brand.chars().count() as u16 + 3;
    draw(f, title_x, 0, &format!("› {title}"), title_style());
    // The step bar (task 044): where this screen sits in the five steps, so
    // "where am I / how do I move on" is never a guess. The current step is
    // bright, the others dim.
    let step = usize::from(screen.step());
    let mut bar = String::new();
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let labels = step_labels();
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            bar.push_str(" · ");
        }
        let text = format!("{} {label}", index + 1);
        segments.push((bar.chars().count(), text.chars().count()));
        bar.push_str(&text);
    }
    let bar_x = area.width.saturating_sub(bar.chars().count() as u16 + 2);
    if bar_x > title_x + title.chars().count() as u16 + 3 {
        draw(f, bar_x, 0, &bar, dim_style());
        if let Some((offset, len)) = segments.get(step.saturating_sub(1)) {
            let text: String = bar.chars().skip(*offset).take(*len).collect();
            draw(f, bar_x + *offset as u16, 0, &text, primary_style());
        }
    } else {
        // Too narrow for the bar: the plain step counter still says where
        // this screen sits.
        let right = ta(
            "wizard-header-step",
            &[
                ("n", screen.step().to_string()),
                ("total", TOTAL_STEPS.to_string()),
            ],
        );
        let right_x = area
            .width
            .saturating_sub(right.chars().count() as u16 + 2)
            .max(title_x + title.chars().count() as u16 + 4);
        if right_x + right.chars().count() as u16 <= area.width {
            draw(f, right_x, 0, &right, dim_style());
        }
    }
    draw_rule(f, 1);
}

/// Draw the footer: a rule above and one legend line at the bottom. `primary`
/// is the index of the hint that continues the flow (rendered bright); the
/// rest are dim.
pub(crate) fn draw_footer<K: AsRef<str>, L: AsRef<str>>(
    f: &mut ratatui::Frame,
    hints: &[(K, L)],
    primary: usize,
) {
    let area = f.area();
    let y = area.height.saturating_sub(2);
    draw_rule(f, y.saturating_sub(1));
    // Drop trailing hints rather than clip one mid-word: a terminal too narrow
    // for the whole legend still shows the keys that matter — the primary one
    // is never dropped (BR-028).
    let width = area.width as usize;
    let primary = primary.min(hints.len().saturating_sub(1));
    let columns = |keep: &[bool]| -> usize {
        let mut columns = 0;
        let mut drawn = 0;
        for (index, (key, label)) in hints.iter().enumerate() {
            if !keep[index] {
                continue;
            }
            if drawn > 0 {
                columns += 5;
            }
            columns += key.as_ref().chars().count() + 2 + label.as_ref().chars().count();
            drawn += 1;
        }
        columns
    };
    // A narrow terminal loses whole hints, never half a word: extras after the
    // primary go first (Esc), then the ones before it, nearest first (the
    // test key), so navigation and the primary action stay readable (BR-028).
    let mut keep = vec![true; hints.len()];
    let mut order: Vec<usize> = (primary + 1..hints.len()).rev().collect();
    order.extend((0..primary).rev());
    for index in order {
        if 2 + columns(&keep) <= width {
            break;
        }
        keep[index] = false;
    }
    let mut x: u16 = 2;
    for (index, (key, label)) in hints.iter().enumerate() {
        if !keep[index] {
            continue;
        }
        let text = format!("{}  {}", key.as_ref(), label.as_ref());
        let style = if index == primary {
            primary_style()
        } else {
            dim_style()
        };
        if x as usize + text.chars().count() > width {
            draw_truncated(f, x, y, &text, style);
        } else {
            draw(f, x, y, &text, style);
        }
        x += text.chars().count() as u16 + 5;
    }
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

/// Break `text` into display lines of at most `width` columns, wrapping on
/// spaces and hard-breaking a single word that is wider than a line.
fn wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut current = String::new();
        for word in line.split_inclusive(' ') {
            if !current.is_empty() && current.chars().count() + word.chars().count() > width {
                lines.push(current.trim_end().to_owned());
                current = word.trim_start().to_owned();
            } else {
                current.push_str(word);
            }
            // A single word wider than the row: hard-break it.
            while current.chars().count() > width {
                let cut: String = current.chars().take(width).collect();
                lines.push(cut);
                current = current.chars().skip(width).collect();
            }
        }
        if !current.trim().is_empty() {
            lines.push(current.trim_end().to_owned());
        } else if line.is_empty() {
            lines.push(String::new());
        }
    }
    lines
}

/// The rows [`draw_wrapped`] will use for `text` in `width` columns — so a
/// caller can reserve space before drawing (BR-028).
#[must_use]
pub(crate) fn wrapped_rows(text: &str, width: u16) -> u16 {
    wrap_lines(text, width as usize).len() as u16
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
    for line in wrap_lines(text, width as usize) {
        draw(f, x, row, &line, style);
        row += 1;
    }
    row
}

/// Style of a focused row (reversed; bright text stays legible both ways).
#[must_use]
fn focused_style() -> Style {
    Style::default()
        .fg(theme::ansi(15))
        .add_modifier(Modifier::REVERSED)
}

/// Style of an unfocused row.
#[must_use]
fn plain_style() -> Style {
    Style::default().fg(theme::fg())
}

/// Style for hints and secondary text.
#[must_use]
fn dim_style() -> Style {
    Style::default().fg(theme::ansi(8))
}

/// Style for errors.
#[must_use]
fn error_style() -> Style {
    Style::default().fg(theme::ansi(1))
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

/// The column where a row's value starts (labels are shorter than this).
pub(crate) const VALUE_COLUMN: u16 = 22;

/// The text column of a label, i.e. after the two-column focus marker at `x=2`.
pub(crate) const LABEL_COLUMN: u16 = 4;

/// The column where the values of a block start, from a list of `prefixes`
/// (a row's marker, radio and label as drawn from `x=2`, so the leading two
/// columns are included in each count). The result is the first column of the
/// value: two columns past the widest prefix, never before `min`.
///
/// Screens used to pick this column by hand — `12` for one row, `44` for the
/// next, `22` for the fields — so a translated label that grew two characters
/// ran into its value (BR-028: `Nedladdn` + `ladda ner`). Measuring the block
/// makes the column a consequence of the copy instead of a guess about it.
#[must_use]
pub(crate) fn value_column<S: AsRef<str>>(prefixes: &[S], min: u16) -> u16 {
    let widest = prefixes
        .iter()
        .map(|prefix| prefix.as_ref().chars().count() as u16)
        .max()
        .unwrap_or(0);
    min.max(widest.saturating_add(4))
}

/// A row whose value is typed: `label  [ value▊ ]` (task 044). The brackets
/// and the caret are the affordance that says "type here" — the wizard's
/// fields used to read as static text.
pub(crate) fn text_field_row(
    f: &mut ratatui::Frame,
    y: u16,
    label: &str,
    value: &str,
    focused: bool,
    hint: Option<&str>,
) {
    text_field_row_at(f, y, label, value, focused, hint, VALUE_COLUMN);
}

/// [`text_field_row`] with the value column chosen by the screen, so a field
/// lines up with the list rows above it (BR-028).
pub(crate) fn text_field_row_at(
    f: &mut ratatui::Frame,
    y: u16,
    label: &str,
    value: &str,
    focused: bool,
    hint: Option<&str>,
    value_x: u16,
) {
    let style = if focused {
        focused_style()
    } else {
        plain_style()
    };
    let marker = if focused { ">" } else { " " };
    let shown = if focused {
        format!("[ {value}▊ ]")
    } else {
        format!("[ {value} ]")
    };
    draw(f, 2, y, &format!("{marker} {label}"), style);
    draw_truncated(f, value_x, y, &shown, style);
    if let Some(hint) = hint {
        let x = value_x + shown.chars().count() as u16 + 2;
        // Drop the hint rather than leave a lone `…` on a narrow terminal.
        if x + 8 <= f.area().width {
            draw_truncated(f, x, y, hint, dim_style());
        }
    }
}

/// An action row (task 044): the explicit target that performs the screen's
/// step. Every screen ends with one, so `Enter` never has to guess.
pub(crate) fn action_row(f: &mut ratatui::Frame, y: u16, label: &str, focused: bool) {
    let style = if focused {
        primary_style()
    } else {
        plain_style()
    };
    let marker = if focused { "▸" } else { " " };
    draw(f, 2, y, &format!("{marker} {label}"), style);
}

/// The screen's continue action, drawn just above the footer (task 044).
/// Sits one row above the error line so both stay visible.
pub(crate) fn continue_row(f: &mut ratatui::Frame, label: &str, focused: bool) {
    let y = f.area().height.saturating_sub(5);
    action_row(f, y, label, focused);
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

    /// BR-028: a value column is measured from the copy, so a longer
    /// translation moves the values instead of running into them.
    #[test]
    fn the_value_column_grows_with_the_widest_prefix() {
        // Two columns of air past the prefix, and never before the minimum.
        assert_eq!(value_column(&["  Modell"], VALUE_COLUMN), VALUE_COLUMN);
        assert_eq!(
            value_column(&["  Modell", "  ( ) En OpenAI-kompatibel endpoint"], 0),
            "  ( ) En OpenAI-kompatibel endpoint".chars().count() as u16 + 4
        );
        // A wide copy never pushes the value past the frame: the caller clamps.
        assert!(value_column(&["x".repeat(200)], 0) > 100);
    }

    /// [`wrapped_rows`] is what a screen reserves before drawing; it must agree
    /// with the rows [`draw_wrapped`] actually consumes.
    #[test]
    fn wrapped_rows_matches_what_draw_wrapped_uses() {
        for (text, width) in [
            ("hej", 10),
            ("en ganska lång rad som måste brytas", 12),
            ("a  b\n\nc", 4),
            ("supercalifragilisticexpialidocious", 5),
        ] {
            let backend = ratatui::backend::TestBackend::new(30, 12);
            let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
            let mut end = 0;
            terminal
                .draw(|f| {
                    end = draw_wrapped(f, 0, 0, width, text, Style::default());
                })
                .expect("draw");
            assert_eq!(
                end,
                wrapped_rows(text, width),
                "mismatch for {text:?} at {width}"
            );
        }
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
    fn every_screen_carries_a_step_and_a_title() {
        assert_eq!(Screen::Welcome.step(), 1);
        assert_eq!(Screen::Llm.step(), 2);
        assert_eq!(Screen::Tools.step(), 3);
        assert_eq!(Screen::Review.step(), TOTAL_STEPS);
        assert_eq!(Screen::Done.step(), TOTAL_STEPS);
        assert_eq!(Screen::Llm.title(), "LLM");
        assert_eq!(Screen::Review.title(), "Review");
    }

    /// Card 037: every screen's footer renders one legend line of
    /// `key  label` pairs, with the primary action highlighted.
    #[test]
    fn the_footer_legend_lists_every_key_and_highlights_the_primary() {
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        let hints: &[(&str, &str)] = &[("↑/↓", "field"), ("⏎", "continue"), ("Esc", "back")];
        terminal.draw(|f| draw_footer(f, hints, 1)).expect("draw");
        let cells = terminal.backend().buffer().content();
        let row: String = cells
            .iter()
            .skip(22 * 80)
            .take(80)
            .map(|cell| cell.symbol().to_owned())
            .collect();
        assert!(row.contains("↑/↓  field"), "row was: {row}");
        assert!(row.contains("⏎  continue"), "row was: {row}");
        assert!(row.contains("Esc  back"), "row was: {row}");
        // The primary hint is bright, the others dim.
        let primary = cells[22 * 80 + 15].style().fg;
        let other = cells[22 * 80 + 2].style().fg;
        assert_ne!(primary, other, "the primary hint must stand out");
        // The rule sits directly above the legend.
        let rule_row: String = cells
            .iter()
            .skip(21 * 80)
            .take(8)
            .map(|cell| cell.symbol().to_owned())
            .collect();
        assert_eq!(rule_row, "────────");
    }

    #[test]
    fn nothing_in_flight_means_no_animation() {
        assert!(!wizard(true).animating());
    }

    /// The event loop polls (and therefore repaints spinners) exactly while a
    /// background job is in flight.
    #[test]
    fn a_job_in_flight_keeps_the_wizard_animated() {
        let mut wizard = wizard(true);
        let (release, blocked) = std::sync::mpsc::channel::<String>();
        let (done, _finished) = std::sync::mpsc::channel::<String>();
        wizard.shared.model_fetch.start("target", move || {
            let _ = blocked.recv(); // blocks until the test releases it
            let _ = done.send("x".to_owned());
            ("target".to_owned(), Ok(Vec::new()))
        });
        assert!(wizard.animating(), "an in-flight fetch animates the loop");

        let _ = release.send("go".to_owned());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && wizard.animating() {
            wizard.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!wizard.animating(), "the finished job stops the animation");
    }

    #[test]
    fn screen_next_walks_the_whole_flow() {
        assert_eq!(Screen::Welcome.next(), Some(Screen::Llm));
        assert_eq!(Screen::Llm.next(), Some(Screen::Tools));
        assert_eq!(Screen::Tools.next(), Some(Screen::Review));
        assert_eq!(Screen::Review.next(), Some(Screen::Done));
        assert_eq!(Screen::Done.next(), None);
    }

    #[test]
    fn screen_previous_walks_back_to_welcome() {
        assert_eq!(Screen::Llm.previous(), Some(Screen::Welcome));
        assert_eq!(Screen::Tools.previous(), Some(Screen::Llm));
        assert_eq!(Screen::Review.previous(), Some(Screen::Tools));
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
    fn ctrl_arrows_walk_the_steps_and_keep_the_draft() {
        let mut wizard = wizard(true);
        // Welcome → AI (Ctrl+→ is the screen's own Enter).
        assert!(wizard.handle_key(ctrl(KeyCode::Right)).is_none());
        assert_eq!(wizard.screen, Screen::Llm);
        // Choose "no AI" so walking into Tools starts no sidecar install. The
        // screen lands the cursor on the active radio (task 075).
        wizard.shared.config.llm.mode = LlmMode::Disabled;
        wizard.llm.focus_mode(LlmMode::Disabled);
        wizard.shared.config.ui.theme = "kept-theme".to_owned();
        for expected in [Screen::Tools, Screen::Review] {
            assert!(wizard.handle_key(ctrl(KeyCode::Right)).is_none());
            assert_eq!(wizard.screen, expected);
        }
        // Ctrl+← steps back and the draft is untouched.
        assert!(wizard.handle_key(ctrl(KeyCode::Left)).is_none());
        assert_eq!(wizard.screen, Screen::Tools);
        assert_eq!(wizard.shared.config.ui.theme, "kept-theme");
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

        // A managed local model is a real AI mode: the Open Terminal sidecar
        // still installs when the tool is enabled (DC-053).
        config.llm.mode = LlmMode::Native;
        assert!(Wizard::should_start_sidecar_install(&config));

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
        wizard.llm.focus_mode(LlmMode::Disabled); // the active radio (task 075)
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
