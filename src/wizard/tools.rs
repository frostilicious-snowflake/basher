//! The Tools screen: Open Terminal (required, always on), the web-search row,
//! and the guided web-search setup (task 015 → task 039).
//!
//! On first entry the screen starts a background sidecar install (for LLM
//! setups) and renders its live progress on the Open Terminal row. The
//! install is non-blocking and non-fatal: a failure never prevents finishing
//! the wizard — a later agent turn retries and surfaces the error in the
//! transcript.
//!
//! The web-search setup is a sub-flow on this screen whose state machine
//! lives in `crate::setup::searxng` (shared with the settings panel): detect
//! a running instance, then either use it, connect to an address the user
//! types (tested, like the LLM endpoint), install Basher's own instance, or
//! turn web search off. This module only translates keys into intents, applies
//! the host actions, and renders the wizard skin.

use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::Frame;

use crate::setup::searxng::{
    self, ConnectField, ProbeOutcome, SearxngSetup, SetupIntent, SetupPhase, SetupProgress,
};
use crate::sidecar::searxng::{SearxngSidecar, SearxngStage};
use crate::sidecar::SidecarStage;
use crate::theme;

use super::{
    action_row, continue_row, dim_style, draw, draw_footer, draw_header, draw_truncated,
    draw_wrapped, error_style, field_row, focused_style, plain_style, spinner, text_field_row,
    Flow, Screen, WizardShared,
};

/// Spinner frames for in-progress install status (the wizard repaints ~10
/// times a second while something is in flight).
const SPINNER_FRAMES: &[&str] = &["|", "/", "-", "\\"];

/// The footer legend of the plain Tools rows.
const TOOLS_HINTS: &[(&str, &str)] = &[
    ("↑/↓", "row"),
    ("⏎", "open / continue"),
    ("s", "skip web search"),
    ("Esc", "back"),
];
/// The index of the primary hint in [`TOOLS_HINTS`].
const PRIMARY_TOOLS: usize = 1;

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

/// The private-install spawner (a function pointer so tests substitute a
/// fake that never touches the network or the filesystem).
type InstallFn = fn(SearxngSidecar, Arc<Mutex<SetupProgress>>);

/// The Tools screen: one focus position over the rows (0 = Open Terminal,
/// 1 = web search, last = "Set up web search…").
pub struct Tools {
    focus: usize,
    /// The open web-search sub-flow (`None` = the plain rows).
    setup: Option<SearxngSetup>,
    /// The open page-fetching sub-flow (task 050).
    fetch_setup: Option<crate::setup::fetch::FetchSetup>,
    /// The install-thread spawner.
    install_fn: InstallFn,
}

/// The in-flight connect probe's result (task 050): a worker writes it, the
/// wizard's tick drains it. A `static` because the wizard has exactly one
/// instance per process (the sidecar locks use the same pattern), and it keeps
/// the probe off the UI thread — the wizard must never block on the network.
static FETCH_TEST: Mutex<Option<(String, Result<String, String>)>> = Mutex::new(None);

/// Probe a crawl4ai server on a worker thread and stash the result for the
/// wizard to pick up.
fn spawn_fetch_test(url: String, token: String) {
    std::thread::spawn(move || {
        let result = probe_crawl4ai(&url, &token);
        if let Ok(mut slot) = FETCH_TEST.lock() {
            *slot = Some((url, result));
        }
    });
}

/// Probe a crawl4ai server: its `/health` endpoint, then its playground, then
/// the root — the first success wins, a transport error is reported as is.
fn probe_crawl4ai(base_url: &str, token: &str) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(2))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|err| err.to_string())?;
    // The real contract is `POST /md` (what `fetch_url` uses), not a health
    // probe: a server can answer `/health` cheerfully and have no `/md` at
    // all — the owner met exactly one of those, and a green test there is a
    // trap. `example.com` is the smallest real page there is.
    let endpoint = format!("{base_url}/md");
    let mut request = client
        .post(&endpoint)
        .json(&serde_json::json!({ "url": "https://example.com" }));
    if !token.trim().is_empty() {
        request = request.bearer_auth(token.trim());
    }
    match request.send() {
        Ok(response) if response.status().is_success() => {
            let body = response.text().unwrap_or_default();
            let answered = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .map(|value| {
                    value.get("markdown").is_some()
                        || value.get("results").is_some()
                        || value.get("success").is_some()
                })
                .unwrap_or(false);
            if answered {
                Ok("fetched example.com through /md".to_owned())
            } else {
                Err(format!(
                    "{base_url}/md answered but not like crawl4ai (expected a `markdown` answer)"
                ))
            }
        }
        Ok(response) => {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            let head: String = body.chars().take(160).collect();
            match status.as_u16() {
                404 => Err(format!(
                    "{base_url} has no /md endpoint — page fetching needs a crawl4ai server \
                     there (or a bridge that exposes /md); it may still answer /health"
                )),
                401 | 403 => Err(format!(
                    "{base_url}/md rejected the token ({status}) — check the API key"
                )),
                _ => Err(format!("{base_url}/md answered {status}: {head}")),
            }
        }
        Err(err) => Err(format!("{base_url}: {err}")),
    }
}

impl Tools {
    /// A new screen focused on the continue action: hammering Enter walks
    /// the wizard forward (task 044).
    #[must_use]
    pub fn new() -> Self {
        Self {
            focus: Self::continue_row(),
            setup: None,
            fetch_setup: None,
            install_fn: searxng::spawn_private_install,
        }
    }

    /// The number of rows (the continue action is always last).
    fn row_count() -> usize {
        6
    }

    /// The focus index of the web-search state row.
    fn setup_info_row() -> usize {
        1
    }

    /// The focus index of the "Set up web search…" row.
    fn setup_row() -> usize {
        2
    }

    /// The focus index of the page-fetching state row.
    fn fetch_info_row() -> usize {
        3
    }

    /// The focus index of the "Set up page fetching…" row.
    fn fetch_row() -> usize {
        4
    }

    /// The focus index of the continue action.
    fn continue_row() -> usize {
        5
    }

    /// Translate a key press into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        // While a sub-flow is open, it owns the keyboard.
        if self.setup.is_some() {
            return self.handle_setup_key(key, shared);
        }
        if self.fetch_setup.is_some() {
            return self.handle_fetch_key(key, shared);
        }

        // Task 044: this screen never changes a value — the row below only
        // opens the sub-flow, and Enter continues the flow.
        match key.code {
            KeyCode::Up | KeyCode::Tab if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.move_focus(-1);
                Flow::Stay
            }
            KeyCode::Down | KeyCode::Tab => {
                self.move_focus(1);
                Flow::Stay
            }
            // Enter only ever moves forward (task 044): it opens the setup
            // sub-flow on its row and continues the flow from anywhere else.
            // Changing *what* web search is happens in the sub-flow, never
            // by pressing Enter on a row here (the old trap).
            KeyCode::Enter => {
                if self.focus == Self::setup_row() || self.focus == Self::setup_info_row() {
                    // Both the state row and its action row open the
                    // sub-flow: Enter on "Web search (SearXNG): off" must not
                    // silently leave the step.
                    self.start_setup(shared);
                    Flow::Stay
                } else if self.focus == Self::fetch_row() || self.focus == Self::fetch_info_row() {
                    self.start_fetch_setup();
                    Flow::Stay
                } else {
                    Flow::Next
                }
            }
            KeyCode::Esc => Flow::Back,
            _ => Flow::Stay,
        }
    }

    /// Start the setup sub-flow: open the mode screen (detection runs first).
    fn start_setup(&mut self, shared: &WizardShared) {
        self.setup = Some(SearxngSetup::starting_detection(searxng::candidates(
            &shared.config,
        )));
    }

    /// Open the page-fetching sub-flow (task 050).
    fn start_fetch_setup(&mut self) {
        self.fetch_setup = Some(crate::setup::fetch::FetchSetup::starting(
            crate::setup::fetch::managed_installed(),
        ));
    }

    /// Close it; focus lands back on its row.
    fn close_fetch_setup(&mut self) {
        self.fetch_setup = None;
        self.focus = Self::fetch_row();
    }

    /// Translate a key into the fetch flow's intent and run the host side.
    fn handle_fetch_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        use crate::setup::fetch::{self as flow, Intent};

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Whether the connect screen's text fields have the keyboard.
        let typing_fields = matches!(
            self.fetch_setup.as_ref().map(|setup| &setup.phase),
            Some(flow::Phase::Connect { .. })
        );
        let intent = match key.code {
            // Esc steps back out of the inner screens (as the web-search
            // sub-flow does) and leaves the sub-flow from the chooser.
            KeyCode::Esc => {
                let inner = matches!(
                    self.fetch_setup.as_ref().map(|setup| &setup.phase),
                    Some(flow::Phase::Connect { .. } | flow::Phase::Consent { .. })
                );
                if inner {
                    Intent::Back
                } else {
                    Intent::Close
                }
            }
            KeyCode::Up => Intent::MoveFocus(-1),
            KeyCode::Down | KeyCode::Tab => Intent::MoveFocus(1),
            KeyCode::Enter => Intent::Activate,
            KeyCode::Backspace => Intent::Backspace,
            KeyCode::Char('t') | KeyCode::Char('T') if ctrl => Intent::Test,
            // On the connect screen the fields own the keyboard: a letter is
            // *input*. Otherwise the token `homelab_secret_token` would have
            // triggered the `s` (skip) and `c` (connect instead) shortcuts and
            // closed the flow mid-typing — which is exactly what happened.
            KeyCode::Char('s') | KeyCode::Char('S') if !typing_fields => Intent::Skip,
            KeyCode::Char('c') | KeyCode::Char('C') if !typing_fields => Intent::ConnectInstead,
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                Intent::Input(c)
            }
            _ => Intent::None,
        };
        let Some(setup) = self.fetch_setup.as_mut() else {
            return Flow::Stay;
        };
        match flow::handle(setup, &mut shared.config, intent) {
            flow::HostAction::None => {}
            flow::HostAction::Close => self.close_fetch_setup(),
            flow::HostAction::StartInstall => {
                let progress = Arc::new(Mutex::new(flow::Progress {
                    detail: "starting…".to_owned(),
                    done: false,
                    error: None,
                }));
                if let Some(setup) = self.fetch_setup.as_mut() {
                    setup.progress = Some(progress.clone());
                }
                std::thread::spawn(move || {
                    let result =
                        crate::sidecar::fetch::FetchPaths::default_dirs().ok_or_else(|| {
                            "no home directory: the fetcher cannot be installed".to_owned()
                        });
                    let outcome = match result {
                        Ok(paths) => {
                            let mut report = |stage: &str| {
                                if let Ok(mut state) = progress.lock() {
                                    state.detail = stage.to_owned();
                                }
                            };
                            crate::sidecar::fetch::ensure_installed(&paths, &mut report)
                                .map_err(|err| err.to_string())
                        }
                        Err(err) => Err(err),
                    };
                    if let Ok(mut state) = progress.lock() {
                        state.detail = "done".to_owned();
                        state.done = true;
                        state.error = outcome.err();
                    }
                });
            }
            flow::HostAction::TestConnect { url, token } => spawn_fetch_test(url, token),
        }
        Flow::Stay
    }

    /// Close the sub-flow; focus lands back on the setup row.
    fn close_setup(&mut self) {
        self.setup = None;
        self.focus = Self::setup_row();
    }

    /// Translate a sub-flow key into the shared intent and apply it.
    fn handle_setup_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        // Esc steps back out of the connect screen, and leaves the sub-flow
        // from every other phase.
        if key.code == KeyCode::Esc {
            let connect = matches!(
                self.setup.as_ref().map(|setup| &setup.phase),
                Some(SetupPhase::Connect { .. })
            );
            let Some(setup) = self.setup.as_mut() else {
                return Flow::Stay;
            };
            let intent = if connect {
                SetupIntent::Back
            } else {
                SetupIntent::Close
            };
            if let searxng::SetupHostAction::Close =
                searxng::setup_handle(setup, &mut shared.config, intent)
            {
                self.close_setup();
            }
            return Flow::Stay;
        }
        let intent = self.setup_intent(key);
        let Some(setup) = self.setup.as_mut() else {
            return Flow::Stay;
        };
        match searxng::setup_handle(setup, &mut shared.config, intent) {
            searxng::SetupHostAction::None => {}
            searxng::SetupHostAction::Close => self.close_setup(),
            searxng::SetupHostAction::StartPrivate { dir } => {
                let progress = self
                    .setup
                    .as_ref()
                    .and_then(|setup| setup.progress.clone())
                    .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
                match SearxngSidecar::new() {
                    Some(sidecar) => {
                        (self.install_fn)(sidecar, progress.clone());
                        if let Some(setup) = self.setup.as_mut() {
                            setup.progress = Some(progress);
                            setup.phase = SetupPhase::Installing {
                                stage: None,
                                detail: "starting…".to_owned(),
                            };
                        }
                    }
                    None => {
                        if let Some(setup) = self.setup.as_mut() {
                            setup.phase = SetupPhase::Failed {
                                message: "no home directory: the private instance cannot be \
                                          installed"
                                    .to_owned(),
                                dir: dir.display().to_string(),
                            };
                        }
                    }
                }
            }
            searxng::SetupHostAction::TestConnect { url } => {
                if let Some(setup) = self.setup.as_mut() {
                    searxng::start_connect_test(setup, url);
                }
            }
        }
        Flow::Stay
    }

    /// The shared intent for a sub-flow key. `s` skips web search from every
    /// phase except the connect screen, where the text fields own the
    /// keyboard and `Enter` is the documented way out (it continues with web
    /// search off) — `Ctrl+S` still skips there.
    fn setup_intent(&self, key: KeyEvent) -> SetupIntent {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let skip = matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'));
        match &self.setup.as_ref().map(|setup| &setup.phase) {
            Some(SetupPhase::Detecting) => {
                if skip {
                    SetupIntent::Skip
                } else {
                    SetupIntent::Noop
                }
            }
            Some(SetupPhase::Mode { .. }) => match key.code {
                KeyCode::Up => SetupIntent::MoveFocus(-1),
                KeyCode::Down | KeyCode::Tab => SetupIntent::MoveFocus(1),
                KeyCode::Enter => SetupIntent::Activate,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Connect { focus, .. }) => {
                if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
                    return SetupIntent::Test;
                }
                if ctrl && skip {
                    return SetupIntent::Skip;
                }
                match key.code {
                    KeyCode::Up | KeyCode::Down | KeyCode::Tab => SetupIntent::MoveFocus(1),
                    KeyCode::Enter => SetupIntent::Activate,
                    KeyCode::Backspace => SetupIntent::Backspace,
                    KeyCode::Esc => SetupIntent::Back,
                    // Only the port field is digits-only; the address takes
                    // anything.
                    KeyCode::Char(c) => match focus {
                        ConnectField::Port if !c.is_ascii_digit() => SetupIntent::Noop,
                        _ => SetupIntent::Input(c),
                    },
                    _ => SetupIntent::Noop,
                }
            }
            Some(SetupPhase::Consent { .. }) => match key.code {
                KeyCode::Enter => SetupIntent::Activate,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Installing { .. }) => {
                if skip {
                    SetupIntent::Skip
                } else {
                    SetupIntent::Noop
                }
            }
            Some(SetupPhase::Success { .. }) => match key.code {
                KeyCode::Enter => SetupIntent::Activate,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Failed { .. }) => match key.code {
                KeyCode::Enter => SetupIntent::Activate,
                KeyCode::Char('c') | KeyCode::Char('C') => SetupIntent::ConnectInstead,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            None => SetupIntent::Noop,
        }
    }

    /// Apply the background threads' reports between frames (called by the
    /// wizard loop every iteration; a no-op while no thread runs).
    pub fn tick(&mut self, shared: &mut WizardShared) {
        if let Some(setup) = self.setup.as_mut() {
            searxng::setup_tick(setup, &mut shared.config);
        }
        // A finished connect probe (task 050) lands here.
        if let Ok(mut slot) = FETCH_TEST.lock() {
            if let Some((url, result)) = slot.take() {
                if let Some(setup) = self.fetch_setup.as_mut() {
                    crate::setup::fetch::apply_test(setup, &url, result);
                }
            }
        }
        if let Some(setup) = self.fetch_setup.as_mut() {
            crate::setup::fetch::tick(setup, &mut shared.config);
        }
    }

    /// Whether the sub-flow is waiting on a background thread (the wizard
    /// loop uses this to repaint at the in-flight cadence).
    #[must_use]
    pub fn setup_in_flight(&self) -> bool {
        searxng::setup_in_flight(&self.setup)
            || self
                .fetch_setup
                .as_ref()
                .is_some_and(crate::setup::fetch::in_flight)
    }

    fn move_focus(&mut self, delta: isize) {
        let count = Self::row_count() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(count) as usize;
    }

    /// Paint the screen: the required Open Terminal row (with the live
    /// sidecar install progress, when one is tracked), the web-search row,
    /// the "Set up web search…" action, and the footer legend. While the
    /// setup sub-flow is open, it renders instead of the rows.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared, install: Option<&InstallState>) {
        draw_header(f, Screen::Tools);

        if let Some(setup) = &self.setup {
            self.render_setup(f, setup);
            return;
        }
        if let Some(setup) = &self.fetch_setup {
            self.render_fetch(f, setup);
            return;
        }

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
                        (format!(" · {status}"), Style::default().fg(theme::ansi(2)))
                    }
                    Some(SidecarStage::Failed) => {
                        (format!(" · {status}"), Style::default().fg(theme::ansi(1)))
                    }
                    Some(_) => (format!(" · {} {status}", spinner_frame()), dim_style()),
                    None => (String::new(), dim_style()),
                };
                let x = 4 + base.chars().count() as u16;
                draw(f, x, 3, &text, status_style);
            }
        }

        // Web search: one toggle row plus a read-only state line (the address
        // itself is edited in the sub-flow, where it can be tested).
        let searxng = &shared.config.tools.searxng;
        let state = if searxng.enabled { "on" } else { "off" };
        field_row(f, 5, "Web search (SearXNG)", state, self.focus == 1);
        let detail = if !searxng.enabled {
            "the AI answers from its own knowledge only".to_owned()
        } else if searxng.managed {
            "Basher's own instance — it starts and stops with Basher".to_owned()
        } else {
            format!(
                "connected to {}",
                searxng.base_url.as_deref().unwrap_or("(no address)")
            )
        };
        draw_truncated(f, 4, 6, &detail, dim_style());

        // The guided setup action (task 044: the row that *opens* the
        // sub-flow — never a toggle, so Enter can never leave the user
        // flipping a boolean on the spot).
        action_row(
            f,
            8,
            "Set up web search…        connect, install, or turn it off",
            self.focus == Self::setup_row(),
        );

        // Page fetching (task 050): the same shape as web search above.
        let fetch = &shared.config.tools.fetch;
        let fetch_state = if !fetch.enabled {
            "off".to_owned()
        } else if fetch.managed {
            "Basher's own fetcher".to_owned()
        } else {
            "connected".to_owned()
        };
        // The same shape as the row above: informational, focusable, changed
        // only inside the sub-flow. It used to be drawn with an arrow
        // affordance that changed nothing and with the focus marker hard-coded
        // off — so the cursor could never reach it and nothing happened if the
        // user tried (the owner hit exactly that).
        field_row(
            f,
            10,
            "Page fetching",
            &fetch_state,
            self.focus == Self::fetch_info_row(),
        );
        let fetch_detail = if !fetch.enabled {
            "the AI works from search snippets only".to_owned()
        } else if fetch.managed {
            "trafilatura in a private environment · ready on the first page".to_owned()
        } else {
            format!(
                "crawl4ai at {}",
                fetch.base_url.as_deref().unwrap_or("(no address)")
            )
        };
        draw_truncated(f, 4, 11, &fetch_detail, dim_style());
        action_row(
            f,
            13,
            "Set up page fetching…",
            self.focus == Self::fetch_row(),
        );

        continue_row(f, "Continue", self.focus == Self::continue_row());
        draw_footer(f, TOOLS_HINTS, PRIMARY_TOOLS);
    }

    /// Paint the open page-fetching sub-flow (task 050).
    fn render_fetch(&self, f: &mut Frame, setup: &crate::setup::fetch::FetchSetup) {
        use crate::setup::fetch::{ConnectState, Field, Phase, MODES};

        let area = f.area();
        draw(
            f,
            2,
            3,
            "Page fetching: read a web page as Markdown",
            plain_style(),
        );

        match &setup.phase {
            Phase::Choosing { focus } => {
                let mut y: u16 = 5;
                for (index, mode) in MODES.iter().enumerate() {
                    let (label, note) = crate::setup::fetch::mode_line(*mode);
                    let focused = index == *focus;
                    action_row(f, y, label, focused);
                    draw_truncated(f, 6, y + 1, note, dim_style());
                    y += 3;
                }
                draw_footer(
                    f,
                    &[
                        ("↑/↓", "option"),
                        ("⏎", "choose"),
                        ("s", "no page fetching"),
                        ("Esc", "back"),
                    ],
                    1,
                );
            }
            Phase::Connect {
                address,
                port,
                focus,
                state,
            } => {
                text_field_row(
                    f,
                    5,
                    "Address",
                    address,
                    *focus == Field::Address,
                    (*focus == Field::Address).then_some("type to edit"),
                );
                text_field_row(
                    f,
                    6,
                    "Port",
                    port,
                    *focus == Field::Port,
                    (*focus == Field::Port).then_some("digits only"),
                );
                // A crawl4ai deployment usually wants a token; without this
                // field a token-protected server could never be configured
                // from the wizard (the owner's bridge needs one).
                text_field_row(
                    f,
                    7,
                    "API key",
                    &"*".repeat(setup.token.len()),
                    *focus == Field::Token,
                    if *focus == Field::Token {
                        Some("type to edit · only if the server asks for one")
                    } else {
                        None
                    },
                );
                let url = crate::setup::fetch::compose_url(address, port);
                draw_truncated(f, 2, 9, &format!("Base URL: {url}"), dim_style());
                match state {
                    ConnectState::Untested => {
                        draw_truncated(
                            f,
                            2,
                            11,
                            "Connection: — not tested yet  (Ctrl+T tests /md)",
                            dim_style(),
                        );
                    }
                    ConnectState::Testing => {
                        draw_truncated(
                            f,
                            2,
                            11,
                            &format!("Connection: {}  testing {url}/md …", spinner()),
                            plain_style(),
                        );
                    }
                    ConnectState::Ok(message) => {
                        draw_truncated(
                            f,
                            2,
                            11,
                            &format!("Connection: ✓ {message}"),
                            Style::default().fg(theme::ansi(2)),
                        );
                    }
                    ConnectState::Failed(message) => {
                        draw_truncated(
                            f,
                            2,
                            11,
                            &format!("Connection: ✗ {message}"),
                            error_style(),
                        );
                    }
                }
                let y = area.height.saturating_sub(9);
                action_row(
                    f,
                    y,
                    "Use this server",
                    matches!(state, ConnectState::Ok(_)),
                );
                // A dim hint, not an action row: while the fields own the
                // keyboard `s` types (it cannot skip from here), and `Esc`
                // goes back to the chooser where it does.
                draw_truncated(
                    f,
                    4,
                    y + 1,
                    "Esc goes back — `s` there turns page fetching off",
                    dim_style(),
                );
                draw_footer(
                    f,
                    &[
                        ("↑/↓", "field"),
                        ("Ctrl+T", "test"),
                        ("⏎", "next / use"),
                        ("Esc", "back"),
                    ],
                    2,
                );
            }
            Phase::Consent { dir } => {
                draw(f, 2, 5, "Install Basher's page fetcher", plain_style());
                draw_truncated(f, 4, 6, &format!("install dir: {dir}"), dim_style());
                draw_truncated(
                    f,
                    4,
                    7,
                    "uv + a private Python environment running trafilatura",
                    dim_style(),
                );
                draw_truncated(f, 4, 8, "≈20 MB on disk · no browser", dim_style());
                draw_truncated(
                    f,
                    4,
                    9,
                    "reads articles and documentation · for JavaScript pages, connect a crawl4ai server",
                    dim_style(),
                );
                let y = area.height.saturating_sub(7);
                action_row(f, y, "Install and continue", true);
                action_row(f, y + 1, "Continue without page fetching        (s)", false);
                draw_footer(
                    f,
                    &[("⏎", "install"), ("s", "no page fetching"), ("Esc", "back")],
                    0,
                );
            }
            Phase::Installing { detail } => {
                draw(
                    f,
                    2,
                    5,
                    &format!("{}  installing the page fetcher…", spinner()),
                    plain_style(),
                );
                draw_truncated(f, 4, 6, detail, dim_style());
                draw_truncated(
                    f,
                    4,
                    8,
                    "a few MB, once — later pages start instantly",
                    dim_style(),
                );
                draw_footer(f, &[("s", "no page fetching"), ("Esc", "back")], 0);
            }
            Phase::Success { detail } => {
                draw(
                    f,
                    2,
                    5,
                    &format!("✓ {detail}"),
                    Style::default().fg(theme::ansi(2)),
                );
                draw_truncated(
                    f,
                    4,
                    7,
                    "the AI can now read a page with fetch_url",
                    dim_style(),
                );
                draw_footer(f, &[("⏎", "continue"), ("Esc", "back")], 0);
            }
            Phase::Failed { message } => {
                draw(
                    f,
                    2,
                    5,
                    "✗ Page fetching could not be set up",
                    error_style(),
                );
                let width = area.width.saturating_sub(4).max(1);
                let mut row: u16 = 6;
                for line in searxng::wrap_detail(message) {
                    row = draw_wrapped(f, 4, row, width, &line, error_style());
                }
                let y = area.height.saturating_sub(7);
                action_row(f, y, "Retry the install", true);
                action_row(f, y + 1, "Connect to a crawl4ai server        (c)", false);
                action_row(f, y + 2, "Continue without page fetching        (s)", false);
                draw_footer(
                    f,
                    &[
                        ("⏎", "retry"),
                        ("c", "connect instead"),
                        ("s", "no page fetching"),
                        ("Esc", "back"),
                    ],
                    0,
                );
            }
        }
    }

    /// Paint the open setup sub-flow (replaces the plain rows).
    fn render_setup(&self, f: &mut Frame, setup: &SearxngSetup) {
        let area = f.area();
        let width = area.width.saturating_sub(4).max(1);
        match &setup.phase {
            SetupPhase::Detecting => {
                draw(
                    f,
                    2,
                    3,
                    &format!("{} checking for a running SearXNG…", spinner_frame()),
                    plain_style(),
                );
                draw(
                    f,
                    2,
                    5,
                    "looking at your configured address and the common local ports",
                    dim_style(),
                );
                draw_footer(f, &[("s", "skip web search"), ("Esc", "back")], 0);
            }
            SetupPhase::Mode {
                found,
                warning,
                focus,
            } => {
                draw(f, 2, 3, "Where should web search come from?", plain_style());
                let options = searxng::mode_options(found.as_ref());
                let mut y: u16 = 5;
                for (index, option) in options.iter().enumerate() {
                    let selected = index == *focus;
                    let marker = if selected { ">" } else { " " };
                    let (label, note) = searxng::mode_line(option);
                    draw(
                        f,
                        2,
                        y,
                        &format!("{marker} {label}"),
                        if selected {
                            focused_style()
                        } else {
                            plain_style()
                        },
                    );
                    y += 1;
                    draw_truncated(f, 6, y, &note, dim_style());
                    y += 1;
                }
                if let Some(warning) = warning {
                    for line in searxng::wrap_detail(warning) {
                        y = draw_wrapped(f, 2, y, width, &line, error_style());
                    }
                }
                draw_footer(
                    f,
                    &[
                        ("↑/↓", "option"),
                        ("⏎", "choose"),
                        ("s", "skip web search"),
                        ("Esc", "back"),
                    ],
                    1,
                );
            }
            SetupPhase::Connect {
                address,
                port,
                focus,
                test,
                testing,
                ..
            } => {
                draw(f, 2, 3, "Connect to a SearXNG instance", plain_style());
                field_row(f, 5, "Address", address, *focus == ConnectField::Address);
                field_row(f, 6, "Port", port, *focus == ConnectField::Port);
                // The composed URL, so there is no doubt what will be tested.
                let composed = searxng::compose_url(address, port)
                    .unwrap_or_else(|| "(type an address)".to_owned());
                draw_truncated(f, 4, 8, &format!("URL: {composed}"), dim_style());
                let mut y: u16 = 10;
                if *testing {
                    draw(
                        f,
                        2,
                        y,
                        &format!("{} testing {composed}…", spinner()),
                        dim_style(),
                    );
                    y += 1;
                } else {
                    match test {
                        Some(ProbeOutcome::Up { sample }) => {
                            draw(
                                f,
                                2,
                                y,
                                "✓ connected — the JSON search API answered",
                                Style::default().fg(theme::ansi(2)),
                            );
                            y += 1;
                            for line in searxng::wrap_detail(&format!("test search: {sample}")) {
                                y = draw_wrapped(f, 4, y, width, &line, dim_style());
                            }
                        }
                        Some(ProbeOutcome::JsonBlocked { fix }) => {
                            draw(
                                f,
                                2,
                                y,
                                "⚠ reachable, but the JSON API is blocked (403)",
                                Style::default().fg(theme::ansi(3)),
                            );
                            y += 1;
                            for line in searxng::wrap_detail(&format!("fix: {fix}")) {
                                y = draw_wrapped(f, 4, y, width, &line, dim_style());
                            }
                        }
                        Some(ProbeOutcome::Down { reason }) => {
                            draw(f, 2, y, "✗ not reachable", error_style());
                            y += 1;
                            for line in searxng::wrap_detail(reason) {
                                y = draw_wrapped(f, 4, y, width, &line, error_style());
                            }
                        }
                        None => {
                            draw(f, 2, y, "— not tested yet  (Ctrl+T tests it)", dim_style());
                            y += 1;
                        }
                    }
                }
                let _ = y;
                draw_footer(
                    f,
                    &[
                        ("↑/↓", "field"),
                        ("Ctrl+T", "test"),
                        ("⏎", "continue (no web search unless tested)"),
                        ("Esc", "back"),
                    ],
                    2,
                );
            }
            SetupPhase::Consent { dir } => {
                draw(f, 2, 3, "Install Basher's private SearXNG", plain_style());
                // Task 049: the owner's correction — say what it *is*, not
                // what it does not need.
                draw(
                    f,
                    4,
                    5,
                    "uv + a private Python environment, run by granian",
                    dim_style(),
                );
                draw_truncated(f, 4, 6, &format!("install dir: {dir}"), dim_style());
                draw(
                    f,
                    4,
                    7,
                    "≈450 MB on disk · starts and stops with Basher",
                    dim_style(),
                );
                draw(
                    f,
                    4,
                    8,
                    "includes uv's managed Python and its shareable package cache",
                    dim_style(),
                );
                for (y, line) in (9_u16..).zip(self.install_preview()) {
                    draw_truncated(f, 4, y, &format!("$ {line}"), dim_style());
                }
                // The two ways forward, as rows (task 049): the primary
                // action and the honest alternative — no hidden key needed.
                let row = 9 + self.install_preview().len() as u16 + 1;
                action_row(f, row, "Install and continue", true);
                action_row(f, row + 1, "Continue without web search        (s)", false);
                draw_footer(
                    f,
                    &[("⏎", "install"), ("s", "no web search"), ("Esc", "back")],
                    0,
                );
            }
            SetupPhase::Installing { stage, detail } => {
                draw(f, 2, 3, "Installing SearXNG…", plain_style());
                let label = stage.map_or("preparing", SearxngStage::label);
                draw(f, 4, 5, &format!("{} {label}", spinner()), plain_style());
                if !detail.is_empty() {
                    draw_truncated(f, 4, 6, detail, dim_style());
                }
                draw(
                    f,
                    4,
                    8,
                    "this runs once — the next start is instant",
                    dim_style(),
                );
                draw_footer(
                    f,
                    &[
                        ("s", "skip web search"),
                        ("Esc", "back (the install keeps running)"),
                    ],
                    0,
                );
            }
            SetupPhase::Success {
                base_url,
                managed,
                sample,
            } => {
                let what = if *managed {
                    "✓ Basher's private SearXNG is running"
                } else {
                    "✓ web search is connected"
                };
                draw(f, 2, 3, what, Style::default().fg(theme::ansi(2)).bold());
                draw_truncated(f, 4, 5, base_url, dim_style());
                let mut y: u16 = 6;
                for line in searxng::wrap_detail(&format!("test search: {sample}")) {
                    y = draw_wrapped(f, 4, y, width, &line, dim_style());
                }
                draw(f, 4, y + 1, "saved when you finish the wizard", dim_style());
                draw_footer(f, &[("⏎", "continue"), ("s", "skip web search")], 0);
            }
            SetupPhase::Failed { message, dir } => {
                draw(f, 2, 3, "✗ SearXNG could not be installed", error_style());
                let mut y: u16 = 5;
                for line in searxng::wrap_detail(message) {
                    y = draw_wrapped(f, 2, y, width, &line, error_style());
                }
                draw_truncated(
                    f,
                    2,
                    y + 1,
                    &format!("install dir: {dir} — the log is searxng.log next to it"),
                    dim_style(),
                );
                // Three explicit ways out (task 049), always visible.
                action_row(f, y + 3, "Retry the install", true);
                action_row(f, y + 4, "Connect to an instance I run      (c)", false);
                action_row(f, y + 5, "Continue without web search       (s)", false);
                draw_footer(
                    f,
                    &[
                        ("⏎", "retry"),
                        ("c", "connect instead"),
                        ("s", "no web search"),
                        ("Esc", "back"),
                    ],
                    0,
                );
            }
        }
    }

    /// The private install's commands (the consent screen shows them).
    fn install_preview(&self) -> Vec<String> {
        let Some(paths) = crate::sidecar::searxng::SearxngPaths::default_dirs() else {
            return Vec::new();
        };
        let uv = crate::sidecar::uv::uv_binary(&paths.uv_dir);
        crate::sidecar::searxng::install_steps(&uv, &paths.install_root)
            .iter()
            .map(|step| step.display())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::config::Config;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn shared_searxng(on: bool) -> WizardShared {
        let mut config = Config::default();
        config.tools.searxng.enabled = on;
        WizardShared::from_prefill(&config, true)
    }

    /// A fake install thread: never touches the network.
    fn fake_install(_sidecar: SearxngSidecar, _progress: Arc<Mutex<SetupProgress>>) {}

    fn mode_setup(found: Option<(String, String)>) -> SearxngSetup {
        SearxngSetup::with_paths(
            SetupPhase::Mode {
                found,
                warning: None,
                focus: 0,
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        )
    }

    /// The text of row `y` of a freshly rendered Tools screen.
    fn rendered_row(
        screen: &Tools,
        shared: &WizardShared,
        install: Option<&InstallState>,
        y: u16,
    ) -> String {
        let backend = ratatui::backend::TestBackend::new(90, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|f| screen.render(f, shared, install))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let width = 90usize;
        buffer
            .content()
            .iter()
            .skip(usize::from(y) * width)
            .take(width)
            .map(|cell| cell.symbol().to_owned())
            .collect::<String>()
            .trim()
            .to_owned()
    }

    /// The whole rendered screen as text.
    fn rendered_text(screen: &Tools, shared: &WizardShared) -> String {
        let backend = ratatui::backend::TestBackend::new(90, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|f| screen.render(f, shared, None))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol().to_owned())
            .collect()
    }

    #[test]
    fn enter_never_toggles_the_web_search_row() {
        // Task 044: the row is informational and Enter never flips it on the
        // spot — the old behaviour toggled the tool, which is how a user could
        // press Enter forever without leaving the screen. Since task 053 it
        // *opens the setup* instead of skipping the step (the same as the
        // action row below it), and still never changes the value.
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::setup_info_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_some(), "the setup opens");
        assert!(!shared.config.tools.searxng.enabled, "and nothing toggles");

        // The Open Terminal row and the continue action still advance.
        let mut screen = Tools::new();
        screen.focus = 0;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
        let mut screen = Tools::new();
        assert_eq!(screen.focus, Tools::continue_row());
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn left_right_does_not_change_web_search() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = 1;
        assert_eq!(
            screen.handle_key(press(KeyCode::Left), &mut shared),
            Flow::Stay
        );
        assert!(!shared.config.tools.searxng.enabled);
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
    fn web_search_row_shows_the_mode() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        assert!(rendered_row(&screen, &shared, None, 5).contains("off"));

        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        config.tools.searxng.managed = true;
        let shared = WizardShared::from_prefill(&config, true);
        assert!(rendered_row(&screen, &shared, None, 5).contains("on"));
        assert!(rendered_row(&screen, &shared, None, 6).contains("Basher's own instance"));

        config.tools.searxng.managed = false;
        config.tools.searxng.base_url = Some("http://box:8080".to_owned());
        let shared = WizardShared::from_prefill(&config, true);
        assert!(rendered_row(&screen, &shared, None, 6).contains("http://box:8080"));
    }

    #[test]
    fn the_page_fetching_row_is_reachable_and_shows_its_state() {
        // The owner could not move the cursor onto this row: it was drawn with
        // the focus marker hard-coded off. It is also information, never a
        // toggle — so it must not be drawn with an arrow affordance.
        let mut screen = Tools::new();
        let shared = shared_searxng(false);
        screen.focus = Tools::fetch_info_row();
        let row = rendered_row(&screen, &shared, None, 10);
        assert!(row.starts_with(">"), "row was: {row}");
        assert!(row.contains("Page fetching"), "row was: {row}");
        assert!(row.contains("off"), "row was: {row}");
        assert!(!row.contains('‹'), "no arrow affordance: {row}");
        // Out of focus, the marker is gone but the row is still shown.
        let mut other = Tools::new();
        other.focus = Tools::continue_row();
        let row = rendered_row(&other, &shared, None, 10);
        assert!(
            row.trim_start().starts_with("Page fetching"),
            "row was: {row}"
        );
    }

    #[test]
    fn the_arrow_keys_walk_every_row_including_both_tool_rows() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        let mut seen = vec![screen.focus];
        for _ in 0..Tools::row_count() {
            screen.handle_key(press(KeyCode::Up), &mut shared);
            seen.push(screen.focus);
        }
        for row in [
            0,
            Tools::setup_info_row(),
            Tools::setup_row(),
            Tools::fetch_info_row(),
            Tools::fetch_row(),
            Tools::continue_row(),
        ] {
            assert!(seen.contains(&row), "row {row} was never focused: {seen:?}");
        }
    }

    #[test]
    fn enter_on_a_tool_state_row_opens_its_setup() {
        // Enter on "Page fetching: off" must open the page-fetching setup, not
        // silently advance the step (the owner's second symptom).
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::fetch_info_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.fetch_setup.is_some(), "the fetch setup must open");

        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::setup_info_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_some(), "the web-search setup must open");
    }

    #[test]
    fn setup_row_is_always_rendered() {
        for on in [false, true] {
            let screen = Tools::new();
            let shared = shared_searxng(on);
            let row = rendered_row(&screen, &shared, None, 8);
            assert!(row.contains("Set up web search…"), "row was: {row}");
        }
    }

    #[test]
    fn enter_on_setup_row_starts_detection() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::setup_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(matches!(
            screen.setup.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Detecting)
        ));
        assert!(
            screen.setup_in_flight(),
            "the detection thread is in flight"
        );
    }

    #[test]
    fn mode_screen_lists_every_option_and_the_skip() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        let found = (
            "http://localhost:8888".to_owned(),
            "hit — http://x".to_owned(),
        );
        screen.setup = Some(mode_setup(Some(found)));
        let shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(
            text.contains("Where should web search come from?"),
            "{text}"
        );
        assert!(text.contains("Use the running instance at http://localhost:8888"));
        assert!(text.contains("Connect to an instance…"));
        assert!(text.contains("Let Basher install and run its own SearXNG"));
        assert!(text.contains("Turn web search off"));
        // The footer documents the skip.
        assert!(text.contains("skip web search"), "{text}");
    }

    #[test]
    fn mode_screen_without_a_found_instance_skips_that_option() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(mode_setup(None));
        let shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(!text.contains("Use the running instance"));
        assert!(text.contains("Connect to an instance…"));
    }

    #[test]
    fn mode_options_walk_with_the_arrows_and_enter_runs_them() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(mode_setup(None));
        let mut shared = shared_searxng(false);
        // Walk down to Off (index 2 when nothing was found) and activate.
        screen.handle_key(press(KeyCode::Down), &mut shared);
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none(), "Off closes the sub-flow");
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn connect_screen_shows_the_fields_and_the_test_line() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: "http://localhost".to_owned(),
                port: "8888".to_owned(),
                focus: ConnectField::Address,
                test: None,
                testing: false,
            },
            None,
            false,
        ));
        let shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(text.contains("Connect to a SearXNG instance"), "{text}");
        assert!(text.contains("Address"), "{text}");
        assert!(text.contains("Port"), "{text}");
        assert!(text.contains("URL: http://localhost:8888"), "{text}");
        assert!(text.contains("not tested yet"), "{text}");
        assert!(text.contains("Ctrl+T"), "{text}");
    }

    #[test]
    fn connect_screen_types_and_tests() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: "http://localhost".to_owned(),
                port: String::new(),
                focus: ConnectField::Port,
                test: None,
                testing: false,
            },
            None,
            false,
        ));
        let mut shared = shared_searxng(false);
        // Digits type into the port field...
        for c in "8888".chars() {
            screen.handle_key(press(KeyCode::Char(c)), &mut shared);
        }
        match screen.setup.as_ref().map(|s| &s.phase) {
            Some(SetupPhase::Connect { port, .. }) => assert_eq!(port, "8888"),
            other => panic!("expected Connect, got {other:?}"),
        }
        // ...and letters do not (a bad port can never be typed).
        screen.handle_key(press(KeyCode::Char('x')), &mut shared);
        match screen.setup.as_ref().map(|s| &s.phase) {
            Some(SetupPhase::Connect { port, .. }) => assert_eq!(port, "8888"),
            other => panic!("expected Connect, got {other:?}"),
        }
        // Ctrl+T starts the test (and marks the phase in flight).
        screen.handle_key(ctrl('t'), &mut shared);
        assert!(screen.setup_in_flight());
    }

    #[test]
    fn connect_enter_without_a_passing_test_continues_without_web_search() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: "http://localhost".to_owned(),
                port: "8888".to_owned(),
                focus: ConnectField::Address,
                test: None,
                testing: false,
            },
            None,
            false,
        ));
        let mut shared = shared_searxng(true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none(), "the sub-flow closed");
        assert!(!shared.config.tools.searxng.enabled, "web search is off");
    }

    #[test]
    fn consent_screen_shows_the_install_plan_and_starts_it() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Consent {
                dir: "/tmp/searxng".to_owned(),
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        ));
        let mut shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(text.contains("Install Basher's private SearXNG"), "{text}");
        assert!(
            !text.contains("no docker") && !text.contains("no root"),
            "the consent must not advertise what it does not need: {text}"
        );
        assert!(text.contains("Install and continue"), "{text}");
        assert!(text.contains("Continue without web search"), "{text}");
        assert!(text.contains("install dir: /tmp/searxng"), "{text}");
        assert!(text.contains("starts and stops with Basher"), "{text}");
        assert!(text.contains("$ "), "the commands are shown: {text}");

        // Enter consents: the phase becomes Installing and the (fake) thread
        // never runs anything.
        screen.handle_key(press(KeyCode::Enter), &mut shared);
        assert!(matches!(
            screen.setup.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Installing { .. })
        ));
        assert!(
            !shared.config.tools.searxng.enabled,
            "consent alone wires nothing"
        );
    }

    #[test]
    fn installing_screen_shows_the_stage_and_offers_the_skip() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: "installing dependencies…".to_owned(),
            stage: Some(SearxngStage::Dependencies),
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Installing {
                stage: Some(SearxngStage::Dependencies),
                detail: "installing dependencies…".to_owned(),
            },
            None,
            false,
        );
        setup.progress = Some(progress);
        screen.setup = Some(setup);
        let mut shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(text.contains("Installing SearXNG…"), "{text}");
        assert!(text.contains("installing dependencies"), "{text}");
        assert!(text.contains("skip web search"), "{text}");
        // `s` skips.
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('s')), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none());
    }

    #[test]
    fn success_screen_reports_the_instance() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Success {
                base_url: "http://127.0.0.1:41315".to_owned(),
                managed: true,
                sample: "hit — http://x".to_owned(),
            },
            None,
            false,
        ));
        let shared = shared_searxng(true);
        let text = rendered_text(&screen, &shared);
        assert!(
            text.contains("Basher's private SearXNG is running"),
            "{text}"
        );
        assert!(text.contains("http://127.0.0.1:41315"), "{text}");
        assert!(text.contains("hit — http://x"), "{text}");
    }

    #[test]
    fn failed_screen_offers_retry_connect_and_skip() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Failed {
                message: "dependencies failed (exit 1)".to_owned(),
                dir: "/tmp/searxng".to_owned(),
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        ));
        let mut shared = shared_searxng(false);
        let text = rendered_text(&screen, &shared);
        assert!(text.contains("could not be installed"), "{text}");
        assert!(text.contains("dependencies failed"), "{text}");
        assert!(text.contains("retry"), "{text}");
        assert!(text.contains("connect instead"), "{text}");

        // `c` goes to the connect screen (found is irrelevant there).
        screen.handle_key(press(KeyCode::Char('c')), &mut shared);
        assert!(matches!(
            screen.setup.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Connect { .. })
        ));
    }

    #[test]
    fn every_non_connect_phase_offers_the_skip() {
        let phases = vec![
            SetupPhase::Detecting,
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            SetupPhase::Success {
                base_url: "http://x".to_owned(),
                managed: false,
                sample: String::new(),
            },
            SetupPhase::Failed {
                message: "boom".to_owned(),
                dir: "/tmp/x".to_owned(),
            },
        ];
        for phase in phases {
            let mut screen = Tools::new();
            screen.install_fn = fake_install;
            let label = format!("{phase:?}");
            screen.setup = Some(SearxngSetup::with_paths(phase, None, false));
            let mut shared = shared_searxng(true);
            let text = rendered_text(&screen, &shared);
            // Every phase names the way out on screen — either as an
            // action row ("Continue without web search") or in the hint
            // line ("s — skip web search").
            assert!(
                text.contains("without web search") || text.contains("skip web search"),
                "phase {label} must offer the skip:\n{text}"
            );
            assert_eq!(
                screen.handle_key(press(KeyCode::Char('s')), &mut shared),
                Flow::Stay,
                "phase {label}"
            );
            assert!(screen.setup.is_none(), "phase {label} must close on skip");
            assert!(!shared.config.tools.searxng.enabled, "phase {label}");
        }
    }

    #[test]
    fn esc_closes_the_sub_flow_from_the_mode_screen() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(mode_setup(None));
        let mut shared = shared_searxng(false);
        screen.handle_key(press(KeyCode::Esc), &mut shared);
        assert!(screen.setup.is_none());
        assert_eq!(screen.focus, Tools::setup_row());
    }

    #[test]
    fn install_preview_uses_the_shared_uv_and_no_docker() {
        let screen = Tools::new();
        let lines = screen.install_preview();
        // A home directory exists in the test environment; if it does not,
        // the preview is legitimately empty.
        if !lines.is_empty() {
            let joined = lines.join("\n");
            assert!(!joined.contains("docker"), "{joined}");
            assert!(!joined.contains("git "), "{joined}");
            assert!(joined.contains("venv"), "{joined}");
        }
    }
}
