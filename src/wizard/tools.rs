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

use crate::setup::searxng::{
    self, InstallChoice, ProbeOutcome, SearxngSetup, SetupIntent, SetupPhase, SetupProgress,
};
use crate::sidecar::SidecarStage;
use crate::theme;

use super::{
    dim_style, draw, draw_footer, draw_header, draw_truncated, draw_wrapped, error_style,
    field_row, focused_style, plain_style, Flow, Screen, WizardShared,
};

/// The footer legend on the plain tool rows ([`PRIMARY_TOOLS`] is bright).
const TOOLS_HINTS: &[(&str, &str)] = &[("↑/↓", "row"), ("⏎", "change …"), ("Esc", "back")];

/// Index of the footer hint that opens the focused service.
const PRIMARY_TOOLS: usize = 1;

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

// The SearXNG sub-flow state machine (`SetupPhase`, `SearxngSetup`, and the
// intent/tick/in-flight functions) lives in `crate::setup::searxng` and is
// shared with the settings panel (task 027) — this screen only translates
// keys into intents and renders the wizard skin.

/// The Tools screen: one focus position over the tool rows
/// (0 = Open Terminal, 1 = SearXNG toggle, 2 = SearXNG base URL when on,
/// last = "Set up SearXNG…").
#[derive(Debug, Clone)]
pub struct Tools {
    focus: usize,
    /// The open setup sub-flow (`None` = the plain rows).
    setup: Option<SearxngSetup>,
    /// The focused option in the Choosing phase: the available install paths
    /// in order, with the last option always "skip" (task 036).
    choosing_focus: usize,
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
            choosing_focus: 0,
            install_fn: searxng::spawn_setup_install,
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
        self.setup = Some(searxng::start_detection(candidates));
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

    /// Translate a sub-flow key into the shared intent (task 027) and apply
    /// it through the state machine in `crate::setup::searxng`.
    fn handle_setup_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let intent = if key.code == KeyCode::Esc {
            SetupIntent::Close
        } else {
            self.setup_intent(key)
        };
        let Some(setup) = self.setup.as_mut() else {
            return Flow::Stay;
        };
        // Entering the Choosing phase: focus the machine's preferred path.
        let was_choosing = matches!(&setup.phase, SetupPhase::Choosing { .. });
        match searxng::setup_handle(setup, &mut shared.config, intent) {
            searxng::SetupHostAction::None => {}
            searxng::SetupHostAction::Close => self.close_setup_with(shared),
            searxng::SetupHostAction::StartInstall { choice, dir } => {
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
            searxng::SetupHostAction::Retest { index, url } => {
                if let Some(setup) = self.setup.as_mut() {
                    searxng::start_retest(setup, index, url);
                }
            }
        }
        if !was_choosing {
            self.sync_choosing_focus();
        }
        Flow::Stay
    }

    /// Focus the Choosing option that matches the machine's current path
    /// (called when the phase enters Choosing, task 036).
    fn sync_choosing_focus(&mut self) {
        let Some(setup) = self.setup.as_ref() else {
            return;
        };
        if let SetupPhase::Choosing {
            choice,
            docker_ok,
            uv_ok,
            git_ok,
            ..
        } = &setup.phase
        {
            let venv_ok = *uv_ok && *git_ok;
            self.choosing_focus = match choice {
                InstallChoice::Docker if *docker_ok => 0,
                InstallChoice::Venv if venv_ok => usize::from(*docker_ok),
                _ => 0,
            };
        }
    }

    /// The number of Choosing options: the available install paths (docker
    /// first, then the uv venv path when BOTH uv and git exist) plus the
    /// always-available skip (task 036).
    fn choosing_option_count(&self) -> usize {
        let mut count = 1; // the skip option
        if let Some(setup) = self.setup.as_ref() {
            if let SetupPhase::Choosing {
                docker_ok,
                uv_ok,
                git_ok,
                ..
            } = &setup.phase
            {
                count += usize::from(*docker_ok) + usize::from(*uv_ok && *git_ok);
            }
        }
        count
    }

    /// The install path of Choosing option `index`, if it is one (the last
    /// option is always the skip).
    fn choosing_option_at(&self, index: usize) -> Option<InstallChoice> {
        let mut position = 0;
        let mut found = None;
        if let Some(setup) = self.setup.as_ref() {
            if let SetupPhase::Choosing {
                docker_ok,
                uv_ok,
                git_ok,
                ..
            } = &setup.phase
            {
                if *docker_ok {
                    if index == position {
                        found = Some(InstallChoice::Docker);
                    }
                    position += 1;
                }
                if *uv_ok && *git_ok && index == position {
                    found = Some(InstallChoice::Venv);
                }
            }
        }
        found
    }

    /// The intent for a Choosing key (task 036): ↑/↓ walk the options
    /// (install paths + skip), ←/→ switch the path on the machine, Enter
    /// runs the focused option (or skips), and `s` skips from anywhere.
    fn choosing_intent(&mut self, key: KeyEvent) -> SetupIntent {
        let skip_index = self.choosing_option_count() - 1;
        match key.code {
            KeyCode::Char('s') | KeyCode::Char('S') => SetupIntent::Skip,
            KeyCode::Up => {
                self.choosing_focus = self.choosing_focus.saturating_sub(1);
                self.choosing_focus_intent()
            }
            KeyCode::Down => {
                self.choosing_focus = (self.choosing_focus + 1).min(skip_index);
                self.choosing_focus_intent()
            }
            KeyCode::Left | KeyCode::Right => {
                // Toggle on the machine, then re-focus its new path.
                if let Some(setup) = self.setup.as_ref() {
                    if let SetupPhase::Choosing {
                        choice,
                        docker_ok,
                        uv_ok,
                        git_ok,
                        ..
                    } = &setup.phase
                    {
                        let next = choice.toggle();
                        let next_ok = match next {
                            InstallChoice::Docker => *docker_ok,
                            InstallChoice::Venv => *uv_ok && *git_ok,
                        };
                        if next_ok {
                            if let Some(index) = self.choosing_index_of(next) {
                                self.choosing_focus = index;
                            }
                        }
                    }
                }
                SetupIntent::TogglePath
            }
            KeyCode::Enter => {
                if self.choosing_focus == skip_index {
                    SetupIntent::Skip
                } else {
                    SetupIntent::Activate
                }
            }
            _ => SetupIntent::Noop,
        }
    }

    /// When the focused option is an install path, make it the machine's
    /// current path (so Enter runs exactly what is focused).
    fn choosing_focus_intent(&self) -> SetupIntent {
        if let Some(path) = self.choosing_option_at(self.choosing_focus) {
            if let Some(setup) = self.setup.as_ref() {
                if let SetupPhase::Choosing { choice, .. } = &setup.phase {
                    if *choice != path {
                        return SetupIntent::Choose(path);
                    }
                }
            }
        }
        SetupIntent::Noop
    }

    /// The option index of an install path in the Choosing list.
    fn choosing_index_of(&self, choice: InstallChoice) -> Option<usize> {
        let mut index = 0;
        if let Some(setup) = self.setup.as_ref() {
            if let SetupPhase::Choosing {
                docker_ok,
                uv_ok,
                git_ok,
                ..
            } = &setup.phase
            {
                if *docker_ok {
                    if choice == InstallChoice::Docker {
                        return Some(0);
                    }
                    index = 1;
                }
                if choice == InstallChoice::Venv && *uv_ok && *git_ok {
                    return Some(index);
                }
            }
        }
        None
    }

    /// The shared intent for a sub-flow key (the settings panel maps its
    /// keys and mouse clicks to the same intents — one state machine, task
    /// 027). `s` skips SearXNG from EVERY phase (task 036: web search is
    /// optional, a bare machine must never be stuck).
    fn setup_intent(&mut self, key: KeyEvent) -> SetupIntent {
        match &self.setup.as_ref().map(|setup| &setup.phase) {
            Some(SetupPhase::Found { results, .. }) => match key.code {
                KeyCode::Up if results.len() > 1 => SetupIntent::MoveFocus(-1),
                KeyCode::Down if results.len() > 1 => SetupIntent::MoveFocus(1),
                // Enter reuses the focused instance when it is up; on a
                // JSON-blocked/unreachable candidate it re-tests it.
                KeyCode::Enter => SetupIntent::Activate,
                // Explicit re-test of the focused candidate.
                KeyCode::Char('r') | KeyCode::Char('R') => SetupIntent::Retest,
                // Decline reuse: offer a fresh install (or a skip) instead.
                KeyCode::Char('n') | KeyCode::Char('N') => SetupIntent::DeclineReuse,
                // Skip web search entirely.
                KeyCode::Char('s') | KeyCode::Char('S') => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Choosing { .. }) => self.choosing_intent(key),
            // Success/Failed: Enter closes (the machine turns Activate into
            // Close on terminal phases); `s` skips; anything else is a
            // no-op.
            Some(SetupPhase::Success { .. } | SetupPhase::Failed { .. }) => match key.code {
                KeyCode::Enter => SetupIntent::Activate,
                KeyCode::Char('s') | KeyCode::Char('S') => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            // Skip is valid while an install runs too; anything else is a
            // no-op (Esc closes via the Close intent in handle_setup_key).
            Some(SetupPhase::Detecting | SetupPhase::Running { .. }) | None => {
                if matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
                    SetupIntent::Skip
                } else {
                    SetupIntent::Noop
                }
            }
        }
    }

    /// Apply the background threads' reports between frames (called by the
    /// wizard loop every iteration; a no-op while no thread runs).
    pub fn tick(&mut self, shared: &mut WizardShared) {
        if let Some(setup) = self.setup.as_mut() {
            searxng::setup_tick(setup, &mut shared.config);
        }
    }

    /// Whether the sub-flow is waiting on a background thread (the wizard
    /// loop uses this to repaint at the install cadence). Covers the
    /// detection/install threads and a single-candidate re-test in flight.
    #[must_use]
    pub fn setup_in_flight(&self) -> bool {
        searxng::setup_in_flight(&self.setup)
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
        draw_header(f, Screen::Tools);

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
        field_row(
            f,
            5,
            "Web search (SearXNG, optional)",
            state,
            self.focus == 1,
        );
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

        draw_footer(f, TOOLS_HINTS, PRIMARY_TOOLS);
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
                    for line in searxng::wrap_detail(&detail) {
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
                    "↑/↓ — select · Enter — use / re-test · n — new · s — skip · Esc — back",
                    dim_style(),
                );
            }
            SetupPhase::Choosing {
                choice: _,
                docker_ok,
                uv_ok,
                git_ok,
                dir,
            } => {
                // A decision screen (task 036): the available install paths
                // plus the always-available skip — a bare machine can never
                // be stuck here.
                draw(
                    f,
                    2,
                    4,
                    "No running SearXNG found — what would you like?",
                    plain_style(),
                );
                let venv_ok = *uv_ok && *git_ok;
                let mut y: u16 = 5;
                let mut path_index: usize = 0;
                if *docker_ok {
                    let focused = self.choosing_focus == path_index;
                    draw(
                        f,
                        4,
                        y,
                        &format!(
                            "{} Install SearXNG (docker compose)",
                            if focused { ">" } else { " " }
                        ),
                        if focused {
                            focused_style()
                        } else {
                            plain_style()
                        },
                    );
                    path_index += 1;
                    y += 1;
                }
                if venv_ok {
                    let focused = self.choosing_focus == path_index;
                    draw(
                        f,
                        4,
                        y,
                        &format!(
                            "{} Install SearXNG (uv venv)",
                            if focused { ">" } else { " " }
                        ),
                        if focused {
                            focused_style()
                        } else {
                            plain_style()
                        },
                    );
                    path_index += 1;
                    y += 1;
                }
                // The skip option (always available — web search is optional).
                let skip_index = path_index;
                let focused = self.choosing_focus == skip_index;
                draw(
                    f,
                    4,
                    y,
                    &format!(
                        "{} Skip — no web search (s)",
                        if focused { ">" } else { " " }
                    ),
                    if focused {
                        focused_style()
                    } else {
                        plain_style()
                    },
                );
                y += 1;
                // The focused install option's details: the install dir and
                // the exact commands, shown BEFORE anything runs (pure — no
                // filesystem access in a render path).
                if path_index > 0 && self.choosing_focus < skip_index {
                    let shown = self
                        .choosing_option_at(self.choosing_focus)
                        .unwrap_or(InstallChoice::Docker);
                    draw(f, 4, y, &format!("install dir: {dir}"), dim_style());
                    y += 1;
                    let uv = searxng::resolve_uv();
                    let commands =
                        searxng::install_commands(shown, &PathBuf::from(dir.as_str()), &uv);
                    for command in commands.iter().take(3) {
                        draw_truncated(f, 4, y, &format!("$ {command}"), dim_style());
                        y += 1;
                    }
                }
                draw(
                    f,
                    2,
                    bottom,
                    "↑/↓ — option · ←/→ — path · Enter — run · s — skip · Esc — back",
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
                    "s — skip web search · Esc — cancel (thread keeps running)",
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
                // Word-wrapped to the frame width (task 036): the message
                // names what is missing AND the way out — it must stay
                // fully readable, never hard-cut.
                let width = area.width.saturating_sub(4).max(1);
                let mut row: u16 = 5;
                for line in searxng::wrap_detail(message) {
                    row = draw_wrapped(f, 4, row, width, &line, error_style());
                }
                draw(
                    f,
                    4,
                    row.saturating_add(1),
                    "Your config was not changed.",
                    dim_style(),
                );
                draw(
                    f,
                    2,
                    bottom,
                    "s — skip web search · Enter — back to Tools · Esc — back",
                    dim_style(),
                );
            }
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
                git_ok: true,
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
                git_ok: true,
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
            git_ok: true,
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
            choosing_focus: 0,
            install_fn: searxng::spawn_setup_install,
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
            git_ok: true,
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
                git_ok: true,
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
            git_ok: true,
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
            git_ok: true,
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
                git_ok: true,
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
                git_ok: true,
            },
            SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
                dir: "/tmp/basher-setup-render".to_owned(),
            },
            SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok: false,
                uv_ok: true,
                git_ok: true,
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
                choosing_focus: 0,
                install_fn: searxng::spawn_setup_install,
            };
            let shared = shared_searxng(false);
            let backend = ratatui::backend::TestBackend::new(100, 24);
            let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
            terminal
                .draw(|f| screen.render(f, &shared, None))
                .expect("draw");
        }
    }

    // --- task 036: the Choosing decision screen + the always-available skip ---

    fn setup_choosing_all() -> SearxngSetup {
        SearxngSetup {
            phase: SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
                dir: "/tmp/basher-setup-choosing".to_owned(),
            },
            progress: None,
        }
    }

    fn screen_text(screen: &Tools, shared: &WizardShared) -> String {
        let backend = ratatui::backend::TestBackend::new(80, 24);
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
            .collect::<String>()
    }

    #[test]
    fn choosing_lists_the_install_paths_and_the_skip() {
        let screen = Tools {
            focus: 0,
            setup: Some(setup_choosing_all()),
            choosing_focus: 0,
            install_fn: searxng::spawn_setup_install,
        };
        let shared = shared_searxng(false);
        let text = screen_text(&screen, &shared);
        assert!(text.contains("what would you like?"), "screen: {text}");
        assert!(
            text.contains("Install SearXNG (docker compose)"),
            "screen: {text}"
        );
        assert!(text.contains("Install SearXNG (uv venv)"), "screen: {text}");
        assert!(text.contains("Skip — no web search (s)"), "screen: {text}");
    }

    #[test]
    fn choosing_hides_the_unusable_paths_and_keeps_the_skip() {
        let screen = Tools {
            focus: 0,
            setup: Some(SearxngSetup {
                phase: SetupPhase::Choosing {
                    choice: InstallChoice::Venv,
                    docker_ok: false,
                    uv_ok: true,
                    git_ok: false, // no git → the venv path is unusable
                    dir: "/tmp/x".to_owned(),
                },
                progress: None,
            }),
            choosing_focus: 0,
            install_fn: searxng::spawn_setup_install,
        };
        let shared = shared_searxng(false);
        let text = screen_text(&screen, &shared);
        assert!(!text.contains("Install SearXNG"), "screen: {text}");
        assert!(text.contains("Skip — no web search (s)"), "screen: {text}");
    }

    #[test]
    fn choosing_enter_on_the_skip_row_skips_and_closes() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_choosing_all());
        screen.choosing_focus = 2; // the skip row
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none(), "the sub-flow must close");
        assert!(
            !shared.config.tools.searxng.enabled,
            "skip must disable the tool"
        );
    }

    #[test]
    fn choosing_s_skips_from_anywhere() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_choosing_all());
        assert_eq!(
            screen.handle_key(press(KeyCode::Char('s')), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_none());
        assert!(!shared.config.tools.searxng.enabled);
    }

    #[test]
    fn choosing_down_walks_to_the_skip_option() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_choosing_all());
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.choosing_focus, 1, "docker → venv");
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.choosing_focus, 2, "venv → skip");
        // Focusing the venv option also makes it the machine's path.
        assert!(matches!(
            screen.setup.as_ref().map(|s| s.phase.clone()),
            Some(SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                ..
            })
        ));
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.choosing_focus, 2, "the skip is the last option");
    }

    #[test]
    fn found_and_running_phases_also_offer_the_skip() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(setup_found());
        screen.handle_key(press(KeyCode::Char('s')), &mut shared);
        assert!(screen.setup.is_none());
        assert!(!shared.config.tools.searxng.enabled);

        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.setup = Some(SearxngSetup {
            phase: SetupPhase::Running {
                choice: InstallChoice::Docker,
            },
            progress: None,
        });
        screen.handle_key(press(KeyCode::Char('s')), &mut shared);
        assert!(screen.setup.is_none());
        assert!(!shared.config.tools.searxng.enabled);
    }
}
