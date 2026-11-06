//! The Tools screen: Open Terminal (required, always on), the SearXNG
//! toggle with its base URL, and the guided SearXNG setup action (task 015).
//!
//! On first entry the screen starts a background sidecar install (for LLM
//! setups) and renders its live progress on the Open Terminal row. The
//! install is non-blocking and non-fatal: a failure never prevents
//! finishing the wizard — a later agent turn retries and surfaces the
//! error in the transcript.
//!
//! The SearXNG setup is a sub-flow on this screen: "Set up SearXNG…" probes
//! for running instances (config value, then `localhost:8080` and
//! `localhost:8888`, in parallel), reports a status per candidate — up
//! (with its test search), JSON-blocked (with the exact 403 fix and a
//! re-test action), or unreachable — and offers to reuse a usable one
//! (task 026). When none is found it shows the exact install commands for a
//! docker-compose or `uv`-venv install and runs them only after explicit
//! consent (Enter). Accepting a typed Base URL (Enter on the URL row)
//! probes it first, so a bad URL never silently "saves ok". Success wires
//! `tools.searxng` in the draft config (saved when the wizard finishes);
//! every failure path shows a message and leaves the config untouched.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use ratatui::Frame;

use crate::setup::searxng::{self, InstallChoice, ProbeOutcome, SetupProgress};
use crate::sidecar::SidecarStage;
use crate::theme;

use super::{
    dim_style, draw, error_style, field_row, focused_style, plain_style, Flow, WizardShared,
};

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

/// A phase of the guided SearXNG setup sub-flow (task 015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupPhase {
    /// Probing for a running instance in a background thread.
    Detecting,
    /// The probe results are in: one status row per candidate (task 026) —
    /// Up (with its test-search sample), JSON-blocked (with the exact fix
    /// and a re-test action), or unreachable. Enter reuses the focused
    /// Up candidate; on a non-Up candidate it re-tests that candidate.
    Found {
        /// The per-candidate probe status, in candidate order.
        results: Vec<(String, ProbeOutcome)>,
        /// The focused candidate row.
        focus: usize,
        /// The candidate being re-probed (live row update); `None` = idle.
        retesting: Option<usize>,
        docker_ok: bool,
        uv_ok: bool,
    },
    /// No instance: the install paths and their exact commands are shown;
    /// running them requires consent (Enter).
    Choosing {
        choice: InstallChoice,
        docker_ok: bool,
        uv_ok: bool,
        dir: String,
    },
    /// The consented install runs in a background thread.
    Running { choice: InstallChoice },
    /// Success: the draft config is wired and the test search is shown.
    Success { base_url: String, sample: String },
    /// Failure: a clear message; the config was not touched.
    Failed { message: String },
}

/// The guided SearXNG setup sub-flow (open when the user picks
/// "Set up SearXNG…"); `progress` is shared with the background thread.
#[derive(Debug, Clone)]
pub struct SearxngSetup {
    /// The current phase.
    pub phase: SetupPhase,
    /// The background thread's progress state.
    pub progress: Option<Arc<Mutex<SetupProgress>>>,
}

/// What a setup-screen key does (decided under a single borrow, applied
/// after — the decision and the state update cannot hold both).
enum SetupKeyAction {
    /// Nothing changes.
    None,
    /// Close the sub-flow and return to the plain Tools rows.
    Close,
    /// Consent given: spawn the install thread for this path and directory.
    StartInstall(InstallChoice, PathBuf),
    /// Re-test one candidate: spawn a single-candidate probe thread.
    Retest(usize, String),
}

/// The decided effect of a setup-screen key, read out of the phase under a
/// shared borrow and applied under a mutable borrow (the two borrows never
/// overlap).
#[derive(Debug, Clone, PartialEq, Eq)]
enum SetupDecision {
    /// Close the sub-flow (Enter on a terminal phase).
    Close,
    /// Switch the install path (←/→ while both are available).
    Toggle,
    /// Move the candidate-row focus (↑/↓ on the Found phase).
    MoveFocus { delta: isize },
    /// Reuse the found instance: wire the draft config, show success.
    Reuse { base_url: String, sample: String },
    /// Re-test one candidate (Enter on a non-Up row, or `r`).
    Retest { index: usize, url: String },
    /// Decline reuse: offer a fresh install instead.
    DeclineReuse { docker_ok: bool, uv_ok: bool },
    /// Consent to install the chosen path in the shown directory.
    Consent { choice: InstallChoice, dir: String },
}

/// The Tools screen: one focus position over the tool rows
/// (0 = Open Terminal, 1 = SearXNG toggle, 2 = SearXNG base URL when on,
/// last = "Set up SearXNG…").
#[derive(Debug, Clone)]
pub struct Tools {
    focus: usize,
    /// The open setup sub-flow (`None` = the plain rows).
    setup: Option<SearxngSetup>,
    /// The install-thread spawner (a function pointer so tests substitute a
    /// fake that never shells out).
    install_fn: fn(InstallChoice, PathBuf, Arc<Mutex<SetupProgress>>),
}

impl Tools {
    /// A new screen focused on the SearXNG toggle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            focus: 1,
            setup: None,
            install_fn: spawn_setup_install,
        }
    }

    /// The number of enabled rows (the URL row only when SearXNG is on; the
    /// setup action row is always present).
    fn row_count(searxng_on: bool) -> usize {
        if searxng_on {
            4
        } else {
            3
        }
    }

    /// The focus index of the "Set up SearXNG…" action row (always last).
    fn setup_row(searxng_on: bool) -> usize {
        Self::row_count(searxng_on) - 1
    }

    /// Translate a key press into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        // While the setup sub-flow is open, it owns the keyboard.
        if self.setup.is_some() {
            return self.handle_setup_key(key, shared);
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
            // Enter toggles on the toggle row, probes on the URL row
            // (task 026: a typed URL is validated before it is accepted),
            // starts the setup on the setup row, and advances anywhere else.
            KeyCode::Enter => {
                if self.focus == 1 {
                    searxng.enabled = !searxng.enabled;
                    if !searxng.enabled && self.focus == 2 {
                        self.focus = 1;
                    }
                    Flow::Stay
                } else if on && self.focus == 2 {
                    self.start_url_probe(shared);
                    Flow::Stay
                } else if self.focus == Self::setup_row(on) {
                    self.start_setup(shared);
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
            // The URL row (index 2) exists only when SearXNG is on; when it
            // is off, index 2 is the setup row.
            KeyCode::Char(c) if on && self.focus == 2 => {
                searxng
                    .base_url
                    .get_or_insert_with(|| DEFAULT_SEARXNG.to_owned())
                    .push(c);
                Flow::Stay
            }
            KeyCode::Backspace if on && self.focus == 2 => {
                if let Some(url) = &mut searxng.base_url {
                    url.pop();
                }
                Flow::Stay
            }
            _ => Flow::Stay,
        }
    }

    // --- SearXNG guided setup (task 015) ---

    /// Start the setup sub-flow: probe for a running instance in a
    /// background thread (config value first, then `localhost:8080` and
    /// `localhost:8888`).
    fn start_setup(&mut self, shared: &WizardShared) {
        self.start_setup_with(searxng::candidates(&shared.config));
    }

    /// Start the sub-flow probing exactly these candidates (the Base URL row
    /// probe, task 026: a manually typed URL is probed before it is
    /// accepted, so a bad URL never silently "saves ok").
    fn start_setup_with(&mut self, candidates: Vec<String>) {
        let progress = Arc::new(Mutex::new(SetupProgress::default()));
        spawn_detection(candidates, progress.clone());
        self.setup = Some(SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        });
    }

    /// Accepting the Base URL row (Enter) probes the typed URL first
    /// (task 026): the sub-flow shows its status (up / JSON-blocked with
    /// the fix / unreachable) instead of silently accepting it. Esc closes
    /// the sub-flow; the typed URL stays in the draft, unvalidated.
    fn start_url_probe(&mut self, shared: &WizardShared) {
        let url = shared
            .config
            .tools
            .searxng
            .base_url
            .clone()
            .unwrap_or_else(|| DEFAULT_SEARXNG.to_owned());
        self.start_setup_with(vec![searxng::normalize(&url)]);
    }

    /// Close the sub-flow (Esc / Enter on the terminal phases): focus lands
    /// back on the setup action row.
    fn close_setup_with(&mut self, shared: &WizardShared) {
        self.setup = None;
        self.focus = Self::setup_row(shared.config.tools.searxng.enabled);
    }

    fn handle_setup_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        if key.code == KeyCode::Esc {
            self.close_setup_with(shared);
            return Flow::Stay;
        }
        match self.setup_action(key, shared) {
            SetupKeyAction::None => {}
            SetupKeyAction::Close => self.close_setup_with(shared),
            SetupKeyAction::StartInstall(choice, dir) => {
                let progress = self
                    .setup
                    .as_ref()
                    .and_then(|setup| setup.progress.clone())
                    .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
                (self.install_fn)(choice, dir, progress.clone());
                if let Some(setup) = self.setup.as_mut() {
                    // The tick reads the thread's report through this handle.
                    setup.progress = Some(progress);
                    setup.phase = SetupPhase::Running { choice };
                }
            }
            SetupKeyAction::Retest(index, url) => {
                let progress = self
                    .setup
                    .as_ref()
                    .and_then(|setup| setup.progress.clone())
                    .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
                spawn_retest(url, progress.clone());
                if let Some(setup) = self.setup.as_mut() {
                    // The tick applies the re-test result to the row.
                    setup.progress = Some(progress);
                    if let SetupPhase::Found { retesting, .. } = &mut setup.phase {
                        *retesting = Some(index);
                    }
                }
            }
        }
        Flow::Stay
    }

    /// Decide what a setup-screen key does. The phase is read under a shared
    /// borrow first; the resulting decision is applied under a mutable borrow
    /// second — the two borrows never overlap.
    fn setup_action(&mut self, key: KeyEvent, shared: &mut WizardShared) -> SetupKeyAction {
        let Some(setup) = self.setup.as_mut() else {
            return SetupKeyAction::None;
        };
        let decision = match &setup.phase {
            SetupPhase::Detecting | SetupPhase::Running { .. } => None,
            SetupPhase::Found {
                results,
                focus,
                docker_ok,
                uv_ok,
                ..
            } => {
                let count = results.len().max(1);
                let (url, outcome) = results.get(focus.rem_euclid(count)).cloned().unwrap_or((
                    String::new(),
                    ProbeOutcome::Down {
                        reason: "no candidate at this position".to_owned(),
                    },
                ));
                match key.code {
                    KeyCode::Up if count > 1 => Some(SetupDecision::MoveFocus { delta: -1 }),
                    KeyCode::Down if count > 1 => Some(SetupDecision::MoveFocus { delta: 1 }),
                    // Enter reuses the focused instance when it is up; on a
                    // JSON-blocked/unreachable candidate it re-tests it.
                    KeyCode::Enter => match outcome {
                        ProbeOutcome::Up { sample } => Some(SetupDecision::Reuse {
                            base_url: url,
                            sample,
                        }),
                        _ => Some(SetupDecision::Retest { index: *focus, url }),
                    },
                    // Explicit re-test of the focused candidate.
                    KeyCode::Char('r') | KeyCode::Char('R') => {
                        Some(SetupDecision::Retest { index: *focus, url })
                    }
                    // Decline reuse: offer a fresh install instead.
                    KeyCode::Char('n') | KeyCode::Char('N') => Some(SetupDecision::DeclineReuse {
                        docker_ok: *docker_ok,
                        uv_ok: *uv_ok,
                    }),
                    _ => None,
                }
            }
            SetupPhase::Choosing {
                choice,
                docker_ok,
                uv_ok,
                dir,
            } => match key.code {
                KeyCode::Left | KeyCode::Right if *docker_ok && *uv_ok => {
                    Some(SetupDecision::Toggle)
                }
                // Consent: the exact commands shown above are what runs.
                KeyCode::Enter => Some(SetupDecision::Consent {
                    choice: *choice,
                    dir: dir.clone(),
                }),
                _ => None,
            },
            SetupPhase::Success { .. } | SetupPhase::Failed { .. } => {
                (key.code == KeyCode::Enter).then_some(SetupDecision::Close)
            }
        };
        match decision {
            None => SetupKeyAction::None,
            Some(SetupDecision::Close) => SetupKeyAction::Close,
            Some(SetupDecision::Toggle) => {
                if let SetupPhase::Choosing { choice, .. } = &mut setup.phase {
                    *choice = choice.toggle();
                }
                SetupKeyAction::None
            }
            Some(SetupDecision::MoveFocus { delta }) => {
                if let SetupPhase::Found { results, focus, .. } = &mut setup.phase {
                    *focus = (*focus as isize + delta).rem_euclid(results.len() as isize) as usize;
                }
                SetupKeyAction::None
            }
            Some(SetupDecision::Retest { index, url }) => SetupKeyAction::Retest(index, url),
            Some(SetupDecision::Reuse { base_url, sample }) => {
                // Reuse wires the draft config (the install-success path in
                // [`Self::tick`] is the other one that does).
                searxng::wire_config(&mut shared.config, &base_url);
                setup.phase = SetupPhase::Success { base_url, sample };
                SetupKeyAction::None
            }
            Some(SetupDecision::DeclineReuse { docker_ok, uv_ok }) => {
                to_choosing(setup, docker_ok, uv_ok);
                SetupKeyAction::None
            }
            Some(SetupDecision::Consent { choice, dir }) => {
                SetupKeyAction::StartInstall(choice, PathBuf::from(dir.as_str()))
            }
        }
    }

    /// Apply the background threads' reports between frames (called by the
    /// wizard loop every iteration; a no-op while no thread runs).
    pub fn tick(&mut self, shared: &mut WizardShared) {
        let Some(setup) = self.setup.as_mut() else {
            return;
        };
        let Some(progress) = setup.progress.as_ref() else {
            return;
        };
        let report = match progress.lock() {
            Ok(state) => state.clone(),
            Err(_) => return,
        };
        // A finished re-test updates its candidate row live (task 026) and
        // is consumed so the next re-test starts clean.
        if let Some((url, outcome)) = report.retest {
            if let SetupPhase::Found {
                results, retesting, ..
            } = &mut setup.phase
            {
                if let Some(pos) = results.iter().position(|(u, _)| *u == url) {
                    results[pos] = (url, outcome);
                    *retesting = None;
                }
            }
            if let Ok(mut state) = progress.lock() {
                state.retest = None;
            }
        }
        if !report.done {
            return;
        }
        match &setup.phase {
            SetupPhase::Detecting => {
                // Per-candidate results (task 026); `found` is the fallback
                // for reports without per-candidate data.
                let results = if report.results.is_empty() {
                    report
                        .found
                        .as_ref()
                        .map(|(url, sample)| {
                            vec![(
                                url.clone(),
                                ProbeOutcome::Up {
                                    sample: sample.clone(),
                                },
                            )]
                        })
                        .unwrap_or_default()
                } else {
                    report.results.clone()
                };
                if results.is_empty() {
                    to_choosing(setup, report.docker_ok, report.uv_ok);
                } else {
                    let focus = results
                        .iter()
                        .position(|(_, outcome)| outcome.is_up())
                        .unwrap_or(0);
                    setup.phase = SetupPhase::Found {
                        results,
                        focus,
                        retesting: None,
                        docker_ok: report.docker_ok,
                        uv_ok: report.uv_ok,
                    };
                }
            }
            SetupPhase::Running { .. } => {
                if let Some((url, sample)) = report.found {
                    // Success is the ONLY path that touches the config.
                    searxng::wire_config(&mut shared.config, &url);
                    setup.phase = SetupPhase::Success {
                        base_url: url,
                        sample,
                    };
                } else {
                    setup.phase = SetupPhase::Failed {
                        message: report.error.unwrap_or_else(|| {
                            "SearXNG setup failed (no reason reported)".to_owned()
                        }),
                    };
                }
            }
            _ => {}
        }
    }

    /// Whether the sub-flow is waiting on a background thread (the wizard
    /// loop uses this to repaint at the install cadence). Covers the
    /// detection/install threads and a single-candidate re-test in flight.
    #[must_use]
    pub fn setup_in_flight(&self) -> bool {
        match &self.setup {
            Some(setup) => match &setup.phase {
                SetupPhase::Detecting | SetupPhase::Running { .. } => setup
                    .progress
                    .as_ref()
                    .is_some_and(|progress| progress.lock().is_ok_and(|state| !state.done)),
                SetupPhase::Found { retesting, .. } => {
                    retesting.is_some()
                        && setup.progress.as_ref().is_some_and(|progress| {
                            progress.lock().is_ok_and(|state| state.retest.is_none())
                        })
                }
                _ => false,
            },
            None => false,
        }
    }

    fn move_focus(&mut self, delta: isize, searxng_on: bool) {
        let count = Self::row_count(searxng_on) as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(count) as usize;
    }

    /// Paint the screen: the required Open Terminal row (with the live
    /// sidecar install progress, when one is tracked), the SearXNG toggle
    /// and URL, the "Set up SearXNG…" action, the curl hint, and the action
    /// hints. While the setup sub-flow is open, it renders instead of the
    /// rows.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared, install: Option<&InstallState>) {
        let area = f.area();
        let title = Style::default().fg(theme::ANSI[15]).bold();
        draw(f, 2, 0, "Tools", title);

        if let Some(setup) = &self.setup {
            self.render_setup(f, setup);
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

        // The guided setup action (always the last row).
        let on = shared.config.tools.searxng.enabled;
        field_row(
            f,
            7,
            "Set up SearXNG…",
            "detect or install a search instance",
            self.focus == Self::setup_row(on),
        );

        draw(
            f,
            4,
            9,
            "web fetch is covered by plain curl for now (no separate tool in v1)",
            dim_style(),
        );

        let bottom = area.height.saturating_sub(2);
        draw(f, 2, bottom, "Enter — Continue · Esc — Back", dim_style());
    }

    /// Paint the open setup sub-flow (replaces the plain rows).
    fn render_setup(&self, f: &mut Frame, setup: &SearxngSetup) {
        let area = f.area();
        let bottom = area.height.saturating_sub(2);
        let detail = setup
            .progress
            .as_ref()
            .and_then(|progress| progress.lock().ok())
            .map(|state| state.detail.clone())
            .unwrap_or_default();

        match &setup.phase {
            SetupPhase::Detecting => {
                draw(
                    f,
                    2,
                    4,
                    &format!("{} checking for a running SearXNG…", spinner_frame()),
                    plain_style(),
                );
                if !detail.is_empty() {
                    draw(f, 4, 5, &detail, dim_style());
                }
                draw(f, 2, bottom, "Esc — cancel", dim_style());
            }
            SetupPhase::Found {
                results,
                focus,
                retesting,
                ..
            } => {
                draw(f, 2, 4, "SearXNG candidates:", plain_style());
                let mut y: u16 = 5;
                for (i, (url, outcome)) in results.iter().enumerate() {
                    let marker = if i == *focus { ">" } else { " " };
                    let (status, detail, style) = match outcome {
                        ProbeOutcome::Up { sample } => (
                            format!("{marker} ✓ {url} — up"),
                            format!("test search: {sample}"),
                            Style::default().fg(theme::ANSI[2]),
                        ),
                        ProbeOutcome::JsonBlocked { fix } => (
                            format!("{marker} ⚠ {url} — JSON API blocked (403)"),
                            // `fix` already reads as the fix ("SearXNG refused
                            // the JSON API (403). Fix: set `search.formats: …`")
                            fix.clone(),
                            Style::default().fg(theme::ANSI[3]),
                        ),
                        ProbeOutcome::Down { reason } => (
                            format!("{marker} ✗ {url} — unreachable"),
                            format!("detail: {reason}"),
                            error_style(),
                        ),
                    };
                    let retesting_this = retesting.is_some_and(|idx| idx == i);
                    let (status, detail) = if retesting_this {
                        (
                            status.replace("✓", "⟳").replace("⚠", "⟳").replace("✗", "⟳"),
                            "re-testing…".to_owned(),
                        )
                    } else {
                        (status, detail)
                    };
                    draw(f, 2, y, &status, style);
                    y += 1;
                    for line in wrap_detail(&detail) {
                        if y < bottom.saturating_sub(1) {
                            draw(f, 4, y, &line, dim_style());
                            y += 1;
                        }
                    }
                }
                draw(
                    f,
                    2,
                    bottom,
                    "↑/↓ — select · Enter — reuse / re-test · r — re-test · n — install a new one · Esc — cancel",
                    dim_style(),
                );
            }
            SetupPhase::Choosing {
                choice,
                docker_ok,
                uv_ok,
                dir,
            } => {
                draw(
                    f,
                    2,
                    4,
                    "No running SearXNG found — install one:",
                    plain_style(),
                );
                let docker_label = match *choice {
                    InstallChoice::Docker => "> docker compose",
                    InstallChoice::Venv => "  docker compose",
                };
                let venv_label = match *choice {
                    InstallChoice::Docker => "  uv venv",
                    InstallChoice::Venv => "> uv venv",
                };
                if *docker_ok {
                    draw(
                        f,
                        4,
                        5,
                        docker_label,
                        if *choice == InstallChoice::Docker {
                            focused_style()
                        } else {
                            plain_style()
                        },
                    );
                }
                if *uv_ok {
                    draw(
                        f,
                        4,
                        6,
                        venv_label,
                        if *choice == InstallChoice::Venv {
                            focused_style()
                        } else {
                            plain_style()
                        },
                    );
                }
                draw(f, 4, 7, &format!("install dir: {dir}"), dim_style());
                // The exact commands, shown BEFORE anything runs (pure — no
                // filesystem access in a render path).
                let commands = searxng::install_commands(*choice, &PathBuf::from(dir.as_str()));
                for (i, command) in commands.iter().enumerate().take(4) {
                    draw(f, 4, 8 + i as u16, &format!("$ {command}"), dim_style());
                }
                draw(
                    f,
                    2,
                    bottom,
                    "←/→ — choose path · Enter — run these commands · Esc — cancel",
                    dim_style(),
                );
            }
            SetupPhase::Running { choice } => {
                draw(
                    f,
                    2,
                    4,
                    &format!("Installing SearXNG ({})…", choice.label()),
                    plain_style(),
                );
                if !detail.is_empty() {
                    draw(
                        f,
                        4,
                        5,
                        &format!("{} {detail}", spinner_frame()),
                        dim_style(),
                    );
                }
                draw(
                    f,
                    2,
                    bottom,
                    "Esc — cancel (the thread keeps running in the background)",
                    dim_style(),
                );
            }
            SetupPhase::Success { base_url, sample } => {
                draw(
                    f,
                    2,
                    4,
                    &format!("✓ SearXNG ready at {base_url}"),
                    Style::default().fg(theme::ANSI[2]),
                );
                draw(f, 4, 5, &format!("test search: {sample}"), dim_style());
                draw(
                    f,
                    4,
                    6,
                    "web search is enabled — the config is saved when you finish the wizard",
                    dim_style(),
                );
                draw(f, 2, bottom, "Enter — back to Tools", dim_style());
            }
            SetupPhase::Failed { message } => {
                draw(f, 2, 4, "✗ SearXNG setup failed", error_style());
                for (i, line) in message.lines().take(3).enumerate() {
                    let line: String = line.chars().take(76).collect();
                    draw(f, 4, 5 + i as u16, &line, error_style());
                }
                draw(f, 4, 8, "Your config was not changed.", dim_style());
                draw(
                    f,
                    2,
                    bottom,
                    "Enter — back to Tools · Esc — back to Tools",
                    dim_style(),
                );
            }
        }
    }
}

/// Wrap a Found-phase detail line at 76 characters (the drawable width at
/// x=4 on an 80-column terminal) into at most two lines, so the full 403
/// fix text stays visible instead of being clipped (task 026).
fn wrap_detail(text: &str) -> Vec<String> {
    const WIDTH: usize = 76;
    if text.len() <= WIDTH {
        return vec![text.to_owned()];
    }
    let first: String = text.chars().take(WIDTH).collect();
    let rest: String = text.chars().skip(WIDTH).collect();
    let second: String = rest.chars().take(WIDTH).collect();
    vec![first, second]
}

/// Spawn the detection thread: probe all candidates in parallel (task 026)
/// and report the per-candidate results plus the available install paths
/// (`docker`/`uv`). The thread never touches the terminal or stdout.
fn spawn_detection(candidates: Vec<String>, progress: Arc<Mutex<SetupProgress>>) {
    std::thread::spawn(move || {
        if let Ok(mut current) = progress.lock() {
            current.detail = format!("probing {}…", candidates.join(", "));
        }
        let results = searxng::probe_all(&candidates);
        let found = results.iter().find_map(|(url, outcome)| match outcome {
            ProbeOutcome::Up { sample } => Some((url.clone(), sample.clone())),
            _ => None,
        });
        if let Ok(mut current) = progress.lock() {
            current.results = results;
            current.found = found;
            current.docker_ok = searxng::docker_available();
            current.uv_ok = searxng::uv_available();
            current.done = true;
        }
    });
}

/// Spawn a single-candidate re-test thread (task 026): re-probe one URL and
/// report it through `progress.retest` for the tick to apply to the row.
fn spawn_retest(url: String, progress: Arc<Mutex<SetupProgress>>) {
    std::thread::spawn(move || {
        let outcome = searxng::probe(&url);
        if let Ok(mut current) = progress.lock() {
            current.retest = Some((url, outcome));
        }
    });
}

/// Spawn the consented install thread (write files, run the shown commands,
/// wait for the instance to answer the probe). Detached, like the sidecar
/// install: if the user cancels or quits, the thread dies with the process
/// — a partial install is never worse than the clean retry detection
/// performs next time.
fn spawn_setup_install(choice: InstallChoice, dir: PathBuf, progress: Arc<Mutex<SetupProgress>>) {
    std::thread::spawn(move || searxng::run_setup_install(choice, &dir, &progress));
}

/// Move the sub-flow into the choosing (or failed) phase: docker is the
/// preferred path when it is available, venv next, and a clear message when
/// neither install path exists (the config is untouched in all cases).
fn to_choosing(setup: &mut SearxngSetup, docker_ok: bool, uv_ok: bool) {
    match (docker_ok, uv_ok, searxng::install_dir()) {
        (true, _, Some(dir)) => {
            setup.phase = SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok,
                uv_ok,
                dir: dir.display().to_string(),
            };
        }
        (false, true, Some(dir)) => {
            setup.phase = SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok,
                uv_ok,
                dir: dir.display().to_string(),
            };
        }
        (false, false, _) => {
            setup.phase = SetupPhase::Failed {
                message: "neither docker nor uv is available — install SearXNG \
                          manually (https://docs.searxng.org) and set its URL on \
                          the Web search row"
                    .to_owned(),
            };
        }
        (_, _, None) => {
            setup.phase = SetupPhase::Failed {
                message: "no resolvable state directory for the install \
                          (is $HOME set?)"
                    .to_owned(),
            };
        }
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

    // --- SearXNG guided setup (task 015) ---

    /// A fake install thread: reports a healthy instance immediately, never
    /// shells out.
    fn fake_install_ok(_choice: InstallChoice, _dir: PathBuf, progress: Arc<Mutex<SetupProgress>>) {
        if let Ok(mut state) = progress.lock() {
            state.found = Some((
                "http://localhost:8888".to_owned(),
                "SearXNG — https://searx.org".to_owned(),
            ));
            state.done = true;
        }
    }

    /// A fake install thread that fails.
    fn fake_install_err(
        _choice: InstallChoice,
        _dir: PathBuf,
        progress: Arc<Mutex<SetupProgress>>,
    ) {
        if let Ok(mut state) = progress.lock() {
            state.error = Some(
                "command failed (exit 1):\ndocker compose …\nport is already allocated".to_owned(),
            );
            state.done = true;
        }
    }

    fn setup_found() -> SearxngSetup {
        SearxngSetup {
            phase: SetupPhase::Found {
                results: vec![(
                    "http://localhost:8080".to_owned(),
                    ProbeOutcome::Up {
                        sample: "SearXNG — https://searx.org".to_owned(),
                    },
                )],
                focus: 0,
                retesting: None,
                docker_ok: true,
                uv_ok: true,
            },
            progress: None,
        }
    }

    /// A Found phase with one Up and one JSON-blocked candidate.
    fn setup_found_mixed() -> SearxngSetup {
        SearxngSetup {
            phase: SetupPhase::Found {
                results: vec![
                    (
                        "http://localhost:8888".to_owned(),
                        ProbeOutcome::Up {
                            sample: "SearXNG — https://searx.org".to_owned(),
                        },
                    ),
                    (
                        "http://localhost:8080".to_owned(),
                        ProbeOutcome::JsonBlocked {
                            fix: "SearXNG at http://localhost:8080 refused the JSON API (403) — \
                                  its settings need `search.formats: [html, json]` to allow it: \
                                  set `search.formats: [html, json]` in settings.yml (search \
                                  section) and restart"
                                .to_owned(),
                        },
                    ),
                ],
                focus: 0,
                retesting: None,
                docker_ok: true,
                uv_ok: true,
            },
            progress: None,
        }
    }

    #[test]
    fn setup_row_renders_on_the_tools_screen() {
        for on in [false, true] {
            let screen = Tools::new();
            let shared = shared_searxng(on);
            let row = rendered_row(&screen, &shared, None, 7);
            assert!(row.contains("Set up SearXNG…"), "row was: {row}");
        }
    }

    #[test]
    fn enter_on_setup_row_starts_detection() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::setup_row(false);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(
            matches!(
                screen.setup.as_ref().map(|s| &s.phase),
                Some(SetupPhase::Detecting)
            ),
            "setup must be open and detecting"
        );
        assert!(screen.setup_in_flight(), "detection thread is in flight");
    }

    #[test]
    fn found_enter_reuses_and_wires_the_config() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(shared.config.tools.searxng.enabled);
        assert_eq!(
            shared.config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8080")
        );
        assert!(matches!(
            screen.setup.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Success { .. })
        ));
    }

    #[test]
    fn found_n_declines_reuse_and_offers_install() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        screen.handle_key(press(KeyCode::Char('n')), &mut shared);
        assert!(
            matches!(
                screen.setup.as_ref().map(|s| s.phase.clone()),
                Some(SetupPhase::Choosing {
                    choice: InstallChoice::Docker,
                    ..
                })
            ),
            "docker is preferred when both paths are available"
        );
        // The decline must not have touched the config.
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn choosing_arrows_switch_the_path_when_both_are_available() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        screen.handle_key(press(KeyCode::Char('n')), &mut shared);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                ..
            })
        ));
    }

    #[test]
    fn choosing_enter_consent_spawns_the_install_and_succeeds() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install_ok;
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        screen.handle_key(press(KeyCode::Char('n')), &mut shared); // → Choosing
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Running {
                choice: InstallChoice::Docker
            })
        ));
        // The fake thread already finished: the tick applies the result.
        screen.tick(&mut shared);
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Success { .. })
        ));
        assert!(shared.config.tools.searxng.enabled);
        assert_eq!(
            shared.config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
    }

    #[test]
    fn install_failure_leaves_the_config_untouched() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install_err;
        let mut shared = shared_searxng(false);
        let before = shared.config.clone();
        screen.setup = Some(setup_found());
        screen.handle_key(press(KeyCode::Char('n')), &mut shared);
        screen.handle_key(press(KeyCode::Enter), &mut shared);
        screen.tick(&mut shared);
        assert!(
            matches!(
                screen.setup.as_ref().map(|s| s.phase.clone()),
                Some(SetupPhase::Failed { message }) if message.contains("port is already allocated")
            ),
            "the failure message must surface the reason"
        );
        assert_eq!(shared.config, before, "failure must not touch the config");
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn detecting_tick_without_a_found_instance_falls_to_choosing() {
        let mut screen = Tools::new();
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: false,
            uv_ok: true,
            found: None,
            error: None,
            done: true,
            ..Default::default()
        }));
        let mut shared = shared_searxng(false);
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        });
        screen.tick(&mut shared);
        // No docker → the only available path is offered.
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok: false,
                uv_ok: true,
                ..
            })
        ));
    }

    #[test]
    fn detecting_tick_with_no_paths_available_fails() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: false,
            uv_ok: false,
            found: None,
            error: None,
            done: true,
            ..Default::default()
        }));
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        });
        screen.tick(&mut shared);
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Failed { message })
                if message.contains("neither docker nor uv")
        ));
        assert!(!shared.config.tools.searxng.enabled);
    }

    // --- per-candidate Found phase (task 026) ---

    #[test]
    fn found_phase_renders_a_status_per_candidate() {
        let screen = Tools {
            focus: 0,
            setup: Some(setup_found_mixed()),
            install_fn: spawn_setup_install,
        };
        let shared = shared_searxng(false);
        let backend = ratatui::backend::TestBackend::new(100, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|f| screen.render(f, &shared, None))
            .expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol().to_owned())
            .collect::<String>();
        assert!(
            text.contains("http://localhost:8888 — up"),
            "screen: {text}"
        );
        assert!(
            text.contains("test search: SearXNG — https://searx.org"),
            "screen: {text}"
        );
        assert!(
            text.contains("http://localhost:8080 — JSON API blocked (403)"),
            "screen: {text}"
        );
        assert!(
            text.contains("search.formats: [html, json]"),
            "the JSON-blocked row must show the fix: {text}"
        );
    }

    #[test]
    fn found_focus_moves_and_enter_reuses_the_focused_up_candidate() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found_mixed());
        // Move the focus onto the JSON-blocked row: Enter re-tests it (the
        // phase gets a retesting index; the config is untouched).
        screen.handle_key(press(KeyCode::Down), &mut shared);
        screen.handle_key(press(KeyCode::Enter), &mut shared);
        match screen.setup.as_ref().map(|s| s.phase.clone()) {
            Some(SetupPhase::Found { retesting, .. }) => {
                assert_eq!(retesting, Some(1), "the blocked row is being re-tested");
            }
            other => panic!("expected a re-test, got {other:?}"),
        }
        assert!(
            !shared.config.tools.searxng.enabled,
            "re-test must not touch the config"
        );
    }

    #[test]
    fn found_r_retests_the_focused_candidate() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found_mixed());
        screen.handle_key(press(KeyCode::Char('r')), &mut shared);
        match screen.setup.as_ref().map(|s| s.phase.clone()) {
            Some(SetupPhase::Found { retesting, .. }) => {
                assert_eq!(retesting, Some(0));
            }
            other => panic!("expected a re-test, got {other:?}"),
        }
    }

    #[test]
    fn retest_report_updates_the_row_live() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: true,
            uv_ok: true,
            results: Vec::new(),
            found: None,
            retest: Some((
                "http://localhost:8080".to_owned(),
                ProbeOutcome::Up {
                    sample: "SearXNG — https://searx.org".to_owned(),
                },
            )),
            error: None,
            done: true,
        }));
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Found {
                results: vec![
                    (
                        "http://localhost:8888".to_owned(),
                        ProbeOutcome::Down {
                            reason: "x".to_owned(),
                        },
                    ),
                    (
                        "http://localhost:8080".to_owned(),
                        ProbeOutcome::JsonBlocked {
                            fix: "x".to_owned(),
                        },
                    ),
                ],
                focus: 1,
                retesting: Some(1),
                docker_ok: true,
                uv_ok: true,
            },
            progress: Some(progress),
        });
        screen.tick(&mut shared);
        match screen.setup.as_ref().map(|s| s.phase.clone()) {
            Some(SetupPhase::Found {
                results, retesting, ..
            }) => {
                assert_eq!(retesting, None, "the re-test is consumed");
                assert!(
                    matches!(results[1].1, ProbeOutcome::Up { .. }),
                    "the row must show the new status: {results:?}"
                );
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn detecting_tick_builds_the_found_phase_focused_on_the_first_up_candidate() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: true,
            uv_ok: true,
            results: vec![
                (
                    "http://a".to_owned(),
                    ProbeOutcome::Down {
                        reason: "x".to_owned(),
                    },
                ),
                (
                    "http://b".to_owned(),
                    ProbeOutcome::Up {
                        sample: "s".to_owned(),
                    },
                ),
            ],
            found: Some(("http://b".to_owned(), "s".to_owned())),
            retest: None,
            error: None,
            done: true,
        }));
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        });
        screen.tick(&mut shared);
        match screen.setup.as_ref().map(|s| s.phase.clone()) {
            Some(SetupPhase::Found { results, focus, .. }) => {
                assert_eq!(results.len(), 2, "one row per candidate");
                assert_eq!(focus, 1, "focus starts on the first up candidate");
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn found_in_flight_while_a_retest_is_pending() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: true,
            uv_ok: true,
            results: Vec::new(),
            found: None,
            retest: None,
            error: None,
            done: true,
        }));
        let mut screen = Tools::new();
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Found {
                results: vec![(
                    "http://a".to_owned(),
                    ProbeOutcome::Down {
                        reason: "x".to_owned(),
                    },
                )],
                focus: 0,
                retesting: Some(0),
                docker_ok: true,
                uv_ok: true,
            },
            progress: Some(progress),
        });
        assert!(
            screen.setup_in_flight(),
            "a pending re-test keeps the 10 Hz repaint cadence"
        );
    }

    #[test]
    fn enter_on_the_url_row_probes_the_typed_url_before_accepting() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(true);
        shared.config.tools.searxng.base_url = Some("http://example.test:9999".to_owned());
        screen.focus = 2;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay,
            "the URL row must open the probe sub-flow, not advance"
        );
        assert!(
            matches!(
                screen.setup.as_ref().map(|s| &s.phase),
                Some(SetupPhase::Detecting)
            ),
            "setup must be open and detecting"
        );
    }

    #[test]
    fn esc_cancels_the_setup_subflow() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none());
        assert_eq!(screen.focus, Tools::setup_row(false));
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn setup_in_flight_tracks_the_thread_state() {
        let mut screen = Tools::new();
        assert!(!screen.setup_in_flight(), "no setup open");

        let progress = Arc::new(Mutex::new(SetupProgress::default()));
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress.clone()),
        });
        assert!(screen.setup_in_flight(), "no report yet = in flight");

        if let Ok(mut state) = progress.lock() {
            state.done = true;
        }
        assert!(!screen.setup_in_flight(), "done = not in flight");
    }

    #[test]
    fn render_of_every_setup_phase_does_not_panic() {
        let phases = [
            SetupPhase::Detecting,
            SetupPhase::Found {
                results: vec![
                    (
                        "http://localhost:8888".to_owned(),
                        ProbeOutcome::Up {
                            sample: "SearXNG — https://searx.org".to_owned(),
                        },
                    ),
                    (
                        "http://localhost:8080".to_owned(),
                        ProbeOutcome::JsonBlocked {
                            fix: "set `search.formats: [html, json]` in settings.yml and restart"
                                .to_owned(),
                        },
                    ),
                    (
                        "http://other:9999".to_owned(),
                        ProbeOutcome::Down {
                            reason: "nothing is listening".to_owned(),
                        },
                    ),
                ],
                focus: 0,
                retesting: Some(1),
                docker_ok: true,
                uv_ok: true,
            },
            SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok: true,
                uv_ok: true,
                dir: "/tmp/basher-setup-render".to_owned(),
            },
            SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok: false,
                uv_ok: true,
                dir: "/tmp/basher-setup-render".to_owned(),
            },
            SetupPhase::Running {
                choice: InstallChoice::Docker,
            },
            SetupPhase::Success {
                base_url: "http://localhost:8888".to_owned(),
                sample: "SearXNG — https://searx.org".to_owned(),
            },
            SetupPhase::Failed {
                message: "command failed (exit 1):\ndocker compose -f /x up -d\nport 8888 is already allocated by another container".to_owned(),
            },
        ];
        for phase in &phases {
            let screen = Tools {
                focus: 0,
                setup: Some(SearxngSetup {
                    phase: phase.clone(),
                    progress: Some(Arc::new(Mutex::new(SetupProgress {
                        detail: "running: docker compose up -d".to_owned(),
                        ..Default::default()
                    }))),
                }),
                install_fn: spawn_setup_install,
            };
            let shared = shared_searxng(false);
            let backend = ratatui::backend::TestBackend::new(100, 24);
            let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
            terminal
                .draw(|f| screen.render(f, &shared, None))
                .expect("draw");
        }
    }
}
