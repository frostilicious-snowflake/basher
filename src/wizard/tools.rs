//! The Tools screen: web search and page fetching (task 015 → task 075).
//!
//! Each tool is ONE row (task 075, DC-064): the row shows the live state, `←/→`
//! turns it on or off, and `Enter` opens the guided setup sub-flow where the
//! tool is configured — or turned off. The switch and the setup are the same
//! entry, never two rows that duplicate each other.
//!
//! The web-search setup is a sub-flow on this screen whose state machine
//! lives in `crate::setup::searxng` (shared with the settings panel): detect
//! a running instance, then either use it, connect to an address the user
//! types (tested, like the LLM endpoint), install Basher's own instance, or
//! turn web search off. Page fetching is the same shape (`crate::setup::fetch`).
//! This module only translates keys into intents, applies the host actions, and
//! renders the wizard skin.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use crate::i18n::{t, ta};
use crate::setup::searxng::{
    self, ProbeOutcome, SearxngSetup, SetupIntent, SetupPhase, SetupProgress,
};
use crate::sidecar::searxng::{SearxngSidecar, SearxngStage};
use crate::sidecar::SidecarStage;
use crate::theme;

use super::{
    action_row, continue_row, dim_style, draw, draw_footer, draw_header, draw_truncated,
    draw_wrapped, error_style, field_row, focused_style, plain_style, spinner, text_field_row,
    Flow, Screen, WizardShared, VALUE_COLUMN,
};

/// The footer legend of the plain Tools rows.
fn tools_hints() -> Vec<(&'static str, String)> {
    vec![
        // DC-114: `Tab`/`Shift+Tab` and `↑/↓` are the same walk.
        ("↑/↓/Tab", t("wizard-hint-row")),
        ("←/→", t("wizard-hint-on-off")),
        ("⏎", t("wizard-hint-setup-continue")),
        ("Esc", t("wizard-hint-back")),
    ]
}
/// The index of the primary hint in [`TOOLS_HINTS`].
const PRIMARY_TOOLS: usize = 2;

/// Shared state of the background sidecar install: written by the install
/// thread, read by the wizard loop (in-flight check).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallState {
    /// The last reported stage (`None` = the thread has not reported yet).
    pub stage: Option<SidecarStage>,
    /// Human-readable detail of the last report.
    pub detail: String,
    /// The failure reason, set once the install fails.
    pub error: Option<String>,
}

/// A tool row (task 075, DC-064): one row that is both the on/off switch
/// (`←/→`) and the way into the setup (`Enter`).
fn tool_row(f: &mut Frame, y: u16, label: &str, on: bool, state: &str, focused: bool) {
    let style = if focused {
        focused_style()
    } else {
        plain_style()
    };
    let marker = if focused { ">" } else { " " };
    draw(f, 2, y, &format!("{marker} {label}"), style);
    let (chip, mut chip_style) = if on {
        (t("wizard-tools-on"), Style::default().fg(theme::ansi(2)))
    } else {
        (t("wizard-tools-off"), dim_style())
    };
    if focused {
        chip_style = chip_style.add_modifier(Modifier::REVERSED);
    }
    draw(f, VALUE_COLUMN, y, &chip, chip_style);
    draw_truncated(f, VALUE_COLUMN + 8, y, state, style);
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
    /// The debounced, advisory reachability probe of the web-search connect
    /// screen (card 164, DC-114): armed on address edits, fired between frames.
    search_probe: crate::setup::probe::Debounce,
    /// The same, for the page-fetching connect screen.
    fetch_probe: crate::setup::probe::Debounce,
}

// The in-flight connect probe's result (task 050): its worker and the shared
// slot now live in `crate::setup::fetch` (task 059), so the wizard's fetch
// sub-flow and the settings panel's page-fetching [Test] share one
// implementation.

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
            search_probe: crate::setup::probe::Debounce::new(),
            fetch_probe: crate::setup::probe::Debounce::new(),
        }
    }

    /// The number of rows (the continue action is always last).
    fn row_count() -> usize {
        3
    }

    /// The focus index of the web-search row.
    fn search_row() -> usize {
        0
    }

    /// The focus index of the page-fetching row.
    fn fetch_row() -> usize {
        1
    }

    /// The focus index of the continue action.
    fn continue_row() -> usize {
        2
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

        match key.code {
            // DC-114: Tab/Shift+Tab and ↑/↓ all walk the focus between rows —
            // identical meaning, wrapping, never a jump to the action row. A
            // default terminal delivers Shift+Tab as `BackTab` (`ESC[Z`).
            KeyCode::Up | KeyCode::BackTab => {
                self.move_focus(-1);
                Flow::Stay
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.move_focus(-1);
                Flow::Stay
            }
            KeyCode::Down | KeyCode::Tab => {
                self.move_focus(1);
                Flow::Stay
            }
            // Home/End jump straight to the first/last row (DC-114).
            KeyCode::Home => {
                self.focus = Self::search_row();
                Flow::Stay
            }
            KeyCode::End => {
                self.focus = Self::continue_row();
                Flow::Stay
            }
            // `←/→` turns the focused tool on or off (task 075, DC-064): the row
            // *is* the switch. A tool that has nowhere to talk to yet opens its
            // setup instead — "on" means "set it up" until it is configured.
            KeyCode::Left | KeyCode::Right if self.focus == Self::search_row() => {
                self.toggle_search(shared);
                Flow::Stay
            }
            KeyCode::Left | KeyCode::Right if self.focus == Self::fetch_row() => {
                self.toggle_fetch(shared);
                Flow::Stay
            }
            // Enter opens the focused tool's setup (where it is configured, and
            // where it can be turned off) and continues from anywhere else.
            KeyCode::Enter => {
                if self.focus == Self::search_row() {
                    self.start_setup(shared);
                    Flow::Stay
                } else if self.focus == Self::fetch_row() {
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

    /// `←/→` on the web-search row: off, or on when it is already configured
    /// (a managed instance or an address). An unconfigured tool opens its
    /// setup instead (task 075) — the row never claims to be on without
    /// somewhere to send the query.
    fn toggle_search(&mut self, shared: &mut WizardShared) {
        let searxng = &mut shared.config.tools.searxng;
        if searxng.enabled {
            searxng.enabled = false;
            return;
        }
        if searxng.managed || searxng.base_url.is_some() {
            searxng.enabled = true;
            return;
        }
        self.start_setup(shared);
    }

    /// The page-fetching twin: off, on when configured (a managed fetcher or a
    /// crawl4ai address), otherwise straight into its setup.
    fn toggle_fetch(&mut self, shared: &mut WizardShared) {
        let fetch = &mut shared.config.tools.fetch;
        if fetch.enabled {
            fetch.enabled = false;
            return;
        }
        if fetch.managed || fetch.base_url.is_some() {
            fetch.enabled = true;
            return;
        }
        self.start_fetch_setup();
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
            KeyCode::Up | KeyCode::BackTab => Intent::MoveFocus(-1),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => Intent::MoveFocus(-1),
            KeyCode::Down | KeyCode::Tab => Intent::MoveFocus(1),
            // Home/End jump to the first/last option (or field) — DC-114.
            KeyCode::Home => match self.fetch_setup.as_ref().map(|s| &s.phase) {
                Some(flow::Phase::Choosing { focus }) => Intent::MoveFocus(-(*focus as isize)),
                Some(flow::Phase::Connect { focus, .. }) => match focus {
                    flow::Field::Address => Intent::None,
                    flow::Field::Token => Intent::MoveFocus(-1),
                },
                _ => Intent::None,
            },
            KeyCode::End => match self.fetch_setup.as_ref().map(|s| &s.phase) {
                Some(flow::Phase::Choosing { focus }) => {
                    Intent::MoveFocus(flow::MODES.len() as isize - 1 - *focus as isize)
                }
                Some(flow::Phase::Connect { focus, .. }) => match focus {
                    flow::Field::Address => Intent::MoveFocus(1),
                    flow::Field::Token => Intent::None,
                },
                _ => Intent::None,
            },
            KeyCode::Enter => Intent::Activate,
            KeyCode::Backspace => Intent::Backspace,
            // DC-114: the reachability check is a debounced, automatic probe —
            // there is no `Ctrl+T`. Typing re-arms it; the result is advisory.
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
        let edited = matches!(intent, Intent::Input(_) | Intent::Backspace);
        let Some(setup) = self.fetch_setup.as_mut() else {
            return Flow::Stay;
        };
        let action = flow::handle(setup, &mut shared.config, intent);
        if edited {
            if let flow::Phase::Connect { address, .. } = &setup.phase {
                let url = flow::base_url(address);
                if url.is_empty() {
                    self.fetch_probe.cancel();
                } else {
                    self.fetch_probe.schedule(url, Instant::now());
                }
            }
        }
        match action {
            flow::HostAction::None => {}
            flow::HostAction::Close => self.close_fetch_setup(),
            flow::HostAction::StartInstall => crate::setup::fetch::spawn_install(setup),
            flow::HostAction::TestConnect { url, token } => {
                crate::setup::fetch::spawn_test(url, token)
            }
        }
        Flow::Stay
    }

    /// Close the sub-flow; focus lands back on the setup row.
    fn close_setup(&mut self) {
        self.setup = None;
        self.focus = Self::search_row();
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
        let edited = matches!(intent, SetupIntent::Input(_) | SetupIntent::Backspace);
        let Some(setup) = self.setup.as_mut() else {
            return Flow::Stay;
        };
        let action = searxng::setup_handle(setup, &mut shared.config, intent);
        // DC-114: an address edit re-arms the debounced, advisory probe.
        if edited {
            if let SetupPhase::Connect { address, .. } = &setup.phase {
                match searxng::base_url(address) {
                    Some(url) => self.search_probe.schedule(url, Instant::now()),
                    None => self.search_probe.cancel(),
                }
            }
        }
        match action {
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
                                detail: crate::i18n::t("tools-starting").to_owned(),
                            };
                        }
                    }
                    None => {
                        if let Some(setup) = self.setup.as_mut() {
                            setup.phase = SetupPhase::Failed {
                                message: t("wizard-tools-no-home"),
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
            Some(SetupPhase::Mode { found, focus, .. }) => match key.code {
                KeyCode::Up | KeyCode::BackTab => SetupIntent::MoveFocus(-1),
                KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    SetupIntent::MoveFocus(-1)
                }
                KeyCode::Down | KeyCode::Tab => SetupIntent::MoveFocus(1),
                // Home/End jump to the first/last option (DC-114).
                KeyCode::Home => SetupIntent::MoveFocus(-(*focus as isize)),
                KeyCode::End => {
                    let count = searxng::mode_options(found.as_ref()).len() as isize;
                    SetupIntent::MoveFocus(count - 1 - *focus as isize)
                }
                KeyCode::Enter => SetupIntent::Activate,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Connect { .. }) => {
                // DC-114: no `Ctrl+T` — the reachability check is a debounced,
                // automatic probe (armed on edits, fired by `tick`). `Ctrl+S`
                // still skips.
                if ctrl && skip {
                    return SetupIntent::Skip;
                }
                match key.code {
                    KeyCode::Enter => SetupIntent::Activate,
                    KeyCode::Backspace => SetupIntent::Backspace,
                    KeyCode::Esc => SetupIntent::Back,
                    // One address field: every character belongs to it.
                    KeyCode::Char(c) => SetupIntent::Input(c),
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
        // DC-114: fire the debounced, advisory connect probe once the address
        // has been quiet. It never blocks Enter (which saves the address); a
        // failing result is a warning shown on the screen.
        if self.search_probe.take_due(Instant::now()).is_some() {
            if let Some(setup) = self.setup.as_mut() {
                if let searxng::SetupHostAction::TestConnect { url } =
                    searxng::setup_handle(setup, &mut shared.config, SetupIntent::Test)
                {
                    searxng::start_connect_test(setup, url);
                }
            }
        }
        if self.fetch_probe.take_due(Instant::now()).is_some() {
            if let Some(setup) = self.fetch_setup.as_mut() {
                if let crate::setup::fetch::HostAction::TestConnect { url, token } =
                    crate::setup::fetch::handle(
                        setup,
                        &mut shared.config,
                        crate::setup::fetch::Intent::Test,
                    )
                {
                    crate::setup::fetch::spawn_test(url, token);
                }
            }
        }
        if let Some(setup) = self.setup.as_mut() {
            searxng::setup_tick(setup, &mut shared.config);
        }
        // A finished connect probe (task 050/059) lands here; the probe and its
        // slot live in `crate::setup::fetch` now.
        if let Some((url, result)) = crate::setup::fetch::take_test() {
            if let Some(setup) = self.fetch_setup.as_mut() {
                crate::setup::fetch::apply_test(setup, &url, result);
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
            || self.search_probe.pending()
            || self.fetch_probe.pending()
    }

    fn move_focus(&mut self, delta: isize) {
        let count = Self::row_count() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(count) as usize;
    }

    /// Paint the screen: one row per tool — the switch (`←/→`) and the way
    /// into its setup (`Enter`) — plus the continue action and the footer
    /// legend. While a setup sub-flow is open, it renders instead of the rows.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        draw_header(f, Screen::Tools);

        if let Some(setup) = &self.setup {
            self.render_setup(f, setup);
            return;
        }
        if let Some(setup) = &self.fetch_setup {
            self.render_fetch(f, setup);
            return;
        }

        // Web search: one row that is both the switch and the way in (task 075,
        // DC-064). The address is edited in the sub-flow, where it is tested.
        let searxng = &shared.config.tools.searxng;
        let search_state = if !searxng.enabled {
            t("wizard-tools-search-off")
        } else if searxng.managed {
            t("wizard-tools-search-managed")
        } else {
            searxng
                .base_url
                .clone()
                .unwrap_or_else(|| t("wizard-tools-no-address"))
        };
        tool_row(
            f,
            2,
            &t("wizard-tools-web-search"),
            searxng.enabled,
            &search_state,
            self.focus == Self::search_row(),
        );
        let search_detail = if !searxng.enabled {
            t("wizard-tools-search-detail-off")
        } else if searxng.managed {
            t("wizard-tools-search-detail-managed")
        } else {
            t("wizard-tools-search-detail-external")
        };
        draw_truncated(f, 4, 3, &search_detail, dim_style());

        // Page fetching: the same shape.
        let fetch = &shared.config.tools.fetch;
        let fetch_state = if !fetch.enabled {
            t("wizard-tools-fetch-off")
        } else if fetch.managed {
            t("wizard-tools-fetch-managed")
        } else {
            fetch
                .base_url
                .clone()
                .unwrap_or_else(|| t("wizard-tools-no-address"))
        };
        tool_row(
            f,
            5,
            &t("wizard-tools-page-fetching"),
            fetch.enabled,
            &fetch_state,
            self.focus == Self::fetch_row(),
        );
        let fetch_detail = if !fetch.enabled {
            t("wizard-tools-fetch-detail-off")
        } else if fetch.managed {
            t("wizard-tools-fetch-detail-managed")
        } else {
            t("wizard-tools-fetch-detail-external")
        };
        draw_truncated(f, 4, 6, &fetch_detail, dim_style());

        draw_truncated(f, 4, 8, &t("wizard-tools-move-hint"), dim_style());

        let note_y = f.area().height.saturating_sub(7);
        if note_y > 11 {
            draw(f, 2, note_y, &t("wizard-tools-settings-note"), dim_style());
        }
        continue_row(
            f,
            &t("wizard-tools-continue"),
            self.focus == Self::continue_row(),
        );
        draw_footer(f, &tools_hints(), PRIMARY_TOOLS);
    }

    /// Paint the open page-fetching sub-flow (task 050).
    fn render_fetch(&self, f: &mut Frame, setup: &crate::setup::fetch::FetchSetup) {
        use crate::setup::fetch::{ConnectState, Field, Phase, MODES};

        let area = f.area();
        draw(f, 2, 3, &t("wizard-tools-fetch-title"), plain_style());

        match &setup.phase {
            Phase::Choosing { focus } => {
                let mut y: u16 = 5;
                for (index, mode) in MODES.iter().enumerate() {
                    let (label, note) = crate::setup::fetch::mode_line(*mode);
                    let focused = index == *focus;
                    action_row(f, y, &label, focused);
                    draw_truncated(f, 6, y + 1, &note, dim_style());
                    y += 3;
                }
                draw_footer(
                    f,
                    &[
                        ("↑/↓", t("wizard-tools-hint-option")),
                        ("⏎", t("wizard-tools-hint-choose")),
                        ("s", t("wizard-tools-hint-no-fetch")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    1,
                );
            }
            Phase::Connect {
                address,
                focus,
                state,
            } => {
                text_field_row(
                    f,
                    5,
                    &t("wizard-tools-address"),
                    address,
                    *focus == Field::Address,
                    (*focus == Field::Address).then_some("the full address, e.g. http://box:11235"),
                );
                // A crawl4ai deployment usually wants a token; without this
                // field a token-protected server could never be configured
                // from the wizard (the owner's bridge needs one).
                text_field_row(
                    f,
                    6,
                    &t("wizard-tools-api-key"),
                    &"*".repeat(setup.token.len()),
                    *focus == Field::Token,
                    (*focus == Field::Token).then_some(t("wizard-tools-token-hint").as_str()),
                );
                let url = crate::setup::fetch::base_url(address);
                draw_truncated(
                    f,
                    2,
                    8,
                    &ta("wizard-tools-base-url-line", &[("url", url.clone())]),
                    dim_style(),
                );
                match state {
                    ConnectState::Untested => {
                        draw_truncated(f, 2, 10, &t("wizard-tools-conn-untested"), dim_style());
                    }
                    ConnectState::Testing => {
                        draw_truncated(
                            f,
                            2,
                            10,
                            &ta(
                                "wizard-tools-conn-testing",
                                &[("spin", spinner().to_string()), ("url", url.clone())],
                            ),
                            plain_style(),
                        );
                    }
                    ConnectState::Ok(message) => {
                        draw_truncated(
                            f,
                            2,
                            10,
                            &ta("wizard-tools-conn-ok", &[("message", message.to_string())]),
                            Style::default().fg(theme::ansi(2)),
                        );
                    }
                    ConnectState::Failed(message) => {
                        draw_truncated(
                            f,
                            2,
                            10,
                            &ta(
                                "wizard-tools-conn-fail",
                                &[("message", message.to_string())],
                            ),
                            error_style(),
                        );
                    }
                }
                let y = area.height.saturating_sub(9);
                action_row(
                    f,
                    y,
                    &t("wizard-tools-use-server"),
                    matches!(state, ConnectState::Ok(_)),
                );
                // A dim hint, not an action row: while the fields own the
                // keyboard `s` types (it cannot skip from here), and `Esc`
                // goes back to the chooser where it does.
                draw_truncated(f, 4, y + 1, &t("wizard-tools-fetch-back-hint"), dim_style());
                draw_footer(
                    f,
                    &[
                        ("↑/↓", t("wizard-hint-field")),
                        ("⏎", t("wizard-tools-hint-next-use")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    1,
                );
            }
            Phase::Consent { dir } => {
                draw(
                    f,
                    2,
                    5,
                    &t("wizard-tools-install-fetch-title"),
                    plain_style(),
                );
                draw_truncated(
                    f,
                    4,
                    6,
                    &ta("wizard-tools-install-dir", &[("dir", dir.to_string())]),
                    dim_style(),
                );
                draw_truncated(f, 4, 7, &t("wizard-tools-fetch-install-what"), dim_style());
                draw_truncated(f, 4, 8, &t("wizard-tools-fetch-install-size"), dim_style());
                draw_truncated(
                    f,
                    4,
                    9,
                    &t("wizard-tools-fetch-install-detail"),
                    dim_style(),
                );
                let y = area.height.saturating_sub(7);
                action_row(f, y, &t("wizard-tools-install-continue"), true);
                action_row(f, y + 1, &t("wizard-tools-continue-no-fetch"), false);
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-install")),
                        ("s", t("wizard-tools-hint-no-fetch")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
            }
            Phase::Installing { detail } => {
                draw(
                    f,
                    2,
                    5,
                    &ta(
                        "wizard-tools-installing-fetch",
                        &[("spin", spinner().to_string())],
                    ),
                    plain_style(),
                );
                draw_truncated(f, 4, 6, detail, dim_style());
                draw_truncated(f, 4, 8, &t("wizard-tools-fetch-install-note"), dim_style());
                draw_footer(
                    f,
                    &[
                        ("s", t("wizard-tools-hint-no-fetch")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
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
                    &t("wizard-tools-fetch-success-detail"),
                    dim_style(),
                );
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-continue")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
            }
            Phase::Failed { message } => {
                draw(f, 2, 5, &t("wizard-tools-fetch-failed"), error_style());
                let width = area.width.saturating_sub(4).max(1);
                let mut row: u16 = 6;
                for line in searxng::wrap_detail(message) {
                    row = draw_wrapped(f, 4, row, width, &line, error_style());
                }
                let y = area.height.saturating_sub(7);
                action_row(f, y, &t("wizard-tools-retry"), true);
                action_row(f, y + 1, &t("wizard-tools-connect-crawl4ai"), false);
                action_row(f, y + 2, &t("wizard-tools-continue-no-fetch"), false);
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-retry")),
                        ("c", t("wizard-tools-hint-connect")),
                        ("s", t("wizard-tools-hint-no-fetch")),
                        ("Esc", t("wizard-hint-back")),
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
                    &ta(
                        "wizard-tools-checking-searxng",
                        &[("spin", spinner().to_string())],
                    ),
                    plain_style(),
                );
                draw(f, 2, 5, &t("wizard-tools-search-scan-detail"), dim_style());
                draw_footer(
                    f,
                    &[
                        ("s", t("wizard-tools-hint-skip-search")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
            }
            SetupPhase::Mode {
                found,
                warning,
                focus,
            } => {
                draw(
                    f,
                    2,
                    3,
                    &t("wizard-tools-search-mode-question"),
                    plain_style(),
                );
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
                        ("↑/↓", t("wizard-tools-hint-option")),
                        ("⏎", t("wizard-tools-hint-choose")),
                        ("s", t("wizard-tools-hint-skip-search")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    1,
                );
            }
            SetupPhase::Connect {
                address,
                test,
                testing,
                ..
            } => {
                draw(
                    f,
                    2,
                    3,
                    &t("wizard-tools-connect-searxng-title"),
                    plain_style(),
                );
                // One address field: the whole URL (scheme, port and path
                // prefix) lives here.
                field_row(f, 5, &t("wizard-tools-address"), address, true);
                // The base URL, so there is no doubt what will be tested.
                let composed =
                    searxng::base_url(address).unwrap_or_else(|| t("wizard-tools-type-address"));
                draw_truncated(
                    f,
                    4,
                    7,
                    &ta("wizard-tools-url-line", &[("url", composed.clone())]),
                    dim_style(),
                );
                let mut y: u16 = 9;
                if *testing {
                    draw(
                        f,
                        2,
                        y,
                        &ta(
                            "wizard-tools-testing-url",
                            &[("spin", spinner().to_string()), ("url", composed.clone())],
                        ),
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
                                &t("wizard-tools-search-ok"),
                                Style::default().fg(theme::ansi(2)),
                            );
                            y += 1;
                            for line in searxng::wrap_detail(&ta(
                                "wizard-tools-test-search",
                                &[("sample", sample.to_string())],
                            )) {
                                y = draw_wrapped(f, 4, y, width, &line, dim_style());
                            }
                        }
                        Some(ProbeOutcome::JsonBlocked { fix }) => {
                            draw(
                                f,
                                2,
                                y,
                                &t("wizard-tools-search-403"),
                                Style::default().fg(theme::ansi(3)),
                            );
                            y += 1;
                            for line in searxng::wrap_detail(&ta(
                                "wizard-tools-fix",
                                &[("fix", fix.to_string())],
                            )) {
                                y = draw_wrapped(f, 4, y, width, &line, dim_style());
                            }
                        }
                        Some(ProbeOutcome::Down { reason }) => {
                            draw(f, 2, y, &t("wizard-tools-search-down"), error_style());
                            y += 1;
                            for line in searxng::wrap_detail(reason) {
                                y = draw_wrapped(f, 4, y, width, &line, error_style());
                            }
                        }
                        None => {
                            draw(f, 2, y, &t("wizard-tools-search-untested"), dim_style());
                            y += 1;
                        }
                    }
                }
                let _ = y;
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-continue-untested")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
            }
            SetupPhase::Consent { dir } => {
                draw(
                    f,
                    2,
                    3,
                    &t("wizard-tools-install-search-title"),
                    plain_style(),
                );
                // Task 049: the owner's correction — say what it *is*, not
                // what it does not need.
                draw(f, 4, 5, &t("wizard-tools-search-install-what"), dim_style());
                draw_truncated(
                    f,
                    4,
                    6,
                    &ta("wizard-tools-install-dir", &[("dir", dir.to_string())]),
                    dim_style(),
                );
                draw(f, 4, 7, &t("wizard-tools-search-install-size"), dim_style());
                draw(
                    f,
                    4,
                    8,
                    &t("wizard-tools-search-install-detail"),
                    dim_style(),
                );
                for (y, line) in (9_u16..).zip(self.install_preview()) {
                    draw_truncated(f, 4, y, &format!("$ {line}"), dim_style());
                }
                // The two ways forward, as rows (task 049): the primary
                // action and the honest alternative — no hidden key needed.
                let row = 9 + self.install_preview().len() as u16 + 1;
                action_row(f, row, &t("wizard-tools-install-continue"), true);
                action_row(f, row + 1, &t("wizard-tools-continue-no-search"), false);
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-install")),
                        ("s", t("wizard-tools-hint-no-search")),
                        ("Esc", t("wizard-hint-back")),
                    ],
                    0,
                );
            }
            SetupPhase::Installing { stage, detail } => {
                draw(f, 2, 3, &t("wizard-tools-installing-search"), plain_style());
                let label = stage.map_or_else(|| t("setup-preparing"), SearxngStage::label);
                draw(f, 4, 5, &format!("{} {label}", spinner()), plain_style());
                if !detail.is_empty() {
                    draw_truncated(f, 4, 6, detail, dim_style());
                }
                draw(f, 4, 8, &t("wizard-tools-search-install-note"), dim_style());
                draw_footer(
                    f,
                    &[
                        ("s", t("wizard-tools-hint-skip-search")),
                        ("Esc", t("wizard-tools-hint-back-installing")),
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
                    t("wizard-tools-search-managed-running")
                } else {
                    t("wizard-tools-search-external-running")
                };
                draw(f, 2, 3, &what, Style::default().fg(theme::ansi(2)).bold());
                draw_truncated(f, 4, 5, base_url, dim_style());
                let mut y: u16 = 6;
                for line in searxng::wrap_detail(&ta(
                    "wizard-tools-test-search",
                    &[("sample", sample.to_string())],
                )) {
                    y = draw_wrapped(f, 4, y, width, &line, dim_style());
                }
                draw(
                    f,
                    4,
                    y + 1,
                    &t("wizard-tools-search-saved-note"),
                    dim_style(),
                );
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-continue")),
                        ("s", t("wizard-tools-hint-skip-search")),
                    ],
                    0,
                );
            }
            SetupPhase::Failed { message, dir } => {
                draw(f, 2, 3, &t("wizard-tools-search-failed"), error_style());
                let mut y: u16 = 5;
                for line in searxng::wrap_detail(message) {
                    y = draw_wrapped(f, 2, y, width, &line, error_style());
                }
                draw_truncated(
                    f,
                    2,
                    y + 1,
                    &ta("wizard-tools-install-dir-log", &[("dir", dir.to_string())]),
                    dim_style(),
                );
                // Three explicit ways out (task 049), always visible.
                action_row(f, y + 3, &t("wizard-tools-retry"), true);
                action_row(f, y + 4, &t("wizard-tools-connect-own"), false);
                action_row(f, y + 5, &t("wizard-tools-continue-no-search-wide"), false);
                draw_footer(
                    f,
                    &[
                        ("⏎", t("wizard-tools-hint-retry")),
                        ("c", t("wizard-tools-hint-connect")),
                        ("s", t("wizard-tools-hint-no-search")),
                        ("Esc", t("wizard-hint-back")),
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
    fn rendered_row(screen: &Tools, shared: &WizardShared, y: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(90, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal.draw(|f| screen.render(f, shared)).expect("draw");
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
        terminal.draw(|f| screen.render(f, shared)).expect("draw");
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol().to_owned())
            .collect()
    }

    /// Task 075: `←/→` is the row's switch — a configured tool flips on the
    /// spot, an unconfigured one opens its setup instead (turning "on" means
    /// "set it up" until there is somewhere to send the query).
    #[test]
    fn left_right_toggles_a_configured_tool_and_opens_the_setup_otherwise() {
        let mut screen = Tools::new();
        let mut config = Config::default();
        config.tools.searxng.managed = true;
        let mut shared = WizardShared::from_prefill(&config, true);
        screen.focus = Tools::search_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Right), &mut shared),
            Flow::Stay
        );
        assert!(shared.config.tools.searxng.enabled, "configured → on");
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert!(!shared.config.tools.searxng.enabled, "and off again");

        // Unconfigured (no address and no managed instance): the arrow opens
        // the setup instead of claiming "on".
        let mut screen = Tools::new();
        let mut config = Config::default();
        config.tools.searxng.base_url = None;
        let mut shared = WizardShared::from_prefill(&config, true);
        screen.focus = Tools::search_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Right), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_some(), "the setup opens");
        assert!(!shared.config.tools.searxng.enabled, "and nothing toggles");

        // The page-fetching row behaves the same way: configured → a plain
        // flip, unconfigured (the default: no address, not managed) → the
        // setup.
        let mut screen = Tools::new();
        let mut config = Config::default();
        config.tools.fetch.managed = true;
        config.tools.fetch.enabled = true;
        let mut shared = WizardShared::from_prefill(&config, true);
        screen.focus = Tools::fetch_row();
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert!(!shared.config.tools.fetch.enabled);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert!(shared.config.tools.fetch.enabled, "a plain flip");

        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::fetch_row();
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert!(screen.fetch_setup.is_some(), "the fetch setup opens");
        assert!(!shared.config.tools.fetch.enabled, "and nothing toggles");
    }

    /// Enter opens the focused tool's setup and continues from anywhere else
    /// (task 044's "Enter never traps you on a row" still holds — the setup is
    /// where the tool is turned off, so it is always a way forward).
    #[test]
    fn enter_opens_the_focused_tools_setup_and_advances_elsewhere() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::search_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.setup.is_some(), "the web-search setup opens");
        assert!(!shared.config.tools.searxng.enabled, "and nothing toggles");

        let mut screen = Tools::new();
        screen.focus = Tools::fetch_row();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.fetch_setup.is_some(), "the fetch setup opens");

        let mut screen = Tools::new();
        assert_eq!(screen.focus, Tools::continue_row());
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

    /// Task 075: one row per tool — the chip is the state, the detail line says
    /// what it means, and the row is reachable (the old screen had four rows for
    /// two tools, one of which could not be focused at all).
    #[test]
    fn each_tool_is_one_row_with_its_state() {
        let screen = Tools::new();
        let shared = shared_searxng(false);
        let row = rendered_row(&screen, &shared, 2);
        assert!(row.contains("Web search"), "row was: {row}");
        assert!(row.contains("[ OFF ]"), "row was: {row}");
        assert!(row.contains("not searching the web"), "row was: {row}");
        let row = rendered_row(&screen, &shared, 5);
        assert!(row.contains("Page fetching"), "row was: {row}");
        assert!(row.contains("[ OFF ]"), "row was: {row}");

        // On and managed: the chip and the state agree, on both rows.
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        config.tools.searxng.managed = true;
        config.tools.fetch.enabled = true;
        config.tools.fetch.managed = true;
        let shared = WizardShared::from_prefill(&config, true);
        let row = rendered_row(&screen, &shared, 2);
        assert!(row.contains("[ ON ]"), "row was: {row}");
        assert!(row.contains("Basher's own instance"), "row was: {row}");
        let row = rendered_row(&screen, &shared, 5);
        assert!(row.contains("[ ON ]"), "row was: {row}");
        assert!(row.contains("Basher's own fetcher"), "row was: {row}");

        // A connected (non-managed) instance shows the address the user typed.
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        config.tools.searxng.base_url = Some("http://box:8080".to_owned());
        let shared = WizardShared::from_prefill(&config, true);
        let row = rendered_row(&screen, &shared, 2);
        assert!(row.contains("http://box:8080"), "row was: {row}");
        // The focused row carries the marker.
        let mut screen = Tools::new();
        screen.focus = Tools::fetch_row();
        let row = rendered_row(&screen, &shared, 5);
        assert!(row.starts_with('>'), "row was: {row}");
    }

    #[test]
    fn the_arrow_keys_walk_every_row() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        let mut seen = vec![screen.focus];
        for _ in 0..Tools::row_count() {
            screen.handle_key(press(KeyCode::Up), &mut shared);
            seen.push(screen.focus);
        }
        for row in [
            Tools::search_row(),
            Tools::fetch_row(),
            Tools::continue_row(),
        ] {
            assert!(seen.contains(&row), "row {row} was never focused: {seen:?}");
        }
        // The screen no longer mentions the terminal at all (task 075).
        let text = rendered_text(&screen, &shared);
        assert!(!text.contains("Open Terminal"), "{text}");
    }

    /// DC-114: `Tab` walks the rows exactly like `↓` (the old `Tab`-to-action
    /// is gone); Shift+Tab (delivered as `BackTab`) steps back one row, and
    /// `Home`/`End` jump to the first/last row.
    #[test]
    fn tab_walks_the_rows_like_the_arrows() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::search_row();
        // Tab from the first row lands on the next, same as `↓`.
        screen.handle_key(press(KeyCode::Tab), &mut shared);
        assert_eq!(screen.focus, Tools::fetch_row());
        let mut down = Tools::new();
        down.focus = Tools::search_row();
        down.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(down.focus, screen.focus, "Tab and ↓ must agree");
        // Tab wraps at the end rather than jumping to the action.
        screen.handle_key(press(KeyCode::Tab), &mut shared);
        assert_eq!(screen.focus, Tools::continue_row());
        screen.handle_key(press(KeyCode::Tab), &mut shared);
        assert_eq!(screen.focus, Tools::search_row());
        // `BackTab` is Shift+Tab: it steps back one row (wrapping).
        screen.handle_key(press(KeyCode::BackTab), &mut shared);
        assert_eq!(screen.focus, Tools::continue_row());
        // The SHIFT-modifier spelling agrees.
        screen.handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
            &mut shared,
        );
        assert_eq!(screen.focus, Tools::fetch_row());
        // Home/End jump to the first/last row.
        screen.handle_key(press(KeyCode::Home), &mut shared);
        assert_eq!(screen.focus, Tools::search_row());
        screen.handle_key(press(KeyCode::End), &mut shared);
        assert_eq!(screen.focus, Tools::continue_row());
    }

    /// DC-114: `Tab` and `↓` walk identically on the Tools screen too — the
    /// pin the card asks for.
    #[test]
    fn tab_and_down_walk_identically_on_tools() {
        let mut tab = Tools::new();
        let mut down = Tools::new();
        let mut shared = shared_searxng(false);
        tab.focus = Tools::search_row();
        down.focus = Tools::search_row();
        for _ in 0..Tools::row_count() + 1 {
            tab.handle_key(press(KeyCode::Tab), &mut shared);
            down.handle_key(press(KeyCode::Down), &mut shared);
            assert_eq!(tab.focus, down.focus);
        }
    }

    #[test]
    fn enter_on_the_web_search_row_starts_detection() {
        let mut screen = Tools::new();
        let mut shared = shared_searxng(false);
        screen.focus = Tools::search_row();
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
                address: "http://localhost:8888".to_owned(),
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
        assert!(!text.contains("Port"), "one field, no port row: {text}");
        assert!(text.contains("URL: http://localhost:8888"), "{text}");
        assert!(text.contains("not checked yet"), "{text}");
        assert!(!text.contains("Ctrl+T"), "no Ctrl+T any more: {text}");
    }

    #[test]
    fn connect_screen_types_and_arms_the_probe() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: "http://localhost".to_owned(),
                test: None,
                testing: false,
            },
            None,
            false,
        ));
        let mut shared = shared_searxng(false);
        // Everything types into the one address field — a URL's characters
        // included (no digits-only field left).
        for c in ":8888".chars() {
            screen.handle_key(press(KeyCode::Char(c)), &mut shared);
        }
        match screen.setup.as_ref().map(|s| &s.phase) {
            Some(SetupPhase::Connect { address, .. }) => {
                assert_eq!(address, "http://localhost:8888");
            }
            other => panic!("expected Connect, got {other:?}"),
        }
        // DC-114: typing arms the debounced, advisory probe (no key press
        // starts a test on the UI thread).
        assert!(
            screen.setup_in_flight(),
            "an address edit arms the debounced probe"
        );
    }

    /// DC-114: Enter on the connect screen saves the typed address — the
    /// reachability check is advisory, never a gate.
    #[test]
    fn connect_enter_saves_the_typed_address() {
        let mut screen = Tools::new();
        screen.install_fn = fake_install;
        screen.setup = Some(SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: "http://localhost:8888".to_owned(),
                test: None,
                testing: false,
            },
            None,
            false,
        ));
        let mut shared = shared_searxng(false);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(shared.config.tools.searxng.enabled, "web search is on");
        assert_eq!(
            shared.config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
        assert!(matches!(
            screen.setup.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Success { managed: false, .. })
        ));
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
        assert_eq!(screen.focus, Tools::search_row());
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
