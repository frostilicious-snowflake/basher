//! The single-page settings panel (task 027).
//!
//! Later opens of the settings (`:settings`, the topbar Settings action) get
//! this panel instead of the first-run wizard: one page, sections per
//! concern (AI / Tools / Behavior), explicit Save/Cancel, and a hot-reload
//! on Save (the app applies the new config without a restart — the task 026
//! `apply_config` path).
//!
//! The panel is driven by ONE pure layout model (see [`layout`]): the
//! renderer, the mouse hit-test, and the key focus walk the same
//! `PanelModel`/`PanelLayout`, so geometry is never duplicated and focus and
//! the hit-map always agree on which rows are visible.
//!
//! The SearXNG sub-flow reuses the shared state machine from
//! `crate::setup::searxng` (the first-run wizard drives the same one) and is
//! re-skinned into the panel's visual language (see [`subflow`]).

mod layout;
mod subflow;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;
use ratatui::Terminal;

use crate::config::{Config, LlmMode};
use crate::error::AppError;
use crate::setup::searxng::{
    self, ConnectField, ProbeOutcome, SearxngSetup, SetupHostAction, SetupIntent, SetupPhase,
    SetupProgress,
};
use crate::sidecar::searxng::SearxngSidecar;
use crate::terminal::liveness;
use crate::theme;
use crate::wizard::{context_text_to_u64, resolve_api_key};

pub use layout::{
    ContentItem, HitTarget, PanelLayout, PanelModel, RowAction, RowKind, Section, SettingsRow,
};

/// The outcome of the settings modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsOutcome {
    /// Save: the final draft (env key resolved, context parsed) and the
    /// read-only flag. The app saves the file and hot-reloads.
    Saved { config: Config, read_only: bool },
    /// Cancel (Esc / Cancel button): the draft is discarded.
    Cancelled,
    /// Ctrl+Q: quit the app (standard).
    Quit,
}

/// What a mouse event did to the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MouseResult {
    /// Nothing visible changed (e.g. a hover over the same row) — no repaint.
    Unchanged,
    /// The panel changed — repaint.
    Changed,
    /// The panel is over with this outcome.
    Exit(SettingsOutcome),
}

/// The text field being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTarget {
    Model,
    ApiKey,
    Context,
    SearchUrl,
}

/// The report of the inline Web-search [Test] probe (written by the probe
/// thread, consumed by [`SettingsPanel::tick`]).
#[derive(Debug, Clone, Default)]
pub struct InlineProbe {
    /// The probed URL and its outcome (set with `done`).
    pub outcome: Option<(String, ProbeOutcome)>,
    /// The probe finished.
    pub done: bool,
}

/// The settings panel: one focus position over the flat row list, an
/// optional edit mode, an optional inline search probe, and the optional
/// SearXNG sub-flow (the shared state machine).
#[derive(Debug)]
pub struct SettingsPanel {
    /// The editable draft.
    draft: Config,
    /// The context limit as typed (committed on save).
    context_text: String,
    /// The `BASHER_LLM_API_KEY` env var (the API key row's hint).
    env_api_key: Option<String>,
    /// The read-only flag (app state, not in the config file).
    read_only: bool,
    /// The focused flat row index.
    focus: usize,
    /// The hovered flat row index (the topbar hover convention).
    hovered: Option<usize>,
    /// The scroll offset of the content viewport.
    scroll: u16,
    /// The field being edited (`None` = no edit mode).
    editing: Option<EditTarget>,
    /// The inline [Test] probe in flight.
    search_probe: Option<Arc<Mutex<InlineProbe>>>,
    /// The last [Test] probe report.
    search_status: Option<(String, ProbeOutcome)>,
    /// The open SearXNG sub-flow (`None` = the main view).
    searxng: Option<SearxngSetup>,
    /// The hovered sub-flow element (an option index).
    subflow_hovered: Option<usize>,
    /// The sub-flow scroll offset.
    subflow_scroll: u16,
    /// The live context usage (used, total) for the usage ring.
    usage: Option<(usize, usize)>,
    /// The sidecar port when the service is running (Open Terminal row).
    terminal_status: Option<u16>,
    /// The install-thread spawner (a function pointer so tests substitute a
    /// fake that never shells out).
    install_fn: fn(SearxngSidecar, Arc<Mutex<SetupProgress>>),
    /// The last rendered size (kept so key/mouse handlers can compute the
    /// same layout the renderer used).
    size: (u16, u16),
}

/// The in-flight poll cadence (the panel repaints ~10 times a second while a
/// background probe/install runs — the wizard modal's pattern).
const MODAL_POLL_TIMEOUT: Duration = Duration::from_millis(100);

impl SettingsPanel {
    /// A new panel over a prefilled config (the file's current contents, or
    /// the live config as a fallback).
    #[must_use]
    pub fn new(
        prefill: Config,
        read_only: bool,
        usage: Option<(usize, usize)>,
        terminal_status: Option<u16>,
    ) -> Self {
        let context_text = if prefill.llm.context_size > 0 {
            prefill.llm.context_size.to_string()
        } else {
            String::new()
        };
        Self {
            draft: prefill,
            context_text,
            env_api_key: std::env::var("BASHER_LLM_API_KEY")
                .ok()
                .filter(|key| !key.is_empty()),
            read_only,
            focus: 0,
            hovered: None,
            scroll: 0,
            editing: None,
            search_probe: None,
            search_status: None,
            searxng: None,
            subflow_hovered: None,
            subflow_scroll: 0,
            usage,
            terminal_status,
            install_fn: searxng::spawn_private_install,
            size: (80, 24),
        }
    }

    /// Replace the install spawner (tests only).
    pub fn set_install_fn(&mut self, install_fn: fn(SearxngSidecar, Arc<Mutex<SetupProgress>>)) {
        self.install_fn = install_fn;
    }

    // ── The model ──

    /// The panel model for the current state (rebuilt per frame — it is the
    /// single source of truth for the renderer, the hit-test, and the keys).
    #[must_use]
    fn model(&self) -> PanelModel {
        let ai_on = self.draft.llm.mode != LlmMode::Disabled;
        let masked = "●".repeat(self.draft.llm.api_key.len().min(16));
        let key_hint = self
            .env_api_key
            .is_some()
            .then(|| "(env: BASHER_LLM_API_KEY)".to_owned());
        let context_value = if self.context_text.is_empty() {
            "unset".to_owned()
        } else {
            self.context_text.clone()
        };
        let terminal_line = if self.terminal_status.is_some() {
            "✓ required · always on · service running".to_owned()
        } else {
            "✓ required · always on".to_owned()
        };
        let search_on = self.draft.tools.searxng.enabled;
        // A managed instance has no fixed URL: its port is dynamic, so the
        // row says what it is instead of showing an empty address.
        let search_url = if self.draft.tools.searxng.managed {
            if search_on {
                "Basher's own instance".to_owned()
            } else {
                String::new()
            }
        } else {
            self.draft
                .tools
                .searxng
                .base_url
                .clone()
                .unwrap_or_default()
        };
        let mut tools_rows = vec![
            SettingsRow::new(
                "Open Terminal",
                RowKind::Info,
                None,
                terminal_line,
                None,
                false,
            ),
            SettingsRow::new(
                "Web search",
                RowKind::Toggle,
                Some(RowAction::ToggleSearch),
                search_url,
                None,
                search_on,
            ),
            SettingsRow::new(
                "Journal",
                RowKind::Toggle,
                Some(RowAction::ToggleJournal),
                "",
                Some("audit + snapshots (DC-024)".to_owned()),
                self.draft.tools.journal.enabled,
            ),
        ];
        if self.search_probe.is_some() || self.search_status.is_some() {
            tools_rows.push(SettingsRow::new(
                "",
                RowKind::Info,
                None,
                self.search_status_line(),
                None,
                false,
            ));
        }
        tools_rows.push(SettingsRow::new(
            "Set up SearXNG…",
            RowKind::Action,
            Some(RowAction::SetupSearxng),
            "",
            Some("detect · fix · install".to_owned()),
            false,
        ));
        PanelModel {
            sections: vec![
                Section {
                    title: "AI".to_owned(),
                    rows: vec![
                        SettingsRow::new(
                            "Mode",
                            RowKind::Toggle,
                            Some(RowAction::ToggleAi),
                            "",
                            None,
                            ai_on,
                        ),
                        SettingsRow::new(
                            "Model",
                            RowKind::Text,
                            Some(RowAction::EditModel),
                            self.draft.llm.model.clone(),
                            None,
                            false,
                        ),
                        SettingsRow::new(
                            "API key",
                            RowKind::Text,
                            Some(RowAction::EditApiKey),
                            masked,
                            key_hint,
                            false,
                        ),
                        SettingsRow::new(
                            "Context limit",
                            RowKind::Text,
                            Some(RowAction::EditContext),
                            context_value,
                            self.usage_hint(),
                            false,
                        ),
                    ],
                },
                Section {
                    title: "Tools".to_owned(),
                    rows: tools_rows,
                },
                Section {
                    title: "Behavior".to_owned(),
                    rows: vec![
                        SettingsRow::new(
                            "Theme",
                            RowKind::Action,
                            Some(RowAction::CycleTheme),
                            crate::theme::current().name,
                            Some(crate::theme::current().description.to_owned()),
                            false,
                        ),
                        SettingsRow::new(
                            "Read-only",
                            RowKind::Toggle,
                            Some(RowAction::ToggleReadOnly),
                            "",
                            None,
                            self.read_only,
                        ),
                    ],
                },
            ],
            buttons: vec![
                SettingsRow::new(
                    "Save",
                    RowKind::Action,
                    Some(RowAction::Save),
                    "",
                    None,
                    false,
                ),
                SettingsRow::new(
                    "Cancel",
                    RowKind::Action,
                    Some(RowAction::Cancel),
                    "",
                    None,
                    false,
                ),
            ],
        }
    }

    /// The usage ring for the Context limit row (e.g. `▕▏ 3% used`).
    fn usage_hint(&self) -> Option<String> {
        let (used, total) = self.usage?;
        if total == 0 {
            return None;
        }
        let pct = used * 100 / total;
        let ring = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "▕"][pct / 12];
        Some(format!("{ring}▏ {pct}% used"))
    }

    /// The status line under the Web search row (the [Test] probe report).
    fn search_status_line(&self) -> String {
        if self.search_probe.is_some() {
            return "↳ ⟳ probing…".to_owned();
        }
        match &self.search_status {
            Some((_, ProbeOutcome::Up { sample })) => format!("↳ ✓ {sample}"),
            Some((_, ProbeOutcome::JsonBlocked { fix })) => {
                format!("↳ ⚠ JSON API blocked (403) — {fix}")
            }
            Some((_, ProbeOutcome::Down { reason })) => format!("↳ ✗ {reason}"),
            None => String::new(),
        }
    }

    /// The final config on Save (the wizard's conventions: the env key
    /// resolves an empty field, the typed context limit is parsed; a
    /// Disabled mode is saved as-is).
    #[must_use]
    fn final_config(&self) -> Config {
        let mut config = self.draft.clone();
        if config.llm.mode == LlmMode::Disabled {
            return config;
        }
        config.llm.api_key = resolve_api_key(&config.llm.api_key, self.env_api_key.as_deref());
        config.llm.context_size = context_text_to_u64(&self.context_text);
        config
    }

    /// The Save outcome.
    #[must_use]
    fn save_outcome(&self) -> SettingsOutcome {
        SettingsOutcome::Saved {
            config: self.final_config(),
            read_only: self.read_only,
        }
    }

    // ── Keyboard ──

    /// The focusable flat rows (the rows with an action).
    fn focusable_rows(&self) -> Vec<usize> {
        self.model()
            .flat_rows()
            .into_iter()
            .enumerate()
            .filter(|(_, row)| row.action.is_some())
            .map(|(i, _)| i)
            .collect()
    }

    /// Move the focus by a delta over the focusable rows (wrapping) and keep
    /// it visible (scrolling on short terminals).
    fn move_focus(&mut self, delta: isize) {
        let rows = self.focusable_rows();
        if rows.is_empty() {
            return;
        }
        let pos = rows.iter().position(|r| *r == self.focus).unwrap_or(0);
        let next = (pos as isize + delta).rem_euclid(rows.len() as isize) as usize;
        self.focus = rows[next];
        self.ensure_visible(self.focus);
    }

    /// Jump to the first focusable row of the next/previous section (Tab /
    /// Shift+Tab).
    fn jump_section(&mut self, delta: isize) {
        let model = self.model();
        let rows = model.flat_rows();
        let mut section_starts: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        for (si, section) in model.sections.iter().enumerate() {
            section_starts.push((si, start));
            start += section.rows.len();
        }
        let cur_section = section_starts
            .iter()
            .rev()
            .find(|&(_, s)| self.focus >= *s)
            .map(|(si, _)| *si)
            .unwrap_or(0);
        let mut s = cur_section as isize + delta;
        while (0..section_starts.len() as isize).contains(&s) {
            let (si, row_start) = section_starts[s as usize];
            let end = section_starts
                .iter()
                .find(|(x, _)| *x == si + 1)
                .map(|&(_, e)| e)
                .unwrap_or(rows.len());
            if let Some(first) = rows
                .iter()
                .enumerate()
                .take(end)
                .skip(row_start)
                .find(|(_, row)| row.action.is_some())
            {
                self.focus = first.0;
                self.ensure_visible(self.focus);
                return;
            }
            s += delta;
        }
    }

    /// Keep the focused row visible (adjust the scroll when it is not).
    fn ensure_visible(&mut self, row: usize) {
        let model = self.model();
        let items = model.content_items();
        let Some(item_idx) = items
            .iter()
            .position(|item| matches!(item, ContentItem::Row(r) if *r == row))
        else {
            return;
        };
        let (_, height) = self.size;
        let lay = layout::layout(self.size.0, height, &model, self.scroll);
        if lay.row_rects.get(row).is_some_and(|rect| rect.is_some()) {
            return;
        }
        let viewport_h = height.saturating_sub(5);
        if item_idx < self.scroll as usize {
            self.scroll = item_idx as u16;
        } else {
            self.scroll = (item_idx as u16).saturating_sub(viewport_h.saturating_sub(1));
        }
    }

    /// Activate the focused row (Enter). Returns the outcome when the panel
    /// is over (Save / Cancel).
    fn activate(&mut self, row: usize) -> Option<SettingsOutcome> {
        let action = self.model().flat_rows()[row].action;
        match action {
            Some(RowAction::ToggleAi) => {
                // ON ⇄ OFF: a Disabled mode turns ON as OpenAiCompatible;
                // any enabled mode turns OFF (Native is preserved as an
                // "on" state, like the wizard's toggle).
                self.draft.llm.mode = match self.draft.llm.mode {
                    LlmMode::Disabled => LlmMode::OpenAiCompatible,
                    _ => LlmMode::Disabled,
                };
                None
            }
            Some(RowAction::EditModel) => {
                self.editing = Some(EditTarget::Model);
                None
            }
            Some(RowAction::EditApiKey) => {
                self.editing = Some(EditTarget::ApiKey);
                None
            }
            Some(RowAction::EditContext) => {
                self.editing = Some(EditTarget::Context);
                None
            }
            Some(RowAction::ToggleSearch) => {
                self.draft.tools.searxng.enabled = !self.draft.tools.searxng.enabled;
                if self.draft.tools.searxng.enabled && !self.draft.tools.searxng.managed {
                    self.draft
                        .tools
                        .searxng
                        .base_url
                        .get_or_insert_with(|| searxng::DEFAULT_LOCAL_URL.to_owned());
                }
                None
            }
            Some(RowAction::ToggleJournal) => {
                self.draft.tools.journal.enabled = !self.draft.tools.journal.enabled;
                None
            }
            Some(RowAction::SetupSearxng) => {
                let candidates = searxng::candidates(&self.draft);
                self.searxng = Some(SearxngSetup::starting_detection(candidates));
                self.subflow_hovered = None;
                self.subflow_scroll = 0;
                None
            }
            Some(RowAction::CycleTheme) => {
                // Task 048: cycle the palette and repaint immediately, so the
                // panel itself is the preview.
                let themes = crate::theme::THEMES;
                let next = (crate::theme::active_index() + 1) % themes.len();
                self.draft.ui.theme = themes[next].name.to_owned();
                crate::theme::set_by_name(&self.draft.ui.theme);
                None
            }
            Some(RowAction::ToggleReadOnly) => {
                self.read_only = !self.read_only;
                None
            }
            Some(RowAction::Save) => Some(self.save_outcome()),
            Some(RowAction::Cancel) => Some(SettingsOutcome::Cancelled),
            None => None,
        }
    }

    /// Translate a key press. Returns the outcome when the panel is over
    /// (Save / Cancel / Esc) or the app should quit (Ctrl+Q).
    #[must_use]
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return Some(SettingsOutcome::Quit);
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(SettingsOutcome::Cancelled);
        }

        // While the sub-flow is open, it owns the keyboard.
        if self.searxng.is_some() {
            return self.handle_subflow_key(key);
        }

        // Edit mode owns the keys (the wizard's field-editing conventions).
        if let Some(target) = self.editing {
            match key.code {
                KeyCode::Enter => self.commit_edit(target),
                KeyCode::Esc => self.editing = None,
                KeyCode::Backspace => self.edit_pop(target),
                KeyCode::Char(c) if target != EditTarget::Context || c.is_ascii_digit() => {
                    self.edit_push(target, c)
                }
                _ => {}
            }
            return None;
        }

        match key.code {
            KeyCode::Up => self.move_focus(-1),
            KeyCode::Down => self.move_focus(1),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => self.jump_section(-1),
            KeyCode::Tab => self.jump_section(1),
            KeyCode::Enter => return self.activate(self.focus),
            // Esc cancels: nothing is saved.
            KeyCode::Esc => return Some(SettingsOutcome::Cancelled),
            _ => {}
        }
        None
    }

    /// Push a char into the edited field.
    fn edit_push(&mut self, target: EditTarget, c: char) {
        match target {
            EditTarget::Model => self.draft.llm.model.push(c),
            EditTarget::ApiKey => self.draft.llm.api_key.push(c),
            EditTarget::Context => self.context_text.push(c),
            EditTarget::SearchUrl => self
                .draft
                .tools
                .searxng
                .base_url
                .get_or_insert_with(String::new)
                .push(c),
        }
    }

    /// Pop a char from the edited field.
    fn edit_pop(&mut self, target: EditTarget) {
        match target {
            EditTarget::Model => {
                self.draft.llm.model.pop();
            }
            EditTarget::ApiKey => {
                self.draft.llm.api_key.pop();
            }
            EditTarget::Context => {
                self.context_text.pop();
            }
            EditTarget::SearchUrl => {
                if let Some(url) = &mut self.draft.tools.searxng.base_url {
                    url.pop();
                }
            }
        }
    }

    /// Commit an edited field (Enter): the Web search URL is probed before
    /// it is accepted (task 026 — a bad URL never silently "saves ok").
    fn commit_edit(&mut self, target: EditTarget) {
        self.editing = None;
        if target == EditTarget::SearchUrl {
            let Some(url) = self.draft.tools.searxng.base_url.clone() else {
                return;
            };
            if !url.trim().is_empty() {
                self.draft.tools.searxng.base_url = Some(searxng::normalize(&url));
                self.start_search_probe();
            }
        }
    }

    // ── SearXNG sub-flow (the shared state machine, panel skin) ──

    /// Close the sub-flow: focus lands back on the "Set up SearXNG…" row.
    fn close_subflow(&mut self) {
        self.searxng = None;
        self.subflow_hovered = None;
        let row = self
            .model()
            .flat_rows()
            .iter()
            .position(|row| row.action == Some(RowAction::SetupSearxng));
        if let Some(r) = row {
            self.focus = r;
            self.ensure_visible(r);
        }
    }

    /// Translate a sub-flow key into the shared intent and apply it.
    fn handle_subflow_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        if key.code == KeyCode::Esc {
            // In the connect screen Esc steps back to the mode screen; every
            // other phase leaves the sub-flow.
            if matches!(
                self.searxng.as_ref().map(|setup| &setup.phase),
                Some(SetupPhase::Connect { .. })
            ) {
                self.apply_subflow_intent(SetupIntent::Back);
            } else {
                self.close_subflow();
            }
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let skip = matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S'));
        let intent = match self.searxng.as_ref().map(|setup| &setup.phase) {
            Some(SetupPhase::Detecting) => {
                if skip {
                    SetupIntent::Skip
                } else {
                    SetupIntent::Noop
                }
            }
            Some(SetupPhase::Mode { .. }) => match key.code {
                KeyCode::Up => SetupIntent::MoveFocus(-1),
                KeyCode::Down => SetupIntent::MoveFocus(1),
                KeyCode::Enter => SetupIntent::Activate,
                _ if skip => SetupIntent::Skip,
                _ => SetupIntent::Noop,
            },
            Some(SetupPhase::Connect { focus, .. }) => {
                if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
                    SetupIntent::Test
                } else if ctrl && skip {
                    SetupIntent::Skip
                } else {
                    match key.code {
                        KeyCode::Up | KeyCode::Down | KeyCode::Tab => SetupIntent::MoveFocus(1),
                        KeyCode::Enter => SetupIntent::Activate,
                        KeyCode::Backspace => SetupIntent::Backspace,
                        KeyCode::Char(c) => match focus {
                            ConnectField::Port if !c.is_ascii_digit() => SetupIntent::Noop,
                            _ => SetupIntent::Input(c),
                        },
                        _ => SetupIntent::Noop,
                    }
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
        };
        self.apply_subflow_intent(intent);
        None
    }

    /// Apply a shared intent to the sub-flow (keys and mouse share this path
    /// — one state machine).
    fn apply_subflow_intent(&mut self, intent: SetupIntent) {
        let Some(setup) = self.searxng.as_mut() else {
            return;
        };
        let action = searxng::setup_handle(setup, &mut self.draft, intent);
        match action {
            SetupHostAction::None => {}
            SetupHostAction::Close => self.close_subflow(),
            SetupHostAction::StartPrivate { dir } => {
                let progress = setup
                    .progress
                    .clone()
                    .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
                match SearxngSidecar::new() {
                    Some(sidecar) => {
                        (self.install_fn)(sidecar, progress.clone());
                        if let Some(setup) = self.searxng.as_mut() {
                            setup.progress = Some(progress);
                            setup.phase = SetupPhase::Installing {
                                stage: None,
                                detail: "starting…".to_owned(),
                            };
                        }
                    }
                    None => {
                        if let Some(setup) = self.searxng.as_mut() {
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
            SetupHostAction::TestConnect { url } => {
                if let Some(setup) = self.searxng.as_mut() {
                    searxng::start_connect_test(setup, url);
                }
            }
        }
    }

    /// Click on a mode option: sync the machine's focus to it, then activate.
    fn subflow_click_option(&mut self, option: usize) {
        if let Some(setup) = self.searxng.as_mut() {
            if let SetupPhase::Mode { found, focus, .. } = &setup.phase {
                let count = searxng::mode_options(found.as_ref()).len().max(1);
                if *focus != option {
                    let delta = (option as isize - *focus as isize).rem_euclid(count as isize);
                    searxng::setup_handle(setup, &mut self.draft, SetupIntent::MoveFocus(delta));
                }
            }
        }
        self.apply_subflow_intent(SetupIntent::Activate);
    }

    // ── Mouse ──

    /// Translate a mouse event. Returns [`MouseResult::Exit`] when the panel
    /// is over; [`MouseResult::Unchanged`] when no repaint is needed (a hover
    /// over the same target — the topbar dirty-repaint convention).
    #[must_use]
    pub fn handle_mouse(&mut self, event: &MouseEvent) -> MouseResult {
        if self.searxng.is_some() {
            return self.handle_subflow_mouse(event);
        }
        let model = self.model();
        let lay = layout::layout(self.size.0, self.size.1, &model, self.scroll);
        match event.kind {
            MouseEventKind::ScrollUp => {
                self.scroll = self.scroll.saturating_sub(3);
                MouseResult::Changed
            }
            MouseEventKind::ScrollDown => {
                self.scroll = self.scroll.saturating_add(3);
                MouseResult::Changed
            }
            MouseEventKind::Down(MouseButton::Left) => {
                match lay.hit_test(event.column, event.row) {
                    HitTarget::Test => {
                        self.start_search_probe();
                        MouseResult::Changed
                    }
                    HitTarget::Save => MouseResult::Exit(self.save_outcome()),
                    HitTarget::Cancel => MouseResult::Exit(SettingsOutcome::Cancelled),
                    HitTarget::Row(r) => {
                        // Click = focus + activate (the key equivalent is ↑/↓ +
                        // Enter).
                        self.focus = r;
                        match self.activate(r) {
                            Some(outcome) => MouseResult::Exit(outcome),
                            None => MouseResult::Changed,
                        }
                    }
                    HitTarget::None => MouseResult::Unchanged,
                }
            }
            MouseEventKind::Moved => {
                let hovered = lay.hover(event.column, event.row);
                if hovered != self.hovered {
                    self.hovered = hovered;
                    MouseResult::Changed
                } else {
                    MouseResult::Unchanged
                }
            }
            _ => MouseResult::Unchanged,
        }
    }

    /// Translate a mouse event while the sub-flow is open.
    fn handle_subflow_mouse(&mut self, event: &MouseEvent) -> MouseResult {
        let Some(setup) = self.searxng.clone() else {
            return MouseResult::Unchanged;
        };
        let lines = subflow::build_lines(&setup);
        let lay = subflow::layout_subflow(self.size.0, self.size.1, &lines, self.subflow_scroll);
        match event.kind {
            MouseEventKind::ScrollUp => {
                self.subflow_scroll = self.subflow_scroll.saturating_sub(2);
                MouseResult::Changed
            }
            MouseEventKind::ScrollDown => {
                self.subflow_scroll = self.subflow_scroll.saturating_add(2);
                MouseResult::Changed
            }
            MouseEventKind::Down(MouseButton::Left) => {
                match lay.hit_test(&lines, event.column, event.row) {
                    subflow::SubflowHit::Cancel => {
                        self.close_subflow();
                        MouseResult::Changed
                    }
                    // The skip row: same effect as `s`.
                    subflow::SubflowHit::Skip => {
                        self.apply_subflow_intent(SetupIntent::Skip);
                        MouseResult::Changed
                    }
                    // An option row: click = focus + activate (the key
                    // equivalent is ↑/↓ + Enter).
                    subflow::SubflowHit::Option(i) => {
                        self.subflow_hovered = None;
                        self.subflow_click_option(i);
                        MouseResult::Changed
                    }
                    // A connect field: clicking it focuses it.
                    subflow::SubflowHit::Field(i) => {
                        let focused = match &self.searxng.as_ref().map(|s| &s.phase) {
                            Some(SetupPhase::Connect { focus, .. }) => match focus {
                                ConnectField::Address => 0,
                                ConnectField::Port => 1,
                            },
                            _ => i,
                        };
                        if focused != i {
                            self.apply_subflow_intent(SetupIntent::MoveFocus(1));
                        }
                        MouseResult::Changed
                    }
                    subflow::SubflowHit::None => MouseResult::Unchanged,
                }
            }
            MouseEventKind::Moved => {
                let hit = lay.hit_test(&lines, event.column, event.row);
                let hovered = match hit {
                    subflow::SubflowHit::Option(i) => Some(i),
                    _ => None,
                };
                if hovered != self.subflow_hovered {
                    self.subflow_hovered = hovered;
                    MouseResult::Changed
                } else {
                    MouseResult::Unchanged
                }
            }
            _ => MouseResult::Unchanged,
        }
    }

    // ── Background reports ──

    /// Whether a background probe/install is in flight (the modal loop
    /// repaints at the poll cadence while this is true).
    #[must_use]
    pub fn in_flight(&self) -> bool {
        self.search_probe.is_some() || searxng::setup_in_flight(&self.searxng)
    }

    /// Apply the background threads' reports (the modal loop calls this every
    /// iteration; a no-op while nothing runs).
    pub fn tick(&mut self) {
        if let Some(progress) = self.search_probe.clone() {
            if let Ok(report) = progress.lock() {
                if report.done {
                    let outcome = report.outcome.clone();
                    self.search_status = outcome.clone();
                    self.search_probe = None;
                    // A URL that answered the JSON API *is* the configured
                    // instance (DC-037): the tool is on and connected, not
                    // managed — exactly what the wizard's tested connect does.
                    if matches!(outcome, Some((_, ProbeOutcome::Up { .. }))) {
                        self.draft.tools.searxng.enabled = true;
                        self.draft.tools.searxng.managed = false;
                    }
                }
            }
        }
        if let Some(setup) = self.searxng.as_mut() {
            searxng::setup_tick(setup, &mut self.draft);
        }
    }

    /// Start the inline Web-search [Test] probe (a background thread reports
    /// through [`InlineProbe`]).
    fn start_search_probe(&mut self) {
        let Some(url) = self.draft.tools.searxng.base_url.clone() else {
            return;
        };
        if url.trim().is_empty() {
            return;
        }
        let normalized = searxng::normalize(&url);
        let progress = Arc::new(Mutex::new(InlineProbe::default()));
        self.search_status = None;
        self.search_probe = Some(progress.clone());
        std::thread::spawn(move || {
            let outcome = searxng::probe(&normalized);
            if let Ok(mut report) = progress.lock() {
                report.outcome = Some((normalized, outcome));
                report.done = true;
            }
        });
    }

    // ── Rendering ──

    /// The row currently being edited (its flat index's action).
    fn editing_row(&self, r: usize) -> bool {
        let Some(target) = self.editing else {
            return false;
        };
        let action = match target {
            EditTarget::Model => RowAction::EditModel,
            EditTarget::ApiKey => RowAction::EditApiKey,
            EditTarget::Context => RowAction::EditContext,
            EditTarget::SearchUrl => RowAction::ToggleSearch,
        };
        self.model().flat_rows()[r].action == Some(action)
    }

    /// Paint the panel (the main view, or the SearXNG sub-flow while open).
    pub fn render(&mut self, f: &mut Frame) {
        let area = f.area();
        self.size = (area.width, area.height);
        paint_background(f);

        if let Some(setup) = &self.searxng {
            let lines = subflow::build_lines(setup);
            let lay = subflow::layout_subflow(area.width, area.height, &lines, self.subflow_scroll);
            subflow::render_subflow(f, setup, &lines, &lay, self.subflow_hovered);
            return;
        }

        let model = self.model();
        let rows = model.flat_rows();
        let lay = layout::layout(area.width, area.height, &model, self.scroll);
        draw(
            f,
            2,
            0,
            "basher — settings",
            Style::default().fg(theme::ansi(15)).bold(),
        );
        let items = model.content_items();
        for (i, item) in items.iter().enumerate() {
            let Some(y) = lay.item_y[i] else {
                continue;
            };
            match item {
                ContentItem::Title(si) => draw(
                    f,
                    2,
                    y,
                    &model.sections[*si].title,
                    Style::default().fg(theme::ansi(15)).bold(),
                ),
                ContentItem::Gap => {}
                ContentItem::Row(r) => self.render_row(f, &rows, &lay, *r, y),
            }
        }
        if let Some(first) = model.first_button() {
            let save_style = if self.focus == first {
                focused_style()
            } else {
                Style::default().fg(theme::ansi(15)).bold()
            };
            let cancel_style = if self.focus == first + 1 {
                focused_style()
            } else {
                Style::default().fg(theme::ansi(15)).bold()
            };
            draw(f, lay.save_rect.x, lay.save_rect.y, "[ Save ]", save_style);
            draw(
                f,
                lay.cancel_rect.x,
                lay.cancel_rect.y,
                "[ Cancel ]",
                cancel_style,
            );
        }
        draw(
            f,
            2,
            lay.hint_y,
            "↑/↓ move · Enter edit · Tab next section · click anything · Esc = cancel (nothing saved)",
            dim_style(),
        );
    }

    /// Paint one row of the main view (the layout model is the single source
    /// of geometry).
    fn render_row(&self, f: &mut Frame, rows: &[SettingsRow], lay: &PanelLayout, r: usize, y: u16) {
        let row = &rows[r];
        let focused = self.focus == r;
        let is_hovered = self.hovered == Some(r);
        let is_info = row.kind == RowKind::Info;
        let base = if is_info {
            dim_style()
        } else if focused || is_hovered {
            focused_style()
        } else {
            plain_style()
        };
        draw(f, 2, y, if focused { ">" } else { " " }, base);
        draw(f, 4, y, &row.label, base);
        match row.kind {
            RowKind::Toggle => {
                let chip = if row.on { "[ ON ]" } else { "[ OFF ]" };
                let mut chip_style = if row.on {
                    Style::default().fg(theme::ansi(2))
                } else {
                    dim_style()
                };
                if focused || is_hovered {
                    chip_style = chip_style.add_modifier(Modifier::REVERSED);
                }
                draw(f, lay.value_x, y, chip, chip_style);
                if !row.value.is_empty() {
                    draw(f, lay.value_x + 8, y, &row.value, base);
                }
            }
            RowKind::Text => {
                draw(f, lay.value_x, y, &row.value, base);
                let value_end = lay.value_x + row.value.chars().count() as u16;
                if self.editing_row(r) {
                    draw(f, value_end, y, "▏", base);
                }
                if let Some(hint) = &row.hint {
                    draw(f, value_end.saturating_add(2), y, hint, dim_style());
                }
            }
            RowKind::Action => {
                if let Some(hint) = &row.hint {
                    draw(f, lay.value_x, y, hint, dim_style());
                }
            }
            RowKind::Info => {
                if !row.value.is_empty() {
                    draw(f, lay.value_x, y, &row.value, base);
                }
                if let Some(hint) = &row.hint {
                    let value_end = lay.value_x + row.value.chars().count() as u16;
                    draw(f, value_end.saturating_add(1), y, hint, dim_style());
                }
            }
        }
        // The [Test] button rides the Web search row's right edge.
        if lay.test_row == Some(r) {
            if let Some(rect) = lay.test_rect {
                draw(
                    f,
                    rect.x,
                    rect.y,
                    "[Test]",
                    Style::default().fg(theme::ansi(6)).bold(),
                );
            }
        }
    }
}

/// The modal event loop (the wizard modal's pattern): a Poll-aware loop that
/// handles Key + Mouse + Resize, repaints on change, and ticks at the poll
/// cadence while a background probe/install is in flight.
pub fn run_modal(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    prefill: &Config,
    read_only: bool,
    usage: Option<(usize, usize)>,
    terminal_status: Option<u16>,
) -> Result<SettingsOutcome, AppError> {
    let mut panel = SettingsPanel::new(prefill.clone(), read_only, usage, terminal_status);
    terminal.draw(|f| panel.render(f))?;
    loop {
        // The driving terminal can disappear while the panel is open (a
        // scripted driver that exited): quit cleanly instead of spinning on
        // the hung-up tty.
        if liveness::lost() {
            return Ok(SettingsOutcome::Quit);
        }
        let in_flight = panel.in_flight();
        let event = if in_flight {
            // In flight: poll so the progress repaints ~10 times a second
            // even without input (the wizard modal's pattern).
            match event::poll(MODAL_POLL_TIMEOUT).map_err(AppError::Io)? {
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
                    terminal.resize(Rect::new(0, 0, w, h))?;
                }
                Event::Key(key) => {
                    if let Some(outcome) = panel.handle_key(key) {
                        return Ok(outcome);
                    }
                }
                Event::Mouse(mouse) => match panel.handle_mouse(&mouse) {
                    MouseResult::Unchanged => {}
                    MouseResult::Changed => {}
                    MouseResult::Exit(outcome) => return Ok(outcome),
                },
                _ => {}
            }
        }
        panel.tick();
        // Draw every iteration (the wizard modal's pattern): a key press,
        // a mouse change, a tick, or an in-flight poll timeout can all
        // change the frame. The draw is a buffer diff — idle cost is tiny.
        terminal.draw(|f| panel.render(f))?;
    }
}

// ── Small render helpers (the wizard modal's conventions) ──

/// Fill the whole screen with the background color.
fn paint_background(f: &mut Frame) {
    let area = f.area();
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::bg()));
}

/// A one-line text draw (clipped at the screen edge, never panics).
fn draw(f: &mut Frame, x: u16, y: u16, text: &str, style: Style) {
    let area = f.area();
    if y >= area.height || x >= area.width {
        return;
    }
    f.buffer_mut()
        .set_stringn(x, y, text, area.width.saturating_sub(x) as usize, style);
}

/// The focused/hovered style (reversed — the topbar hover convention).
fn focused_style() -> Style {
    Style::default()
        .fg(theme::ansi(15))
        .add_modifier(Modifier::REVERSED)
}

/// The plain text style.
fn plain_style() -> Style {
    Style::default().fg(theme::fg())
}

/// The dim (secondary text) style.
fn dim_style() -> Style {
    Style::default().fg(theme::ansi(8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn test_config() -> Config {
        let mut config = Config::default();
        config.llm.api_key = "sk-test".to_owned();
        config.llm.model = "glm".to_owned();
        config.llm.context_size = 8000;
        config.tools.searxng.enabled = true;
        config.tools.searxng.base_url = Some("http://localhost:8888".to_owned());
        config
    }

    fn panel() -> SettingsPanel {
        SettingsPanel::new(test_config(), false, Some((240, 8000)), None)
    }

    /// The buffer as row-joined text (a substring that spans cells lives in
    /// one row, so rows are joined without a separator between cells).
    fn buffer_text(buf: &ratatui::buffer::Buffer, width: u16, height: u16) -> String {
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn press(panel: &mut SettingsPanel, code: KeyCode) -> Option<SettingsOutcome> {
        panel.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// A mouse event at a position (the crossterm struct is not constructible
    /// via a constructor in this version — public fields it is).
    fn mouse_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// Navigate (arrows only) to the row with this action, then Enter.
    /// (Exit edit mode and the sub-flow first — while either is open, the
    /// arrows belong to it, not to the panel.)
    fn enter_on_action(panel: &mut SettingsPanel, action: RowAction) -> Option<SettingsOutcome> {
        if panel.editing.is_some() || panel.searxng.is_some() {
            press(panel, KeyCode::Esc);
        }
        let rows = panel.model().flat_rows();
        let target = rows
            .iter()
            .position(|row| row.action == Some(action))
            .expect("row exists");
        for _ in 0..rows.len() {
            if panel.focus == target {
                break;
            }
            press(panel, KeyCode::Down);
        }
        assert_eq!(panel.focus, target);
        press(panel, KeyCode::Enter)
    }

    #[test]
    fn esc_cancels_and_ctrl_q_quits() {
        let mut p = panel();
        assert_eq!(
            press(&mut p, KeyCode::Esc),
            Some(SettingsOutcome::Cancelled)
        );
        let mut p = panel();
        assert_eq!(
            p.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            Some(SettingsOutcome::Quit)
        );
    }

    #[test]
    fn save_returns_the_final_config_and_read_only() {
        let mut p = panel();
        p.read_only = true;
        p.context_text = "16000".to_owned();
        let outcome = enter_on_action(&mut p, RowAction::Save);
        match outcome {
            Some(SettingsOutcome::Saved { config, read_only }) => {
                assert!(read_only);
                assert_eq!(config.llm.context_size, 16000);
                assert_eq!(config.llm.api_key, "sk-test");
            }
            other => panic!("expected Saved, got {other:?}"),
        }
    }

    #[test]
    fn cancel_discards_the_draft() {
        let mut p = panel();
        p.draft.llm.model = "changed".to_owned();
        let outcome = enter_on_action(&mut p, RowAction::Cancel);
        assert_eq!(outcome, Some(SettingsOutcome::Cancelled));
    }

    #[test]
    fn toggles_flip_their_state() {
        let mut p = panel();
        enter_on_action(&mut p, RowAction::ToggleAi);
        assert_eq!(p.draft.llm.mode, LlmMode::Disabled);
        enter_on_action(&mut p, RowAction::ToggleAi);
        assert_eq!(p.draft.llm.mode, LlmMode::OpenAiCompatible);

        enter_on_action(&mut p, RowAction::ToggleSearch);
        assert!(!p.draft.tools.searxng.enabled);
        enter_on_action(&mut p, RowAction::ToggleSearch);
        assert!(p.draft.tools.searxng.enabled);

        enter_on_action(&mut p, RowAction::ToggleReadOnly);
        assert!(p.read_only);
    }

    #[test]
    fn text_editing_follows_the_wizard_conventions() {
        let mut p = panel();
        enter_on_action(&mut p, RowAction::EditModel);
        assert_eq!(p.editing, Some(EditTarget::Model));
        for c in "x".chars() {
            press(&mut p, KeyCode::Char(c));
        }
        assert_eq!(p.draft.llm.model, "glmx");
        press(&mut p, KeyCode::Backspace);
        assert_eq!(p.draft.llm.model, "glm");
        press(&mut p, KeyCode::Enter);
        assert_eq!(p.editing, None);

        // The context limit only accepts digits.
        enter_on_action(&mut p, RowAction::EditContext);
        press(&mut p, KeyCode::Char('a'));
        press(&mut p, KeyCode::Char('7'));
        assert_eq!(p.context_text, "80007");
        press(&mut p, KeyCode::Esc);
        assert_eq!(p.editing, None);
    }

    #[test]
    fn tab_jumps_between_sections() {
        let mut p = panel();
        assert_eq!(p.focus, 0); // Mode (AI)
        press(&mut p, KeyCode::Tab);
        // First focusable row of Tools: Web search (Open Terminal is Info).
        let rows = p.model().flat_rows();
        let web = rows
            .iter()
            .position(|r| r.action == Some(RowAction::ToggleSearch))
            .expect("web search row");
        assert_eq!(p.focus, web);
        // Behavior's first focusable row is the theme (task 048), then
        // read-only. Assert on the focused row's *action* rather than its
        // index, so adding a row cannot silently shift the expectation.
        let focused = |p: &SettingsPanel| {
            p.model()
                .flat_rows()
                .get(p.focus)
                .and_then(|row| row.action)
        };
        press(&mut p, KeyCode::Tab);
        assert_eq!(focused(&p), Some(RowAction::CycleTheme));
        // Shift+Tab goes back to the Tools section.
        let _ = p.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(focused(&p), Some(RowAction::ToggleSearch));
        let _ = web;
    }

    #[test]
    fn mouse_clicks_have_key_equivalents() {
        // Every RowAction is reachable by keys (the parity requirement):
        // navigating with arrows alone must be able to land on each of them.
        let mut p = panel();
        for action in [
            RowAction::ToggleAi,
            RowAction::EditModel,
            RowAction::EditApiKey,
            RowAction::EditContext,
            RowAction::ToggleSearch,
            RowAction::SetupSearxng,
            RowAction::ToggleReadOnly,
            RowAction::Save,
            RowAction::Cancel,
        ] {
            // enter_on_action navigates with Down only and lands on the row.
            let _ = enter_on_action(&mut p, action);
        }
    }

    #[test]
    fn mouse_hover_only_repaints_on_target_change() {
        let mut p = panel();
        p.size = (80, 24);
        let model = p.model();
        let lay = layout::layout(80, 24, &model, 0);
        let rect = lay.row_rects[0].expect("row visible");
        let event = mouse_event(MouseEventKind::Moved, rect.x + 3, rect.y);
        assert_eq!(p.handle_mouse(&event), MouseResult::Changed);
        // Same target again: no repaint.
        assert_eq!(p.handle_mouse(&event), MouseResult::Unchanged);
        // A click activates (Save button exits the panel).
        let save = mouse_event(
            MouseEventKind::Down(MouseButton::Left),
            lay.save_rect.x + 1,
            lay.save_rect.y,
        );
        match p.handle_mouse(&save) {
            MouseResult::Exit(outcome) => {
                assert!(matches!(outcome, SettingsOutcome::Saved { .. }))
            }
            other => panic!("expected Exit(Saved), got {other:?}"),
        }
    }

    #[test]
    fn subflow_opens_and_esc_returns_to_the_panel() {
        let mut p = panel();
        enter_on_action(&mut p, RowAction::SetupSearxng);
        assert!(p.searxng.is_some());
        assert!(matches!(
            p.searxng.as_ref().unwrap().phase,
            SetupPhase::Detecting
        ));
        // Esc closes the sub-flow; focus lands back on the action row.
        press(&mut p, KeyCode::Esc);
        assert!(p.searxng.is_none());
        let rows = p.model().flat_rows();
        let setup_row = rows
            .iter()
            .position(|r| r.action == Some(RowAction::SetupSearxng))
            .expect("setup row");
        assert_eq!(p.focus, setup_row);
    }

    /// A Mode-phase sub-flow for the panel tests.
    fn panel_mode(found: Option<(String, String)>) -> SearxngSetup {
        SearxngSetup::with_paths(
            SetupPhase::Mode {
                found,
                warning: None,
                focus: 0,
            },
            Some(std::path::PathBuf::from("/tmp/searxng")),
            false,
        )
    }

    #[test]
    fn a_passing_url_probe_connects_the_instance() {
        let mut p = panel();
        p.draft.tools.searxng.enabled = false;
        p.draft.tools.searxng.managed = true;
        p.draft.tools.searxng.base_url = Some("http://localhost:8888".to_owned());
        let progress = Arc::new(Mutex::new(InlineProbe {
            outcome: Some((
                "http://localhost:8888".to_owned(),
                ProbeOutcome::Up {
                    sample: "hit".to_owned(),
                },
            )),
            done: true,
        }));
        p.search_probe = Some(progress);
        p.tick();
        assert!(p.draft.tools.searxng.enabled, "a tested URL is connected");
        assert!(!p.draft.tools.searxng.managed, "and no longer managed");

        // A failing probe changes nothing.
        let mut p = panel();
        p.draft.tools.searxng.enabled = false;
        p.draft.tools.searxng.managed = true;
        let progress = Arc::new(Mutex::new(InlineProbe {
            outcome: Some((
                "http://localhost:9".to_owned(),
                ProbeOutcome::Down {
                    reason: "nothing is listening".to_owned(),
                },
            )),
            done: true,
        }));
        p.search_probe = Some(progress);
        p.tick();
        assert!(!p.draft.tools.searxng.enabled);
        assert!(
            p.draft.tools.searxng.managed,
            "a failed probe wires nothing"
        );
    }

    #[test]
    fn subflow_mode_use_found_wires_the_config() {
        let mut p = panel();
        p.searxng = Some(panel_mode(Some((
            "http://localhost:8888".to_owned(),
            "s".to_owned(),
        ))));
        press(&mut p, KeyCode::Enter); // reuse the found instance
        assert!(matches!(
            p.searxng.as_ref().unwrap().phase,
            SetupPhase::Success { .. }
        ));
        assert!(p.draft.tools.searxng.enabled);
        assert!(!p.draft.tools.searxng.managed);
        assert_eq!(
            p.draft.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
    }

    #[test]
    fn subflow_mode_off_disables_and_closes() {
        let mut p = panel();
        p.draft.tools.searxng.enabled = true;
        p.searxng = Some(panel_mode(None));
        // Options when nothing was found: 0 = connect, 1 = install, 2 = off.
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Enter);
        assert!(p.searxng.is_none(), "the sub-flow closed");
        assert!(!p.draft.tools.searxng.enabled);
    }

    #[test]
    fn subflow_skip_closes_and_disables_from_every_phase() {
        for phase in [
            SetupPhase::Detecting,
            SetupPhase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            SetupPhase::Success {
                base_url: "http://x".to_owned(),
                managed: true,
                sample: String::new(),
            },
            SetupPhase::Failed {
                message: "boom".to_owned(),
                dir: "/tmp/x".to_owned(),
            },
        ] {
            let mut p = panel();
            p.draft.tools.searxng.enabled = true;
            p.searxng = Some(SearxngSetup::with_paths(phase.clone(), None, false));
            press(&mut p, KeyCode::Char('s'));
            assert!(p.searxng.is_none(), "phase {phase:?} did not close");
            assert!(!p.draft.tools.searxng.enabled, "phase {phase:?}");
        }
    }

    #[test]
    fn subflow_connect_types_tests_and_confirms() {
        let mut p = panel();
        p.searxng = Some(SearxngSetup::with_paths(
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
        // Digits type into the port field.
        for c in "8888".chars() {
            press(&mut p, KeyCode::Char(c));
        }
        match p.searxng.as_ref().map(|s| &s.phase) {
            Some(SetupPhase::Connect { port, .. }) => assert_eq!(port, "8888"),
            other => panic!("expected Connect, got {other:?}"),
        }
        // Letters do not.
        press(&mut p, KeyCode::Char('x'));
        match p.searxng.as_ref().map(|s| &s.phase) {
            Some(SetupPhase::Connect { port, .. }) => assert_eq!(port, "8888"),
            other => panic!("expected Connect, got {other:?}"),
        }
        // Enter without a passing test disables web search and closes.
        press(&mut p, KeyCode::Enter);
        assert!(p.searxng.is_none());
        assert!(!p.draft.tools.searxng.enabled);
    }

    #[test]
    fn subflow_tick_moves_detecting_to_the_mode_screen() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            results: vec![(
                "http://localhost:8888".to_owned(),
                ProbeOutcome::Up {
                    sample: "s".to_owned(),
                },
            )],
            done: true,
            ..Default::default()
        }));
        let mut p = panel();
        p.searxng = Some(SearxngSetup::with_paths(SetupPhase::Detecting, None, false));
        if let Some(setup) = p.searxng.as_mut() {
            setup.progress = Some(progress);
        }
        p.tick();
        assert!(matches!(
            p.searxng.as_ref().map(|s| &s.phase),
            Some(SetupPhase::Mode { .. })
        ));
    }

    #[test]
    fn scroll_keeps_the_focus_visible_on_short_terminals() {
        let mut p = panel();
        p.size = (80, 12);
        // Walk the focus all the way down; after each move the focused row
        // must have a hit rect at the current scroll.
        for _ in 0..12 {
            press(&mut p, KeyCode::Down);
            let model = p.model();
            let lay = layout::layout(80, 12, &model, p.scroll);
            assert!(
                lay.row_rects[p.focus].is_some(),
                "focused row {} not visible at scroll {}",
                p.focus,
                p.scroll
            );
        }
    }
}
