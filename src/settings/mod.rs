//! The single-page settings panel (task 027; parity with the wizard — task 059,
//! DC-050).
//!
//! Later opens of the settings (`:settings`, the topbar Settings action) get
//! this panel instead of the first-run wizard: one page, sections per
//! concern (AI / Tools / Appearance / General), a section bar that doubles as
//! an at-a-glance overview, `/` search, `?` keys, explicit Save/Cancel, and a hot-reload
//! on Save (the app applies the new config without a restart — the task 026
//! `apply_config` path).
//!
//! The panel is driven by ONE pure layout model (see [`layout`]): the
//! renderer, the mouse hit-test, and the key focus walk the same
//! `PanelModel`/`PanelLayout`, so geometry is never duplicated and focus and
//! the hit-map always agree on which rows are visible.
//!
//! The sub-flows (web search, page fetching) reuse the shared state machines
//! from `crate::setup::{searxng,fetch}` — the same ones the first-run wizard
//! drives — and are re-skinned into the panel's visual language (see
//! [`subflow`]). The endpoint connection test and model picker reuse the
//! shared `crate::setup::llm` helpers, so the wizard and the panel cannot
//! drift (DC-050).

mod layout;
mod subflow;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;
use ratatui::Terminal;

use crate::config::{ApprovalPolicyConfig, BannerMode, Config, LlmMode};
use crate::error::AppError;
use crate::i18n::{t, ta};
use crate::llm::Model;
use crate::setup::fetch::{self, FetchSetup};
use crate::setup::llm as llm_probe;
use crate::setup::probe::Debounce;
use crate::setup::searxng::{
    self, ProbeOutcome, SearxngSetup, SetupHostAction, SetupIntent, SetupPhase, SetupProgress,
};
use crate::sidecar::searxng::SearxngSidecar;
use crate::sidecar::{gpu, llamacpp, release};
use crate::terminal::liveness;
use crate::theme;
use crate::widgets::combobox::Combobox;
use crate::wizard::{context_text_to_u64, resolve_api_key, AsyncJob, TestLine};

pub use layout::{
    ContentItem, HitTarget, PanelLayout, PanelModel, RowAction, RowKind, Section, SettingsRow,
};
use subflow::Subflow;

/// The outcome of the settings modal.
// `Saved` carries the whole `Config`; it is constructed once per save and
// moved straight to the app, so a box would only add indirection.
#[allow(clippy::large_enum_variant)]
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
// `Exit` carries the save outcome (and its `Config`); same trade-off as above.
#[allow(clippy::large_enum_variant)]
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
    /// The endpoint base URL (`llm.base_url`).
    Endpoint,
    Model,
    ApiKey,
    Context,
    /// The AI text width (`ui.text_width`; `0` = full width).
    TextWidth,
}

impl EditTarget {
    /// Whether the field accepts digits only (the numeric drafts).
    #[must_use]
    fn digits_only(self) -> bool {
        matches!(self, EditTarget::Context | EditTarget::TextWidth)
    }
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
    /// The config as it was when the panel opened (already resolved the same
    /// way Save resolves it), so the header can honestly say "unsaved".
    original: Config,
    /// The applied quick-filter text (empty = no filter). Rows whose label,
    /// value, or hint contain the text stay visible.
    filter: String,
    /// The `/` filter input is open (it owns the keyboard while typing).
    filter_open: bool,
    /// The `?` help overlay is open (any key closes it).
    help: bool,
    /// The context limit as typed (committed on save).
    context_text: String,
    /// The AI text width as typed (committed on save; `0` = full width).
    text_width_text: String,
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
    /// The inline Web-search [Test] probe in flight.
    search_probe: Option<Arc<Mutex<InlineProbe>>>,
    /// The last Web-search [Test] probe report.
    search_status: Option<(String, ProbeOutcome)>,
    /// The debounced, advisory connect probe of the web-search sub-flow
    /// (card 164, DC-114).
    search_debounce: Debounce,
    /// The endpoint connection test (the endpoint row's [Test] chip, and the
    /// debounced keyless reachability probe — card 164, DC-114).
    llm_test: AsyncJob<TestLine>,
    /// The base URL the last endpoint test ran against (a test never describes
    /// a URL that has since changed).
    llm_tested_for: Option<String>,
    /// The debounced, keyless reachability probe of the endpoint (card 164,
    /// DC-114): armed on commit, fired between frames.
    reach_debounce: Debounce,
    /// The endpoint's model list (the picker's source).
    models: Vec<Model>,
    /// The model fetch in flight.
    model_fetch: AsyncJob<(String, Result<Vec<Model>, String>)>,
    /// The base URL the model list was fetched for (`None` = never fetched).
    fetched_for: Option<String>,
    /// The last model-fetch failure, shown inline.
    model_error: Option<String>,
    /// Open the model dropdown as soon as the in-flight fetch lands (`d`).
    open_on_fetch: bool,
    /// The model picker's filter box.
    model_box: Combobox,
    /// Characters typed on the Model row before the model list was ready: they
    /// are replayed into the picker when the fetch lands (task 075), so typing
    /// is never swallowed while the endpoint is being listed.
    pending_model_query: String,
    /// The page-fetching [Test] probe in flight (probes the configured
    /// crawl4ai server's `/md`).
    fetch_probe: AsyncJob<Result<String, String>>,
    /// The last page-fetching [Test] report.
    fetch_status: Option<Result<String, String>>,
    /// The debounced, advisory connect probe of the page-fetching sub-flow
    /// (card 164, DC-114).
    fetch_debounce: Debounce,
    /// The open sub-flow (`None` = the main view).
    subflow: Option<Subflow>,
    /// The hovered sub-flow element (an option index).
    subflow_hovered: Option<usize>,
    /// The sub-flow scroll offset.
    subflow_scroll: u16,
    /// The live context usage (used, total) for the usage ring.
    usage: Option<(usize, usize)>,
    /// The sidecar port when the service is running (Open Terminal row).
    terminal_status: Option<u16>,
    /// The bytes in the managed-model cache (the AI section's delete row).
    cached_bytes: u64,
    /// The delete row's first Enter armed the action; a second confirms.
    delete_armed: bool,
    /// The delete row's last outcome line (`None` = nothing to report).
    delete_status: Option<String>,
    /// Reads the cache size (a function pointer so tests stay off the real
    /// cache — the `install_fn` seam's pattern).
    cache_bytes_fn: fn() -> u64,
    /// Deletes the cache (a function pointer so tests never touch the disk).
    delete_cache_fn: fn() -> Result<u64, AppError>,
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

/// The approval policy row's value (task 109, DC-096): the catalogue word for
/// the current value.
#[must_use]
fn approval_policy_label(value: ApprovalPolicyConfig) -> String {
    t(&format!("settings-approval-policy-{}", value.key()))
}

/// The approval policy row's hint: what the value means, and — for `auto` —
/// the same warning the runtime AUTO banner carries.
#[must_use]
fn approval_policy_hint(value: ApprovalPolicyConfig) -> String {
    if value.is_auto() {
        t("settings-approval-policy-auto-hint")
    } else {
        t("settings-approval-policy-hint")
    }
}

/// The `ui.language` values the Language row cycles through, in order
/// (task 078, DC-066). A new language is one entry here plus its
/// `locales/<code>/` catalogue.
const LANGUAGES: [&str; 3] = ["auto", "en", "sv"];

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
        let mut prefill = prefill;
        if prefill.llm.mode == LlmMode::Native
            && (prefill.llm.local_model.is_none() || prefill.llm.context_size == 0)
        {
            // Card 074: the prefill follows the same policy as the wizard —
            // the detected GPU picks the model and the context.
            let detection = crate::sidecar::gpu::detection();
            let choice =
                crate::sidecar::policy::choose(detection.vram_bytes(), &llamacpp::CURATED_MODELS);
            if prefill.llm.local_model.is_none() {
                prefill.llm.local_model = Some(choice.model_id.to_owned());
            }
            if prefill.llm.context_size == 0 {
                prefill.llm.context_size = choice.ctx;
            }
        }
        let context_text = if prefill.llm.context_size > 0 {
            prefill.llm.context_size.to_string()
        } else {
            String::new()
        };
        let text_width_text = prefill.ui.text_width.to_string();
        let mut model_box = Combobox::new();
        model_box.close();
        let original = prefill.clone();
        let mut panel = Self {
            draft: prefill,
            original,
            filter: String::new(),
            filter_open: false,
            help: false,
            context_text,
            text_width_text,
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
            search_debounce: Debounce::new(),
            llm_test: AsyncJob::new(),
            llm_tested_for: None,
            reach_debounce: Debounce::new(),
            models: Vec::new(),
            model_fetch: AsyncJob::new(),
            fetched_for: None,
            model_error: None,
            open_on_fetch: false,
            model_box,
            pending_model_query: String::new(),
            fetch_probe: AsyncJob::new(),
            fetch_status: None,
            fetch_debounce: Debounce::new(),
            subflow: None,
            subflow_hovered: None,
            subflow_scroll: 0,
            usage,
            terminal_status,
            cached_bytes: llamacpp::real_cached_model_bytes(),
            delete_armed: false,
            delete_status: None,
            cache_bytes_fn: llamacpp::real_cached_model_bytes,
            delete_cache_fn: llamacpp::delete_all_cached_models,
            install_fn: searxng::spawn_private_install,
            size: (80, 24),
        };
        // The marker compares against the *resolved* draft (env key included),
        // so an untouched panel never claims unsaved changes.
        panel.original = panel.final_config();
        panel
    }

    /// Replace the install spawner (tests only).
    pub fn set_install_fn(&mut self, install_fn: fn(SearxngSidecar, Arc<Mutex<SetupProgress>>)) {
        self.install_fn = install_fn;
    }

    /// Replace the model-cache readers (tests only: the real ones would touch
    /// the developer's cache). Refreshes the displayed size.
    #[cfg(test)]
    pub fn set_cache_fns(&mut self, bytes: fn() -> u64, delete: fn() -> Result<u64, AppError>) {
        self.cache_bytes_fn = bytes;
        self.delete_cache_fn = delete;
        self.cached_bytes = (self.cache_bytes_fn)();
    }

    // ── The model ──

    /// The panel model for the current state (rebuilt per frame — it is the
    /// single source of truth for the renderer, the hit-test, and the keys).
    #[must_use]
    fn model(&self) -> PanelModel {
        let ai_on = self.draft.llm.mode != LlmMode::Disabled;
        let masked = "●".repeat(self.draft.llm.api_key.len().min(16));
        let key_hint = self.env_api_key.is_some().then(|| t("settings-env-key"));
        let context_value = if self.context_text.is_empty() {
            t("settings-context-unset")
        } else {
            self.context_text.clone()
        };
        let text_width_value = {
            let trimmed = self.text_width_text.trim();
            if trimmed.is_empty() || trimmed == "0" {
                t("settings-text-width-full")
            } else {
                self.text_width_text.clone()
            }
        };
        let open_terminal_note = match self.terminal_status {
            Some(port) => ta("settings-open-terminal-port", &[("port", port.to_string())]),
            None => t("settings-open-terminal"),
        };

        // The AI section (task 075, DC-064): ONE mode row that is both the
        // on/off switch (`←/→`) and the kind chooser (`Enter`: endpoint ↔
        // local). The fields below belong to the active mode — and when the
        // assistant is off there are none, so the section stays one line instead
        // of listing settings that cannot do anything.
        let mut ai_rows = vec![SettingsRow::new(
            t("settings-ai-mode"),
            RowKind::Toggle,
            Some(RowAction::ToggleAi),
            if ai_on {
                self.mode_label()
            } else {
                String::new()
            },
            self.mode_hint(),
            ai_on,
        )];
        match self.draft.llm.mode {
            LlmMode::Native => {
                // A managed local model replaces the endpoint fields (DC-053):
                // one row for the curated model (Enter/←/→ cycles) and the
                // shared context limit.
                ai_rows.push(SettingsRow::new(
                    t("settings-local-model"),
                    RowKind::Text,
                    Some(RowAction::CycleLocalModel),
                    self.local_model_value(),
                    self.local_model_hint(),
                    false,
                ));
                // Task 094: the downloaded GGUFs live on disk until the user
                // clears them — one row, two Enters, so a multi-gigabyte cache
                // never disappears on a single stray keypress.
                ai_rows.push(SettingsRow::new(
                    t("settings-cached-models"),
                    RowKind::Action,
                    Some(RowAction::DeleteCachedModels),
                    self.cached_models_value(),
                    Some(t("settings-cached-models-hint")),
                    false,
                ));
                if self.delete_armed || self.delete_status.is_some() {
                    ai_rows.push(SettingsRow::new(
                        "",
                        RowKind::Info,
                        None,
                        self.delete_status_line(),
                        None,
                        false,
                    ));
                }
                ai_rows.push(SettingsRow::new(
                    t("settings-context-window"),
                    RowKind::Text,
                    Some(RowAction::EditContext),
                    context_value,
                    self.usage_hint(),
                    false,
                ));
            }
            LlmMode::OpenAiCompatible => {
                ai_rows.push(
                    SettingsRow::new(
                        t("settings-endpoint-url"),
                        RowKind::Text,
                        Some(RowAction::EditEndpoint),
                        self.draft.llm.base_url.clone(),
                        Some(t("settings-endpoint-hint")),
                        false,
                    )
                    .testing(),
                );
                ai_rows.push(SettingsRow::new(
                    t("settings-api-key"),
                    RowKind::Text,
                    Some(RowAction::EditApiKey),
                    masked,
                    key_hint,
                    false,
                ));
                ai_rows.push(SettingsRow::new(
                    t("settings-model"),
                    RowKind::Text,
                    Some(RowAction::EditModel),
                    self.draft.llm.model.clone(),
                    self.model_hint(),
                    false,
                ));
                ai_rows.push(SettingsRow::new(
                    t("settings-context-window"),
                    RowKind::Text,
                    Some(RowAction::EditContext),
                    context_value,
                    self.usage_hint(),
                    false,
                ));
            }
            // Off: nothing below the row — `mode_hint` says what that means
            // and how to undo it.
            LlmMode::Disabled => {}
        }
        // Ghost text (task 018) is an assistant feature, so its switch lives
        // in this section and only while the assistant is on (the `ai_on`
        // pattern the section already uses).
        if ai_on {
            ai_rows.push(SettingsRow::new(
                t("settings-ghost"),
                RowKind::Toggle,
                Some(RowAction::ToggleGhost),
                "",
                Some(t("settings-ghost-hint")),
                self.draft.ui.ghost,
            ));
        }
        if self.llm_status_visible() {
            ai_rows.push(SettingsRow::new(
                "",
                RowKind::Info,
                None,
                self.llm_status_line(),
                None,
                false,
            ));
        }

        // The Tools section (task 075, DC-064): one row per tool. The chip is
        // the switch and `Enter` opens the guided setup — the two entries that
        // used to sit next to each other ("Web search" + "Set up web search…")
        // are the same thing now. The terminal is a fixed fact, so it is a note,
        // not a row (it cannot be configured from here at all).
        let search_on = self.draft.tools.searxng.enabled;
        let search_value = if self.draft.tools.searxng.managed {
            t("settings-search-managed")
        } else {
            self.draft
                .tools
                .searxng
                .base_url
                .clone()
                .unwrap_or_default()
        };
        let search_hint = if search_on {
            Some(t("settings-search-hint-on"))
        } else {
            Some(t("settings-search-hint-off"))
        };
        let fetch_cfg = &self.draft.tools.fetch;
        let (fetch_value, fetch_hint) = if !fetch_cfg.enabled {
            (String::new(), Some(t("settings-fetch-hint-off")))
        } else if fetch_cfg.managed {
            (
                t("settings-fetch-managed"),
                Some(t("settings-fetch-managed-hint")),
            )
        } else {
            (
                t("settings-fetch-connected"),
                Some(fetch_cfg.base_url.clone().unwrap_or_default()),
            )
        };
        let mut tools_rows = vec![
            SettingsRow::new("", RowKind::Info, None, open_terminal_note, None, false),
            SettingsRow::new(
                t("settings-web-search"),
                RowKind::Toggle,
                Some(RowAction::ToggleSearch),
                search_value,
                search_hint,
                search_on,
            )
            .testing(),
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
        // The page-fetching [Test] only makes sense against a crawl4ai server
        // (a managed trafilatura has nothing to probe).
        let mut fetch_row = SettingsRow::new(
            t("settings-page-fetching"),
            RowKind::Toggle,
            Some(RowAction::ToggleFetch),
            fetch_value,
            fetch_hint,
            fetch_cfg.enabled,
        );
        let probe_able = fetch_cfg.enabled && !fetch_cfg.managed && fetch_cfg.base_url.is_some();
        if probe_able {
            fetch_row = fetch_row.testing();
        }
        tools_rows.push(fetch_row);
        if self.fetch_probe.running().is_some() || self.fetch_status.is_some() {
            tools_rows.push(SettingsRow::new(
                "",
                RowKind::Info,
                None,
                self.fetch_status_line(),
                None,
                false,
            ));
        }
        tools_rows.push(SettingsRow::new(
            t("settings-journal"),
            RowKind::Toggle,
            Some(RowAction::ToggleJournal),
            "",
            Some(t("settings-journal-hint")),
            self.draft.tools.journal.enabled,
        ));
        tools_rows.push(SettingsRow::new(
            t("settings-notes"),
            RowKind::Toggle,
            Some(RowAction::ToggleNotes),
            "",
            Some(t("settings-notes-hint")),
            self.draft.tools.notes.enabled,
        ));
        tools_rows.push(SettingsRow::new(
            t("settings-memory-cwd"),
            RowKind::Toggle,
            Some(RowAction::ToggleMemory),
            "",
            Some(t("settings-memory-hint")),
            self.draft.tools.memory.same_cwd_only,
        ));

        // Appearance (task 097, DC-084). Last comes the animation block: the
        // master switch and, while it is on, one switch per registered effect.
        // The per-effect rows come from `anim::EFFECTS`, so an effect's switch
        // appears the moment its registration row and config field land —
        // there is nothing to add here.
        let mut appearance_rows = vec![
            SettingsRow::new(
                t("settings-theme"),
                RowKind::Action,
                Some(RowAction::CycleTheme),
                crate::theme::current().name,
                Some(theme_hint()),
                false,
            ),
            SettingsRow::new(
                crate::i18n::t("settings-language"),
                RowKind::Action,
                Some(RowAction::CycleLanguage),
                language_label(&self.draft.ui.language),
                Some(crate::i18n::t("settings-language-hint")),
                false,
            ),
            SettingsRow::new(
                t("settings-splash"),
                RowKind::Toggle,
                Some(RowAction::ToggleSplash),
                "",
                Some(t("settings-splash-hint")),
                self.draft.ui.splash,
            ),
            SettingsRow::new(
                t("settings-startup-banner"),
                RowKind::Action,
                Some(RowAction::CycleBanner),
                banner_label(self.draft.ui.banner),
                Some(t("settings-banner-hint")),
                false,
            ),
            SettingsRow::new(
                t("settings-text-width"),
                RowKind::Text,
                Some(RowAction::EditTextWidth),
                text_width_value,
                Some(t("settings-text-width-hint")),
                false,
            ),
            SettingsRow::new(
                t("settings-animations"),
                RowKind::Toggle,
                Some(RowAction::ToggleAnimations),
                "",
                Some(t("settings-animations-hint")),
                self.draft.ui.animations,
            ),
        ];
        // The per-effect switches are only meaningful while the master is on
        // (the AI-mode rows' pattern, DC-053/DC-064): with the master off they
        // are hidden rather than shown as dead rows.
        if self.draft.ui.animations {
            for spec in &crate::anim::EFFECTS {
                let key = spec.key;
                // Two spaces indent the effect under its master switch.
                let label = format!("  {}", t(&format!("settings-animation-{key}")));
                let hint = t(&format!("settings-animation-{key}-hint"));
                appearance_rows.push(SettingsRow::new(
                    label,
                    RowKind::Toggle,
                    Some(RowAction::ToggleAnimation(key)),
                    "",
                    Some(hint),
                    self.draft.ui.animation.enabled(key),
                ));
            }
        }

        let mut model = PanelModel {
            sections: vec![
                Section {
                    title: t("settings-section-ai"),
                    rows: ai_rows,
                },
                Section {
                    title: t("settings-section-tools"),
                    rows: tools_rows,
                },
                Section {
                    title: t("settings-section-appearance"),
                    rows: appearance_rows,
                },
                Section {
                    title: t("settings-section-general"),
                    rows: vec![
                        // The approval policy (task 109, DC-096): the
                        // persistent form of `:go`. It sits with read-only
                        // because both are command-gating switches, and it
                        // carries the same warning the runtime mode does.
                        SettingsRow::new(
                            t("settings-approval-policy"),
                            RowKind::Action,
                            Some(RowAction::CycleApprovalPolicy),
                            approval_policy_label(self.draft.agent.approval_policy),
                            Some(approval_policy_hint(self.draft.agent.approval_policy)),
                            false,
                        ),
                        SettingsRow::new(
                            t("settings-read-only"),
                            RowKind::Toggle,
                            Some(RowAction::ToggleReadOnly),
                            "",
                            Some(t("settings-read-only-hint")),
                            self.read_only,
                        ),
                    ],
                },
            ],
            buttons: vec![
                SettingsRow::new(
                    t("settings-save"),
                    RowKind::Action,
                    Some(RowAction::Save),
                    "",
                    None,
                    false,
                ),
                SettingsRow::new(
                    t("settings-cancel"),
                    RowKind::Action,
                    Some(RowAction::Cancel),
                    "",
                    None,
                    false,
                ),
            ],
        };
        // The `/` quick filter keeps only the rows that match, so the panel can
        // be searched without leaving the keyboard.
        if !self.filter.is_empty() {
            let needle = self.filter.to_ascii_lowercase();
            let matches = |row: &SettingsRow| {
                row.label.to_ascii_lowercase().contains(&needle)
                    || row.value.to_ascii_lowercase().contains(&needle)
                    || row
                        .hint
                        .as_deref()
                        .is_some_and(|hint| hint.to_ascii_lowercase().contains(&needle))
            };
            for section in &mut model.sections {
                section.rows.retain(&matches);
            }
        }
        model
    }

    /// Whether the draft differs from what the panel opened with (the header's
    /// `● unsaved` marker). The comparison uses the same resolution Save uses.
    fn dirty(&self) -> bool {
        self.final_config() != self.original
    }

    /// The one-word state that follows a section title in its heading (task
    /// 075, DC-064: it used to be a separate bar that duplicated the titles).
    /// The section is identified by its fixed index (0 AI, 1 Tools, 2
    /// Appearance, 3 General) so the titles stay localizable.
    fn section_state(&self, si: usize) -> Option<String> {
        match si {
            0 => Some(match self.draft.llm.mode {
                LlmMode::OpenAiCompatible => t("settings-state-endpoint"),
                LlmMode::Native => t("settings-state-local"),
                LlmMode::Disabled => t("settings-state-off"),
            }),
            1 => {
                let mut on = 0;
                if self.draft.tools.searxng.enabled {
                    on += 1;
                }
                if self.draft.tools.fetch.enabled {
                    on += 1;
                }
                if self.draft.tools.journal.enabled {
                    on += 1;
                }
                if self.draft.tools.notes.enabled {
                    on += 1;
                }
                Some(ta("settings-state-tools-on", &[("count", on.to_string())]))
            }
            2 => Some(crate::theme::current().name.to_owned()),
            3 => Some(if self.read_only {
                t("settings-state-read-only")
            } else {
                t("settings-state-read-write")
            }),
            _ => None,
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
        Some(ta(
            "settings-usage",
            &[("ring", ring.to_string()), ("pct", pct.to_string())],
        ))
    }

    /// The footer legend: the keys that apply to the focused row (task 075).
    /// The old line was fixed and never mentioned the model picker, `Ctrl+T`, or
    /// the tool setups — the keys existed but nothing advertised them.
    fn footer_hint(&self) -> String {
        match self.focused_action() {
            Some(RowAction::EditModel) => t("settings-footer-model"),
            Some(RowAction::EditEndpoint) => t("settings-footer-endpoint"),
            Some(RowAction::ToggleSearch | RowAction::ToggleFetch) => t("settings-footer-tool"),
            Some(RowAction::ToggleAi) => t("settings-footer-ai"),
            Some(RowAction::CycleLocalModel) => t("settings-footer-local-model"),
            Some(RowAction::DeleteCachedModels) => t("settings-footer-delete-models"),
            Some(RowAction::CycleTheme | RowAction::CycleBanner | RowAction::CycleLanguage) => {
                t("settings-footer-cycle")
            }
            Some(RowAction::CycleApprovalPolicy) => t("settings-footer-cycle"),
            Some(RowAction::ToggleSplash)
            | Some(RowAction::ToggleAnimations)
            | Some(RowAction::ToggleAnimation(_))
            | Some(RowAction::ToggleGhost)
            | Some(RowAction::ToggleJournal)
            | Some(RowAction::ToggleNotes)
            | Some(RowAction::ToggleMemory)
            | Some(RowAction::ToggleReadOnly) => t("settings-footer-flip"),
            Some(RowAction::EditApiKey | RowAction::EditContext | RowAction::EditTextWidth) => {
                t("settings-footer-edit")
            }
            Some(RowAction::Save) => t("settings-footer-save"),
            Some(RowAction::Cancel) => t("settings-footer-cancel"),
            None => t("settings-footer-default"),
        }
    }

    /// The status line under the Web search row (the [Test] probe report).
    fn search_status_line(&self) -> String {
        if self.search_probe.is_some() {
            return t("settings-status-probing");
        }
        match &self.search_status {
            Some((_, ProbeOutcome::Up { sample })) => {
                ta("settings-search-up", &[("sample", sample.to_string())])
            }
            Some((_, ProbeOutcome::JsonBlocked { fix })) => {
                ta("settings-search-blocked", &[("fix", fix.to_string())])
            }
            Some((_, ProbeOutcome::Down { reason })) => {
                ta("settings-search-down", &[("reason", reason.to_string())])
            }
            None => String::new(),
        }
    }

    /// The hint on the Model row: the picker affordance, the in-flight fetch,
    /// or the last fetch failure. Task 075: it now says how to reach the list
    /// (typing), instead of the cryptic `d pick`.
    fn model_hint(&self) -> Option<String> {
        if self.model_fetch.running().is_some() {
            return Some(t("settings-model-listing"));
        }
        if let Some(err) = &self.model_error {
            return Some(ta("settings-model-error", &[("error", err.to_string())]));
        }
        if self.models_ready() {
            return Some(ta(
                "settings-model-found",
                &[("count", self.models.len().to_string())],
            ));
        }
        Some(t("settings-model-filter"))
    }

    /// The mode chip's value: which of the three honest modes is active.
    fn mode_label(&self) -> String {
        match self.draft.llm.mode {
            LlmMode::OpenAiCompatible => t("settings-mode-openai"),
            LlmMode::Native => t("settings-mode-local"),
            LlmMode::Disabled => t("settings-mode-off"),
        }
    }

    /// A one-line explanation of the active mode (DC-053). Always present, so
    /// the value never stands unexplained.
    fn mode_hint(&self) -> Option<String> {
        Some(match self.draft.llm.mode {
            LlmMode::OpenAiCompatible => t("settings-mode-openai-hint"),
            // Card 073: the row that says "Basher runs it for you" is also
            // where the backend belongs — and, once the runtime is installed,
            // the device the *server itself* reports (its own verdict, cached).
            LlmMode::Native => match gpu::runtime_devices().first() {
                Some(device) => ta(
                    "settings-mode-local-hint",
                    &[("device", device.to_string())],
                ),
                None => ta(
                    "settings-mode-local-hint",
                    &[("device", gpu::detection().summary())],
                ),
            },
            LlmMode::Disabled => t("settings-mode-off-hint"),
        })
    }

    /// The managed local model row's value: label plus download size.
    fn local_model_value(&self) -> String {
        self.draft
            .llm
            .local_model
            .as_deref()
            .and_then(llamacpp::model)
            .map_or_else(
                || t("settings-model-pick"),
                |model| {
                    ta(
                        "settings-local-model-value",
                        &[
                            ("label", model.label.to_string()),
                            ("size", llamacpp::display_size(model.download_bytes)),
                        ],
                    )
                },
            )
    }

    /// The managed local model row's hint: RAM at 8k, tool calling, and how to
    /// change it.
    fn local_model_hint(&self) -> Option<String> {
        self.draft
            .llm
            .local_model
            .as_deref()
            .and_then(llamacpp::model)
            .map(|model| {
                // Card 073/074: the row also says what the machine will run it
                // on — the detected backend, whether its official runtime is
                // installed, and the context the policy asks for.
                // Card 073/074: the row says what it costs and whether the
                // machine can run it yet. The detected backend is on the mode
                // row above, so this line stays inside the panel's width.
                let detection = crate::sidecar::gpu::detection();
                let runtime = Self::runtime_state(detection.flavor);
                // The actionable part first: a long model label must never push
                // the "no runtime yet" out of the row (the hint is clipped to
                // the space the value leaves; the mode row above names the
                // backend).
                ta(
                    "settings-local-model-hint",
                    &[
                        ("runtime", runtime),
                        ("size", llamacpp::display_size(model.ram_bytes_8k)),
                        (
                            "tools",
                            if model.tool_calling {
                                t("settings-tools-yes")
                            } else {
                                t("settings-tools-no")
                            },
                        ),
                    ],
                )
            })
    }

    /// The managed-model delete row's value: the cached size, or a plain
    /// "none" when nothing is on disk.
    fn cached_models_value(&self) -> String {
        if self.cached_bytes == 0 {
            return t("settings-cached-models-none");
        }
        llamacpp::display_size(self.cached_bytes)
    }

    /// The line under the delete row: the armed prompt, or the last outcome.
    fn delete_status_line(&self) -> String {
        if self.delete_armed {
            return ta(
                "settings-cached-models-confirm",
                &[("size", llamacpp::display_size(self.cached_bytes))],
            );
        }
        self.delete_status.clone().unwrap_or_default()
    }

    /// Enter on the cached-models row (task 094): arm the deletion, then — on
    /// a second Enter — stop the managed server and remove every cached model
    /// file, reporting what was freed. An empty cache says so instead of
    /// arming.
    fn confirm_delete_cached_models(&mut self) {
        if !self.delete_armed {
            if self.cached_bytes == 0 {
                self.delete_status = Some(t("settings-cached-models-empty"));
                return;
            }
            self.delete_armed = true;
            self.delete_status = None;
            return;
        }
        self.delete_armed = false;
        let outcome = (self.delete_cache_fn)();
        self.cached_bytes = (self.cache_bytes_fn)();
        self.delete_status = Some(match outcome {
            Ok(freed) => ta(
                "settings-cached-models-deleted",
                &[("size", llamacpp::display_size(freed))],
            ),
            Err(err) => ta(
                "settings-cached-models-error",
                &[("error", err.to_string())],
            ),
        });
    }

    /// Whether the endpoint-test status line should be shown: while a test
    /// runs, or when the last test describes the *current* endpoint (a test
    /// never describes a URL that has since changed).
    fn llm_status_visible(&self) -> bool {
        if self.draft.llm.mode == LlmMode::Native {
            return false;
        }
        if self.llm_test.running().is_some() {
            return true;
        }
        match &self.llm_tested_for {
            Some(url) => self.llm_test.last().is_some() && url == self.draft.llm.base_url.trim(),
            None => false,
        }
    }

    /// The status line under the Endpoint row (the connection test).
    fn llm_status_line(&self) -> String {
        if let Some(in_flight) = self.llm_test.running() {
            return ta(
                "settings-llm-testing",
                &[
                    ("target", in_flight.target.to_string()),
                    ("secs", in_flight.elapsed().as_secs().to_string()),
                ],
            );
        }
        match self.llm_test.last() {
            Some(line) if line.ok => {
                ta("settings-llm-ok", &[("message", line.message.to_string())])
            }
            Some(line) => ta("settings-llm-err", &[("message", line.message.to_string())]),
            None => String::new(),
        }
    }

    /// Whether the official runtime for `flavor` is installed, as the row's copy.
    fn runtime_state(flavor: gpu::Flavor) -> String {
        if Self::llama_runtime_installed(flavor) {
            return t("settings-runtime-ready");
        }
        t("settings-runtime-missing")
    }

    fn llama_runtime_installed(flavor: gpu::Flavor) -> bool {
        llamacpp::LlamaPaths::default_dirs()
            .is_some_and(|paths| release::installed(&paths, flavor).is_some())
    }

    /// The status line under the Page fetching row (the [Test] probe report).
    fn fetch_status_line(&self) -> String {
        if let Some(in_flight) = self.fetch_probe.running() {
            return ta(
                "settings-fetch-testing",
                &[("target", in_flight.target.to_string())],
            );
        }
        match &self.fetch_status {
            Some(Ok(message)) => ta("settings-fetch-ok", &[("message", message.to_string())]),
            Some(Err(message)) => ta("settings-fetch-err", &[("message", message.to_string())]),
            None => String::new(),
        }
    }

    /// The final config on Save (the wizard's conventions: the env key
    /// resolves an empty field, the typed context limit and text width are
    /// parsed; a Disabled mode is saved as-is but the text width still
    /// applies).
    #[must_use]
    fn final_config(&self) -> Config {
        let mut config = self.draft.clone();
        config.ui.text_width = self.text_width_text.trim().parse::<u16>().unwrap_or(0);
        if config.llm.mode == LlmMode::Disabled {
            return config;
        }
        if config.llm.mode == LlmMode::Native {
            // The managed local model needs no key and no endpoint (DC-053).
            config.llm.api_key.clear();
            config.llm.base_url.clear();
            if let Some(local) = config.llm.local_model.clone() {
                config.llm.model = local;
            }
        } else {
            config.llm.api_key = resolve_api_key(&config.llm.api_key, self.env_api_key.as_deref());
        }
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

    /// Jump the focus to the first (`last = false`) or last (`last = true`)
    /// focusable row — the `Home`/`End` jump (DC-114).
    fn focus_edge(&mut self, last: bool) {
        let rows = self.focusable_rows();
        let Some(&target) = (if last { rows.last() } else { rows.first() }) else {
            return;
        };
        self.focus = target;
        self.ensure_visible(target);
    }

    /// After a `/` filter is applied, land the focus on the first row that
    /// survived (or the last row when nothing matched).
    fn focus_on_first_match(&mut self) {
        let rows = self.model().flat_rows();
        if let Some(first) = rows.iter().position(|row| row.action.is_some()) {
            self.focus = first;
            self.ensure_visible(first);
        } else {
            self.focus = self.focus.min(rows.len().saturating_sub(1));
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
        // Any other activation cancels a pending cache-delete confirmation
        // (the armed row itself is handled below).
        if action != Some(RowAction::DeleteCachedModels) {
            self.delete_armed = false;
        }
        match action {
            Some(RowAction::ToggleAi) => {
                // Enter changes *which* kind of AI it is (endpoint ↔ local);
                // `←/→` is the on/off switch (task 075, DC-064).
                let next = match self.draft.llm.mode {
                    LlmMode::OpenAiCompatible => LlmMode::Native,
                    LlmMode::Native => LlmMode::OpenAiCompatible,
                    LlmMode::Disabled => LlmMode::OpenAiCompatible,
                };
                self.set_mode(next);
                None
            }
            Some(RowAction::CycleLocalModel) => {
                let models = &llamacpp::CURATED_MODELS;
                let current = self.draft.llm.local_model.as_deref();
                let index = models
                    .iter()
                    .position(|model| Some(model.id) == current)
                    .unwrap_or(0);
                let next = (index + 1) % models.len();
                self.draft.llm.local_model = Some(models[next].id.to_owned());
                None
            }
            Some(RowAction::DeleteCachedModels) => {
                self.confirm_delete_cached_models();
                None
            }
            Some(RowAction::EditEndpoint) => {
                self.editing = Some(EditTarget::Endpoint);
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
            // Enter on a tool row opens its guided setup (where it is
            // configured — and where it can be turned off). The chip itself is
            // the `←/→` switch.
            Some(RowAction::ToggleSearch) => {
                self.open_searxng_setup();
                None
            }
            Some(RowAction::ToggleFetch) => {
                self.open_fetch_setup();
                None
            }
            Some(RowAction::ToggleJournal) => {
                self.draft.tools.journal.enabled = !self.draft.tools.journal.enabled;
                None
            }
            Some(RowAction::ToggleNotes) => {
                self.draft.tools.notes.enabled = !self.draft.tools.notes.enabled;
                None
            }
            Some(RowAction::ToggleMemory) => {
                self.draft.tools.memory.same_cwd_only = !self.draft.tools.memory.same_cwd_only;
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
            Some(RowAction::CycleLanguage) => {
                // Task 078, DC-066: draft-only — the panel is not re-localized
                // live; Save applies it via `apply_config`.
                self.cycle_language(1);
                None
            }
            Some(RowAction::ToggleSplash) => {
                self.draft.ui.splash = !self.draft.ui.splash;
                None
            }
            Some(RowAction::ToggleAnimations) => {
                self.draft.ui.animations = !self.draft.ui.animations;
                None
            }
            Some(RowAction::ToggleGhost) => {
                self.draft.ui.ghost = !self.draft.ui.ghost;
                None
            }
            Some(RowAction::ToggleAnimation(key)) => {
                self.draft.ui.animation.toggle(key);
                None
            }
            Some(RowAction::CycleBanner) => {
                self.draft.ui.banner = match self.draft.ui.banner {
                    BannerMode::Always => BannerMode::FirstLaunch,
                    BannerMode::FirstLaunch => BannerMode::Never,
                    BannerMode::Never => BannerMode::Always,
                };
                None
            }
            Some(RowAction::EditTextWidth) => {
                self.editing = Some(EditTarget::TextWidth);
                None
            }
            Some(RowAction::ToggleReadOnly) => {
                self.read_only = !self.read_only;
                None
            }
            Some(RowAction::CycleApprovalPolicy) => {
                // Task 109 (DC-096): draft-only, like the language row — Save
                // applies it (and then flips the live policy too).
                self.draft.agent.approval_policy = self.draft.agent.approval_policy.cycle();
                None
            }
            Some(RowAction::Save) => Some(self.save_outcome()),
            Some(RowAction::Cancel) => Some(SettingsOutcome::Cancelled),
            None => None,
        }
    }

    /// Open a sub-flow: reset its hover/scroll and focus stays where it was
    /// (the row that opened it).
    fn open_subflow(&mut self, subflow: Subflow) {
        self.subflow = Some(subflow);
        self.subflow_hovered = None;
        self.subflow_scroll = 0;
    }

    /// The focused row's action, if any.
    fn focused_action(&self) -> Option<RowAction> {
        self.model()
            .flat_rows()
            .get(self.focus)
            .and_then(|row| row.action)
    }

    /// Translate a key press. Returns the outcome when the panel is over
    /// (Save / Cancel / Esc) or the app should quit (Ctrl+Q).
    #[must_use]
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        // A pending cache-delete confirmation is canceled by any key but the
        // confirming Enter (task 094) — arrows that move focus off the row
        // included, so the arm never outlives the user's attention.
        if self.delete_armed && key.code != KeyCode::Enter {
            self.delete_armed = false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return Some(SettingsOutcome::Quit);
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(SettingsOutcome::Cancelled);
        }
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            return Some(self.save_outcome());
        }

        // The `?` help overlay is dismissed by any key.
        if self.help {
            self.help = false;
            return None;
        }

        // The `/` filter input owns the keyboard while it is open.
        if self.filter_open {
            match key.code {
                KeyCode::Enter => {
                    self.filter_open = false;
                    self.focus_on_first_match();
                }
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filter_open = false;
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => self.filter.push(c),
                _ => {}
            }
            return None;
        }

        // While the sub-flow is open, it owns the keyboard.
        if self.subflow.is_some() {
            return self.handle_subflow_key(key);
        }

        // The model picker's dropdown owns the keys while it is open.
        if self.model_box.is_open() {
            self.handle_model_dropdown(key);
            return None;
        }

        // Edit mode owns the keys (the wizard's field-editing conventions).
        if let Some(target) = self.editing {
            match key.code {
                KeyCode::Enter => self.commit_edit(target),
                KeyCode::Esc => self.editing = None,
                KeyCode::Backspace => self.edit_pop(target),
                KeyCode::Char(c) if !target.digits_only() || c.is_ascii_digit() => {
                    self.edit_push(target, c)
                }
                _ => {}
            }
            return None;
        }

        // `d` on the Model row opens the picker — the wizard's key (card 037),
        // so the two surfaces behave the same (DC-050). The endpoint
        // reachability check is automatic now (card 164, DC-114): there is no
        // `Ctrl+T`, and the row's `[Test]` chip is the manual re-check.
        if matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D'))
            && self.focused_action() == Some(RowAction::EditModel)
        {
            self.open_model_picker();
            return None;
        }
        // Typing on the Model row opens the picker and filters it (task 075) —
        // the wizard's behaviour, and the only discoverable way to reach the
        // fetched models. A row with a word break in it (a space) keeps its
        // Enter-to-write path; every other character goes to the picker.
        if let KeyCode::Char(c) = key.code {
            if !ctrl && self.focused_action() == Some(RowAction::EditModel) {
                self.type_into_model_picker(c);
                return None;
            }
        }

        match key.code {
            KeyCode::Up => self.move_focus(-1),
            KeyCode::Down => self.move_focus(1),
            // Task 096 (DC-082): Tab walks every focusable row in order — the
            // section rows and then Save/Cancel — and wraps at the end, instead
            // of jumping section-to-section and stopping short of the buttons.
            // Shift+Tab is the same walk backwards. A default terminal delivers
            // Shift+Tab as `BackTab` (`ESC[Z`), never as `Tab` + the SHIFT
            // modifier, so both spellings are handled (DC-078).
            KeyCode::BackTab => self.move_focus(-1),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => self.move_focus(-1),
            KeyCode::Tab => self.move_focus(1),
            // Home/End jump to the first/last row (DC-114).
            KeyCode::Home => self.focus_edge(false),
            KeyCode::End => self.focus_edge(true),
            KeyCode::Enter => return self.activate(self.focus),
            // `?` opens the key legend; `/` searches the rows by label/value.
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('/') => {
                self.filter.clear();
                self.filter_open = true;
            }
            // `←/→` changes the focused value — the switch on a toggle row, the
            // next/previous value on the enumerated ones (task 075: the footer
            // promised this long before it worked).
            KeyCode::Left => self.change_value(-1),
            KeyCode::Right => self.change_value(1),
            // Esc clears an applied filter first, then cancels the panel.
            KeyCode::Esc if !self.filter.is_empty() => self.filter.clear(),
            KeyCode::Esc => return Some(SettingsOutcome::Cancelled),
            _ => {}
        }
        None
    }

    /// Change the focused row's value with `←/→` (task 075, DC-064): the
    /// panel's "change" keys. A row whose action is a one-shot edit (a text
    /// field, Save) has nothing to change and ignores the arrows.
    fn change_value(&mut self, dir: isize) {
        match self.focused_action() {
            Some(RowAction::ToggleAi) => {
                // The chip's switch: off, or back on as an endpoint (the kind
                // is Enter's job).
                if self.draft.llm.mode == LlmMode::Disabled {
                    self.set_mode(LlmMode::OpenAiCompatible);
                } else {
                    self.set_mode(LlmMode::Disabled);
                }
            }
            Some(RowAction::ToggleSearch) => self.toggle_search(),
            Some(RowAction::ToggleFetch) => self.toggle_fetch(),
            Some(RowAction::ToggleJournal) => {
                self.draft.tools.journal.enabled = !self.draft.tools.journal.enabled;
            }
            Some(RowAction::ToggleNotes) => {
                self.draft.tools.notes.enabled = !self.draft.tools.notes.enabled;
            }
            Some(RowAction::ToggleMemory) => {
                self.draft.tools.memory.same_cwd_only = !self.draft.tools.memory.same_cwd_only;
            }
            Some(RowAction::CycleLocalModel) => {
                let models = &llamacpp::CURATED_MODELS;
                let current = self.draft.llm.local_model.as_deref();
                let index = models
                    .iter()
                    .position(|model| Some(model.id) == current)
                    .unwrap_or(0);
                let count = models.len() as isize;
                let next = (index as isize + dir).rem_euclid(count) as usize;
                self.draft.llm.local_model = Some(models[next].id.to_owned());
            }
            Some(RowAction::ToggleSplash) => {
                self.draft.ui.splash = !self.draft.ui.splash;
            }
            Some(RowAction::ToggleAnimations) => {
                self.draft.ui.animations = !self.draft.ui.animations;
            }
            Some(RowAction::ToggleGhost) => {
                self.draft.ui.ghost = !self.draft.ui.ghost;
            }
            Some(RowAction::ToggleAnimation(key)) => {
                self.draft.ui.animation.toggle(key);
            }
            Some(RowAction::ToggleReadOnly) => {
                self.read_only = !self.read_only;
            }
            Some(RowAction::CycleTheme) => {
                let themes = crate::theme::THEMES;
                let active = crate::theme::active_index();
                let count = themes.len() as isize;
                let next = (active as isize + dir).rem_euclid(count) as usize;
                self.draft.ui.theme = themes[next].name.to_owned();
                crate::theme::set_by_name(&self.draft.ui.theme);
            }
            Some(RowAction::CycleBanner) => {
                self.draft.ui.banner = match (self.draft.ui.banner, dir) {
                    (BannerMode::Always, d) if d < 0 => BannerMode::Never,
                    (BannerMode::Always, _) => BannerMode::FirstLaunch,
                    (BannerMode::FirstLaunch, d) if d < 0 => BannerMode::Always,
                    (BannerMode::FirstLaunch, _) => BannerMode::Never,
                    (BannerMode::Never, d) if d < 0 => BannerMode::FirstLaunch,
                    (BannerMode::Never, _) => BannerMode::Always,
                };
            }
            Some(RowAction::CycleLanguage) => self.cycle_language(dir),
            _ => {}
        }
    }

    /// Cycle `ui.language` through [`LANGUAGES`] (task 078, DC-066). Draft-only:
    /// the panel is not re-localized live — Save applies the new language via
    /// `apply_config`, and Cancel leaves the config untouched.
    fn cycle_language(&mut self, dir: isize) {
        let current = self.draft.ui.language.trim().to_ascii_lowercase();
        let index = LANGUAGES
            .iter()
            .position(|lang| *lang == current)
            .unwrap_or(0);
        let count = LANGUAGES.len() as isize;
        let next = (index as isize + dir).rem_euclid(count) as usize;
        self.draft.ui.language = LANGUAGES[next].to_owned();
    }

    /// Set the AI mode (seeding the local defaults when it turns on — card 074:
    /// the detected GPU picks the model and the context).
    fn set_mode(&mut self, mode: LlmMode) {
        self.draft.llm.mode = mode;
        if mode == LlmMode::Native {
            let detection = crate::sidecar::gpu::detection();
            let choice =
                crate::sidecar::policy::choose(detection.vram_bytes(), &llamacpp::CURATED_MODELS);
            if self.draft.llm.local_model.is_none() {
                self.draft.llm.local_model = Some(choice.model_id.to_owned());
            }
            if self.context_text.is_empty() {
                self.context_text = choice.ctx.to_string();
            }
        }
    }

    /// `←/→` on the Web-search row: off, or on when it is already configured.
    /// A tool with nowhere to talk to opens its setup instead (task 075) — the
    /// row never claims to be on without an address behind it.
    fn toggle_search(&mut self) {
        let configured =
            self.draft.tools.searxng.managed || self.draft.tools.searxng.base_url.is_some();
        if self.draft.tools.searxng.enabled {
            self.draft.tools.searxng.enabled = false;
            return;
        }
        if configured {
            self.draft.tools.searxng.enabled = true;
            return;
        }
        self.open_searxng_setup();
    }

    /// The page-fetching twin.
    fn toggle_fetch(&mut self) {
        let configured =
            self.draft.tools.fetch.managed || self.draft.tools.fetch.base_url.is_some();
        if self.draft.tools.fetch.enabled {
            self.draft.tools.fetch.enabled = false;
            return;
        }
        if configured {
            self.draft.tools.fetch.enabled = true;
            return;
        }
        self.open_fetch_setup();
    }

    /// Open the SearXNG sub-flow (detect · use · connect · install · off).
    fn open_searxng_setup(&mut self) {
        let candidates = searxng::candidates(&self.draft);
        self.open_subflow(Subflow::Searxng(SearxngSetup::starting_detection(
            candidates,
        )));
    }

    /// Open the page-fetching sub-flow.
    fn open_fetch_setup(&mut self) {
        self.open_subflow(Subflow::Fetch(FetchSetup::starting(
            fetch::managed_installed(),
        )));
    }

    /// Push a char into the edited field.
    fn edit_push(&mut self, target: EditTarget, c: char) {
        match target {
            EditTarget::Endpoint => self.draft.llm.base_url.push(c),
            EditTarget::Model => self.draft.llm.model.push(c),
            EditTarget::ApiKey => self.draft.llm.api_key.push(c),
            EditTarget::Context => self.context_text.push(c),
            EditTarget::TextWidth => self.text_width_text.push(c),
        }
    }

    /// Pop a char from the edited field.
    fn edit_pop(&mut self, target: EditTarget) {
        match target {
            EditTarget::Endpoint => {
                self.draft.llm.base_url.pop();
            }
            EditTarget::Model => {
                self.draft.llm.model.pop();
            }
            EditTarget::ApiKey => {
                self.draft.llm.api_key.pop();
            }
            EditTarget::Context => {
                self.context_text.pop();
            }
            EditTarget::TextWidth => {
                self.text_width_text.pop();
            }
        }
    }

    /// Commit an edited field (Enter). Editing the endpoint invalidates the
    /// last connection test: the status line must never describe a URL that is
    /// no longer there (the wizard's rule, card 037).
    fn commit_edit(&mut self, target: EditTarget) {
        self.editing = None;
        if target == EditTarget::Endpoint {
            self.draft.llm.base_url = self.draft.llm.base_url.trim().to_owned();
            self.llm_tested_for = None;
            self.llm_test.clear();
            // DC-114: committing the endpoint arms the debounced, keyless
            // reachability probe (the result paints under the row).
            let url = self.draft.llm.base_url.clone();
            if url.is_empty() {
                self.reach_debounce.cancel();
            } else {
                self.reach_debounce.schedule(url, Instant::now());
            }
        }
    }

    // ── Sub-flows (the shared state machines, panel skin) ──

    /// Close the sub-flow: focus lands back on the row that opened it.
    fn close_subflow(&mut self) {
        let return_action = match &self.subflow {
            Some(Subflow::Searxng(_)) => RowAction::ToggleSearch,
            Some(Subflow::Fetch(_)) => RowAction::ToggleFetch,
            None => return,
        };
        self.subflow = None;
        self.subflow_hovered = None;
        let row = self
            .model()
            .flat_rows()
            .iter()
            .position(|row| row.action == Some(return_action));
        if let Some(r) = row {
            self.focus = r;
            self.ensure_visible(r);
        }
    }

    /// Translate a sub-flow key into the shared intent and apply it, routing
    /// to the open machine.
    fn handle_subflow_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        match &self.subflow {
            Some(Subflow::Searxng(_)) => self.handle_searxng_key(key),
            Some(Subflow::Fetch(_)) => self.handle_fetch_key(key),
            None => None,
        }
    }

    /// The immutable web-search machine, when it is the open sub-flow.
    fn searxng_setup(&self) -> Option<&SearxngSetup> {
        match &self.subflow {
            Some(Subflow::Searxng(setup)) => Some(setup),
            _ => None,
        }
    }

    /// The immutable page-fetching machine, when it is the open sub-flow.
    fn fetch_setup(&self) -> Option<&FetchSetup> {
        match &self.subflow {
            Some(Subflow::Fetch(setup)) => Some(setup),
            _ => None,
        }
    }

    /// Keys of the web-search sub-flow.
    fn handle_searxng_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        if key.code == KeyCode::Esc {
            // In the connect screen Esc steps back to the mode screen; every
            // other phase leaves the sub-flow.
            if matches!(
                self.searxng_setup().map(|setup| &setup.phase),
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
        let intent = match self.searxng_setup().map(|setup| &setup.phase) {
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
                // DC-114: no `Ctrl+T` — the connect probe is automatic
                // (debounced, armed on edits, fired by `tick`). `Ctrl+S` skips.
                if ctrl && skip {
                    SetupIntent::Skip
                } else {
                    match key.code {
                        KeyCode::Enter => SetupIntent::Activate,
                        KeyCode::Backspace => SetupIntent::Backspace,
                        // One address field: every character belongs to it.
                        KeyCode::Char(c) => SetupIntent::Input(c),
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
        let edited = matches!(intent, SetupIntent::Input(_) | SetupIntent::Backspace);
        self.apply_subflow_intent(intent);
        // DC-114: an address edit re-arms the debounced, advisory probe.
        if edited {
            let url = match &self.subflow {
                Some(Subflow::Searxng(setup)) => match &setup.phase {
                    SetupPhase::Connect { address, .. } => searxng::base_url(address),
                    _ => None,
                },
                _ => None,
            };
            match url {
                Some(url) => self.search_debounce.schedule(url, Instant::now()),
                None => self.search_debounce.cancel(),
            }
        }
        None
    }

    /// Keys of the page-fetching sub-flow.
    fn handle_fetch_key(&mut self, key: KeyEvent) -> Option<SettingsOutcome> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let phase = self.fetch_setup()?.phase.clone();
        // Whether the connect screen's text fields have the keyboard.
        let typing_fields = matches!(phase, fetch::Phase::Connect { .. });
        let intent = match key.code {
            // Esc steps back out of the inner screens and leaves the sub-flow
            // from the chooser (as the web-search sub-flow does).
            KeyCode::Esc => {
                if matches!(
                    phase,
                    fetch::Phase::Connect { .. } | fetch::Phase::Consent { .. }
                ) {
                    fetch::Intent::Back
                } else {
                    fetch::Intent::Close
                }
            }
            KeyCode::Up | KeyCode::BackTab => fetch::Intent::MoveFocus(-1),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                fetch::Intent::MoveFocus(-1)
            }
            KeyCode::Down | KeyCode::Tab => fetch::Intent::MoveFocus(1),
            // Home/End jump to the first/last option (or field) — DC-114.
            KeyCode::Home => match &phase {
                fetch::Phase::Choosing { focus } => fetch::Intent::MoveFocus(-(*focus as isize)),
                fetch::Phase::Connect { focus, .. } => match focus {
                    fetch::Field::Address => fetch::Intent::None,
                    fetch::Field::Token => fetch::Intent::MoveFocus(-1),
                },
                _ => fetch::Intent::None,
            },
            KeyCode::End => match &phase {
                fetch::Phase::Choosing { focus } => {
                    fetch::Intent::MoveFocus(fetch::MODES.len() as isize - 1 - *focus as isize)
                }
                fetch::Phase::Connect { focus, .. } => match focus {
                    fetch::Field::Address => fetch::Intent::MoveFocus(1),
                    fetch::Field::Token => fetch::Intent::None,
                },
                _ => fetch::Intent::None,
            },
            KeyCode::Enter => fetch::Intent::Activate,
            KeyCode::Backspace => fetch::Intent::Backspace,
            // DC-114: no `Ctrl+T` — the connect probe is automatic.
            // On the connect screen the fields own the keyboard, so a letter is
            // *input* — otherwise a token like `homelab_secret_token` would
            // trip the `s`/`c` shortcuts and close the flow mid-typing.
            KeyCode::Char('s') | KeyCode::Char('S') if !typing_fields => fetch::Intent::Skip,
            KeyCode::Char('c') | KeyCode::Char('C') if !typing_fields => {
                fetch::Intent::ConnectInstead
            }
            KeyCode::Char(c) if !ctrl => fetch::Intent::Input(c),
            _ => fetch::Intent::None,
        };
        let edited = matches!(intent, fetch::Intent::Input(_) | fetch::Intent::Backspace);
        self.apply_fetch_intent(intent);
        if edited {
            if let Some(setup) = self.fetch_setup() {
                if let fetch::Phase::Connect { address, .. } = &setup.phase {
                    let url = fetch::base_url(address);
                    if url.is_empty() {
                        self.fetch_debounce.cancel();
                    } else {
                        self.fetch_debounce.schedule(url, Instant::now());
                    }
                }
            }
        }
        None
    }

    /// Apply a shared intent to the web-search machine (keys and mouse share
    /// this path — one state machine).
    fn apply_subflow_intent(&mut self, intent: SetupIntent) {
        let Some(Subflow::Searxng(setup)) = self.subflow.as_mut() else {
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
                        if let Some(Subflow::Searxng(setup)) = self.subflow.as_mut() {
                            setup.progress = Some(progress);
                            setup.phase = SetupPhase::Installing {
                                stage: None,
                                detail: t("settings-starting"),
                            };
                        }
                    }
                    None => {
                        if let Some(Subflow::Searxng(setup)) = self.subflow.as_mut() {
                            setup.phase = SetupPhase::Failed {
                                message: t("settings-no-home"),
                                dir: dir.display().to_string(),
                            };
                        }
                    }
                }
            }
            SetupHostAction::TestConnect { url } => {
                if let Some(Subflow::Searxng(setup)) = self.subflow.as_mut() {
                    searxng::start_connect_test(setup, url);
                }
            }
        }
    }

    /// Apply a shared intent to the page-fetching machine.
    fn apply_fetch_intent(&mut self, intent: fetch::Intent) {
        let Some(Subflow::Fetch(setup)) = self.subflow.as_mut() else {
            return;
        };
        let action = fetch::handle(setup, &mut self.draft, intent);
        match action {
            fetch::HostAction::None => {}
            fetch::HostAction::Close => self.close_subflow(),
            fetch::HostAction::StartInstall => {
                if let Some(Subflow::Fetch(setup)) = self.subflow.as_mut() {
                    fetch::spawn_install(setup);
                }
            }
            fetch::HostAction::TestConnect { url, token } => fetch::spawn_test(url, token),
        }
    }

    /// Click on a sub-flow option: sync the machine's focus to it, then
    /// activate. Routes to the open machine.
    fn subflow_click_option(&mut self, option: usize) {
        match &self.subflow {
            Some(Subflow::Searxng(_)) => self.subflow_click_searxng_option(option),
            Some(Subflow::Fetch(_)) => self.subflow_click_fetch_option(option),
            None => {}
        }
    }

    /// Click on a web-search option row.
    fn subflow_click_searxng_option(&mut self, option: usize) {
        if let Some(Subflow::Searxng(setup)) = self.subflow.as_mut() {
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

    /// Click on a page-fetching option row. The fetch machine's `MoveFocus`
    /// moves one place at a time, so walk to the clicked option (`MODES` is
    /// three long).
    fn subflow_click_fetch_option(&mut self, option: usize) {
        for _ in 0..fetch::MODES.len() {
            if self.focused_fetch_option() == Some(option) {
                break;
            }
            self.apply_fetch_intent(fetch::Intent::MoveFocus(1));
        }
        self.apply_fetch_intent(fetch::Intent::Activate);
    }

    /// The focused option of the page-fetching chooser, if it is open.
    fn focused_fetch_option(&self) -> Option<usize> {
        match &self.subflow {
            Some(Subflow::Fetch(setup)) => match &setup.phase {
                fetch::Phase::Choosing { focus } => Some(*focus),
                _ => None,
            },
            _ => None,
        }
    }

    /// The focused field of the page-fetching connect screen (0 = address,
    /// 1 = API key).
    fn focused_fetch_field(&self) -> Option<usize> {
        match &self.subflow {
            Some(Subflow::Fetch(setup)) => match &setup.phase {
                fetch::Phase::Connect { focus, .. } => Some(match focus {
                    fetch::Field::Address => 0,
                    fetch::Field::Token => 1,
                }),
                _ => None,
            },
            _ => None,
        }
    }

    /// Click on a sub-flow connect field: focus it.
    fn subflow_click_field(&mut self, index: usize) {
        match &self.subflow {
            // The web-search connect screen has one field, which always has
            // the focus.
            Some(Subflow::Searxng(_)) => {}
            Some(Subflow::Fetch(_)) => {
                for _ in 0..2 {
                    if self.focused_fetch_field() == Some(index) {
                        break;
                    }
                    self.apply_fetch_intent(fetch::Intent::MoveFocus(1));
                }
            }
            None => {}
        }
    }

    /// Click on the skip row: leave the tool off, from either machine.
    fn subflow_skip(&mut self) {
        match &self.subflow {
            Some(Subflow::Searxng(_)) => self.apply_subflow_intent(SetupIntent::Skip),
            Some(Subflow::Fetch(_)) => self.apply_fetch_intent(fetch::Intent::Skip),
            None => {}
        }
    }

    // ── The endpoint test and the model picker ──

    /// The bearer key for the endpoint test and the model list.
    fn api_key_for_request(&self) -> Option<String> {
        let key = resolve_api_key(&self.draft.llm.api_key, self.env_api_key.as_deref());
        (!key.is_empty()).then_some(key)
    }

    /// Whether the model list is ready for the current endpoint.
    fn models_ready(&self) -> bool {
        !self.models.is_empty()
            && self.fetched_for.as_deref() == Some(self.draft.llm.base_url.trim())
            && self.model_error.is_none()
    }

    /// Start the endpoint connection test (Ctrl+T, or the endpoint row's
    /// [Test]).
    fn start_llm_test(&mut self) {
        let url = self.draft.llm.base_url.trim().to_owned();
        if self.draft.llm.mode == LlmMode::Disabled {
            self.llm_tested_for = Some(url);
            self.llm_test
                .set(TestLine::failed(t("settings-no-ai-to-test")));
            return;
        }
        if url.is_empty() {
            self.llm_tested_for = Some(String::new());
            self.llm_test
                .set(TestLine::failed(t("settings-set-endpoint-first")));
            return;
        }
        let key = self.api_key_for_request();
        let model = self.draft.llm.model.trim().to_owned();
        self.llm_tested_for = Some(url.clone());
        self.llm_test.start(url.clone(), move || {
            match llm_probe::test_connection(&url, key, &model) {
                Ok(message) => TestLine::ok(message),
                Err(message) => TestLine::failed(message),
            }
        });
    }

    /// `d` on the Model row: open the picker, fetching the list when needed.
    fn open_model_picker(&mut self) {
        let url = self.draft.llm.base_url.trim().to_owned();
        if url.is_empty() {
            self.model_error = Some(t("settings-set-endpoint-first"));
            return;
        }
        if self.models_ready() {
            self.model_box.open();
            return;
        }
        if self.fetched_for.as_deref() == Some(url.as_str()) && self.model_error.is_some() {
            // The endpoint listed no models: the field stays free text.
            return;
        }
        self.open_on_fetch = true;
        if self.model_fetch.running().is_none() {
            self.start_model_fetch();
        }
    }

    /// A character typed on the Model row (task 075): open the picker and filter
    /// it, fetching the list first when it is not there yet. The wizard worked
    /// this way already; on the panel the key did nothing at all unless the user
    /// knew about `d`, which is why the fetched models were unreachable.
    fn type_into_model_picker(&mut self, c: char) {
        let url = self.draft.llm.base_url.trim().to_owned();
        if url.is_empty() {
            self.model_error = Some(t("settings-set-endpoint-first"));
            self.editing = Some(EditTarget::Model);
            self.edit_push(EditTarget::Model, c);
            return;
        }
        if self.models_ready() {
            self.model_box.open();
            self.model_box.type_char(c);
            return;
        }
        if self.fetched_for.as_deref() == Some(url.as_str()) && self.model_error.is_some() {
            // The endpoint listed no models: the field stays free text, so the
            // typed character edits the model id.
            self.editing = Some(EditTarget::Model);
            self.edit_push(EditTarget::Model, c);
            return;
        }
        // The list is not ready: remember the character and let the fetch land
        // in the background (the UI never blocks on the network).
        self.pending_model_query.push(c);
        self.open_on_fetch = true;
        if self.model_fetch.running().is_none() {
            self.start_model_fetch();
        }
    }

    /// Fetch the endpoint's model list on a background thread (the result is
    /// consumed by [`Self::apply_model_fetch`]).
    fn start_model_fetch(&mut self) {
        let url = self.draft.llm.base_url.trim().to_owned();
        if url.is_empty() {
            self.model_error = Some(t("settings-set-endpoint-first"));
            return;
        }
        let key = self.api_key_for_request();
        self.model_error = None;
        self.model_fetch.start(url.clone(), move || {
            let result = llm_probe::fetch_models(&url, key);
            (url, result)
        });
    }

    /// Consume a finished model fetch: the picker gets the items and opens
    /// when the user asked; a failure degrades the field to free text.
    fn apply_model_fetch(&mut self) {
        while let Some((url, outcome)) = self.model_fetch.take() {
            let ok = outcome.is_ok();
            self.fetched_for = Some(url);
            match outcome {
                Ok(models) => {
                    self.model_error = None;
                    self.models = models;
                }
                Err(message) => {
                    self.models = Vec::new();
                    self.model_error = Some(message);
                }
            }
            if ok {
                self.model_box
                    .set_items(self.models.iter().map(|model| model.id.clone()).collect());
                if self.open_on_fetch {
                    self.model_box.open();
                }
                // Replay whatever the user typed while the list was on its way
                // (task 075): the picker opens already filtered.
                if !self.pending_model_query.is_empty() {
                    for c in self.pending_model_query.chars() {
                        self.model_box.type_char(c);
                    }
                    self.pending_model_query.clear();
                }
            } else {
                self.model_box.close();
                self.pending_model_query.clear();
            }
            self.open_on_fetch = false;
        }
    }

    /// Keys while the model dropdown is open (the wizard's dropdown keys).
    fn handle_model_dropdown(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.model_box.move_up(),
            KeyCode::Down => self.model_box.move_down(),
            KeyCode::Esc => self.model_box.close(),
            KeyCode::Enter => {
                if self.model_box.filtered_items().count() == 0 {
                    // Free-text escape hatch: accept the raw query as a custom
                    // model.
                    let custom = self.model_box.query().to_owned();
                    self.draft.llm.model = custom;
                } else if let Some(picked) = self.model_box.select_highlighted() {
                    self.draft.llm.model = picked.clone();
                    self.fill_context_for(&picked);
                }
                self.model_box.close();
            }
            KeyCode::Char(c) => self.model_box.type_char(c),
            KeyCode::Backspace => self.model_box.backspace(),
            _ => {}
        }
    }

    /// Fill the context-size draft from a picked model's advertised context.
    fn fill_context_for(&mut self, model_id: &str) {
        if let Some(size) = llm_probe::context_size_for(&self.models, model_id) {
            self.context_text = size.to_string();
        }
    }

    /// Start the page-fetching [Test]: probe the configured crawl4ai server's
    /// real `/md` contract on a background thread.
    fn start_fetch_test(&mut self) {
        let Some(url) = self.draft.tools.fetch.base_url.clone() else {
            return;
        };
        let url = url.trim().to_owned();
        if url.is_empty() {
            return;
        }
        let token = self.draft.tools.fetch.api_key.clone().unwrap_or_default();
        self.fetch_status = None;
        self.fetch_probe
            .start(url.clone(), move || fetch::probe(&url, &token));
    }

    /// Run whatever [Test] a row carries (the mouse path for the inline
    /// buttons).
    fn run_row_test(&mut self, row: usize) {
        match self.model().flat_rows().get(row).and_then(|row| row.action) {
            Some(RowAction::EditEndpoint) => self.start_llm_test(),
            Some(RowAction::ToggleSearch) => self.start_search_probe(),
            Some(RowAction::ToggleFetch) => self.start_fetch_test(),
            _ => {}
        }
    }

    // ── Mouse ──

    /// Translate a mouse event. Returns [`MouseResult::Exit`] when the panel
    /// is over; [`MouseResult::Unchanged`] when no repaint is needed (a hover
    /// over the same target — the topbar dirty-repaint convention).
    #[must_use]
    pub fn handle_mouse(&mut self, event: &MouseEvent) -> MouseResult {
        if self.subflow.is_some() {
            return self.handle_subflow_mouse(event);
        }
        let model = self.model();
        let lay = layout::layout(self.size.0, self.size.1, &model, self.scroll);
        // The layout is computed for the frame's inner rect (the border takes
        // one column and one row on each side), so the pointer is translated
        // into inner coordinates first.
        let x = event.column.saturating_sub(1);
        let y = event.row.saturating_sub(1);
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
                match lay.hit_test(x, y) {
                    HitTarget::Test(r) => {
                        self.run_row_test(r);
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
                let hovered = lay.hover(x, y);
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

    /// Translate a mouse event while a sub-flow is open (routes to the open
    /// machine through the panel-owned [`Subflow`]).
    fn handle_subflow_mouse(&mut self, event: &MouseEvent) -> MouseResult {
        let Some(subflow) = self.subflow.as_ref() else {
            return MouseResult::Unchanged;
        };
        let lines = subflow::build_lines(subflow);
        let lay = subflow::layout_subflow(self.size.0, self.size.1, &lines, self.subflow_scroll);
        // The sub-flow lays out in the frame's inner rect too (the border
        // takes one column and one row on each side).
        let x = event.column.saturating_sub(1);
        let y = event.row.saturating_sub(1);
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
                match lay.hit_test(&lines, x, y) {
                    subflow::SubflowHit::Cancel => {
                        self.close_subflow();
                        MouseResult::Changed
                    }
                    // The skip row: same effect as `s`.
                    subflow::SubflowHit::Skip => {
                        self.subflow_skip();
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
                        self.subflow_click_field(i);
                        MouseResult::Changed
                    }
                    subflow::SubflowHit::None => MouseResult::Unchanged,
                }
            }
            MouseEventKind::Moved => {
                let hit = lay.hit_test(&lines, x, y);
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
        if self.search_probe.is_some()
            || self.llm_test.running().is_some()
            || self.model_fetch.running().is_some()
            || self.fetch_probe.running().is_some()
            || self.reach_debounce.pending()
            || self.search_debounce.pending()
            || self.fetch_debounce.pending()
        {
            return true;
        }
        match &self.subflow {
            Some(Subflow::Searxng(setup)) => searxng::searxng_busy(setup),
            Some(Subflow::Fetch(setup)) => fetch::in_flight(setup),
            None => false,
        }
    }

    /// Apply the background threads' reports (the modal loop calls this every
    /// iteration; a no-op while nothing runs).
    pub fn tick(&mut self) {
        // DC-114: fire the debounced, advisory probes once the input is quiet.
        // The endpoint probe is keyless reachability; the sub-flow probes reuse
        // the machines' `Test` intent (the panel never blocks on them).
        if let Some(url) = self.reach_debounce.take_due(Instant::now()) {
            self.llm_tested_for = Some(url.clone());
            self.llm_test
                .start(url.clone(), move || match llm_probe::reachability(&url) {
                    Ok(message) => TestLine::ok(message),
                    Err(message) => TestLine::failed(message),
                });
        }
        if self.search_debounce.take_due(Instant::now()).is_some() {
            self.apply_subflow_intent(SetupIntent::Test);
        }
        if self.fetch_debounce.take_due(Instant::now()).is_some() {
            self.apply_fetch_intent(fetch::Intent::Test);
        }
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

        // The endpoint test, the model fetch, and the page-fetching [Test].
        self.llm_test.poll();
        self.model_fetch.poll();
        self.apply_model_fetch();
        self.fetch_probe.poll();

        // The open sub-flow.
        match self.subflow.as_mut() {
            Some(Subflow::Searxng(setup)) => searxng::setup_tick(setup, &mut self.draft),
            Some(Subflow::Fetch(setup)) => {
                // A finished connect probe lands here (the probe and its slot
                // live in `crate::setup::fetch`).
                if let Some((url, result)) = fetch::take_test() {
                    fetch::apply_test(setup, &url, result);
                }
                fetch::tick(setup, &mut self.draft);
            }
            None => {}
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
            EditTarget::Endpoint => RowAction::EditEndpoint,
            EditTarget::Model => RowAction::EditModel,
            EditTarget::ApiKey => RowAction::EditApiKey,
            EditTarget::Context => RowAction::EditContext,
            EditTarget::TextWidth => RowAction::EditTextWidth,
        };
        self.model().flat_rows().get(r).and_then(|row| row.action) == Some(action)
    }

    /// Paint the panel (the main view, or the open sub-flow).
    ///
    /// The panel wears the pickers' frame — an all-sides border in the
    /// picker's style — and every line lays out inside it: the layout model
    /// is computed for the frame's inner rect, and each draw is offset by
    /// the inner origin (the mouse hit-tests subtract the same origin, so
    /// focus, clicks and the paint always agree).
    pub fn render(&mut self, f: &mut Frame) {
        let area = f.area();
        paint_background(f);
        let (block, inner) = panel_frame(area);
        f.render_widget(block, area);
        self.size = (inner.width, inner.height);

        if let Some(subflow) = &self.subflow {
            let lines = subflow::build_lines(subflow);
            let lay =
                subflow::layout_subflow(inner.width, inner.height, &lines, self.subflow_scroll);
            subflow::render_subflow(
                f,
                subflow,
                &lines,
                &lay,
                self.subflow_hovered,
                inner.x,
                inner.y,
            );
            return;
        }

        let model = self.model();
        let rows = model.flat_rows();
        let lay = layout::layout(inner.width, inner.height, &model, self.scroll);
        draw(
            f,
            inner.x.saturating_add(2),
            inner.y,
            &t("settings-title"),
            Style::default().fg(theme::ansi(15)).bold(),
        );
        if self.dirty() {
            let marker = t("settings-unsaved");
            draw(
                f,
                inner.x
                    + inner
                        .width
                        .saturating_sub(marker.chars().count() as u16 + 2),
                inner.y,
                &marker,
                Style::default().fg(theme::ansi(3)).bold(),
            );
        }
        let items = model.content_items();
        for (i, item) in items.iter().enumerate() {
            let Some(y) = lay.item_y[i] else {
                continue;
            };
            match item {
                ContentItem::Title(si) => {
                    // The section's state rides its heading (task 075, DC-064):
                    // the old section bar duplicated these titles and
                    // highlighted the "active" one, which read as a stray
                    // selection whenever the focus sat on a button.
                    let title = &model.sections[*si].title;
                    let text = match self.section_state(*si) {
                        Some(state) => ta(
                            "settings-heading",
                            &[("title", title.clone()), ("state", state)],
                        ),
                        None => title.clone(),
                    };
                    draw(
                        f,
                        inner.x.saturating_add(2),
                        y + inner.y,
                        &text,
                        Style::default().fg(theme::ansi(15)).bold(),
                    );
                }
                ContentItem::Gap => {}
                ContentItem::Row(r) => {
                    self.render_row(f, &rows, &lay, *r, y, inner.x, inner.y, inner.width)
                }
            }
        }
        // The model picker, drawn as an overlay under the Model row while the
        // dropdown is open (`d`).
        if self.model_box.is_open() {
            if let Some(r) = rows
                .iter()
                .position(|row| row.action == Some(RowAction::EditModel))
            {
                if let Some(rect) = lay.row_rects.get(r).copied().flatten() {
                    let visible = self.models.len().min(8) as u16;
                    let x = rect.x.saturating_add(4) + inner.x;
                    let width = inner.width.saturating_sub(rect.x.saturating_add(4)).max(10);
                    self.model_box.render(
                        f,
                        Rect::new(x, rect.y.saturating_add(1) + inner.y, width, 1 + visible),
                    );
                }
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
            draw(
                f,
                lay.save_rect.x + inner.x,
                lay.save_rect.y + inner.y,
                &t("settings-save-button"),
                save_style,
            );
            draw(
                f,
                lay.cancel_rect.x + inner.x,
                lay.cancel_rect.y + inner.y,
                &t("settings-cancel-button"),
                cancel_style,
            );
        }
        if self.filter_open {
            draw(
                f,
                inner.x.saturating_add(2),
                lay.hint_y + inner.y,
                &ta("settings-filter-open", &[("text", self.filter.clone())]),
                Style::default().fg(theme::ansi(15)),
            );
        } else if !self.filter.is_empty() {
            draw(
                f,
                inner.x.saturating_add(2),
                lay.hint_y + inner.y,
                &ta("settings-filter-closed", &[("text", self.filter.clone())]),
                Style::default().fg(theme::ansi(15)),
            );
        } else {
            draw(
                f,
                inner.x.saturating_add(2),
                lay.hint_y + inner.y,
                &self.footer_hint(),
                dim_style(),
            );
        }
        if self.help {
            render_help(f);
        }
    }

    /// Paint one row of the main view (the layout model is the single source
    /// of geometry). `x0`/`y0` are the frame's inner origin: the layout model
    /// is computed for the inner rect, so every draw is offset by them.
    fn render_row(
        &self,
        f: &mut Frame,
        rows: &[SettingsRow],
        lay: &PanelLayout,
        r: usize,
        y: u16,
        x0: u16,
        y0: u16,
        inner_width: u16,
    ) {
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
        draw(
            f,
            x0.saturating_add(2),
            y + y0,
            if focused { ">" } else { " " },
            base,
        );
        // Clip the label to its column so a long label never runs into the
        // value/hint column (task 059 added wider labels).
        let label_max = lay.value_x.saturating_sub(5) as usize;
        draw_clipped(f, x0.saturating_add(4), y + y0, &row.label, label_max, base);
        // A row with a `[Test]` button ends at its left edge: the value and the
        // hint must stop short of it, or the two collide (task 075). The edge
        // is the frame's inner right when the row carries no button.
        let text_right = lay
            .test_rect(r)
            .map_or(inner_width, |rect| rect.x.saturating_sub(2));
        match row.kind {
            RowKind::Toggle => {
                let chip = if row.on {
                    t("settings-toggle-on")
                } else {
                    t("settings-toggle-off")
                };
                let mut chip_style = if row.on {
                    Style::default().fg(theme::ansi(2))
                } else {
                    dim_style()
                };
                if focused || is_hovered {
                    chip_style = chip_style.add_modifier(Modifier::REVERSED);
                }
                draw(f, lay.value_x + x0, y + y0, &chip, chip_style);
                let mut value_end = lay.value_x + 8;
                if !row.value.is_empty() {
                    let max = text_right.saturating_sub(value_end) as usize;
                    draw_clipped(f, value_end + x0, y + y0, &row.value, max, base);
                    value_end += row.value.chars().count() as u16;
                }
                if let Some(hint) = &row.hint {
                    let x = value_end.saturating_add(2);
                    let max = text_right.saturating_sub(x) as usize;
                    draw_clipped(f, x + x0, y + y0, hint, max, dim_style());
                }
            }
            RowKind::Text => {
                let max = text_right.saturating_sub(lay.value_x) as usize;
                draw_clipped(f, lay.value_x + x0, y + y0, &row.value, max, base);
                let value_end = lay.value_x + row.value.chars().count() as u16;
                if self.editing_row(r) && value_end < text_right {
                    draw(f, value_end + x0, y + y0, "▏", base);
                }
                if let Some(hint) = &row.hint {
                    let x = value_end.saturating_add(2);
                    let max = text_right.saturating_sub(x) as usize;
                    draw_clipped(f, x + x0, y + y0, hint, max, dim_style());
                }
            }
            RowKind::Action => {
                // The value first, then the hint: an Action row's current value
                // must be visible, or pressing Enter looks like a no-op (the
                // splash row showed only its static hint, DC-058).
                if !row.value.is_empty() {
                    let max = text_right.saturating_sub(lay.value_x) as usize;
                    draw_clipped(f, lay.value_x + x0, y + y0, &row.value, max, base);
                }
                let value_end = lay.value_x + row.value.chars().count() as u16;
                if let Some(hint) = &row.hint {
                    let x = value_end.saturating_add(2);
                    let max = text_right.saturating_sub(x) as usize;
                    draw_clipped(f, x + x0, y + y0, hint, max, dim_style());
                }
            }
            RowKind::Info => {
                if !row.value.is_empty() {
                    let max = text_right.saturating_sub(lay.value_x) as usize;
                    draw_clipped(f, lay.value_x + x0, y + y0, &row.value, max, base);
                }
                if let Some(hint) = &row.hint {
                    let x = lay.value_x + row.value.chars().count() as u16 + 1;
                    let max = text_right.saturating_sub(x) as usize;
                    draw_clipped(f, x + x0, y + y0, hint, max, dim_style());
                }
            }
        }
        // The [Test] button rides the row's right edge (Web search, page
        // fetching, or the endpoint — whichever row carries one).
        if let Some(rect) = lay.test_rect(r) {
            draw(
                f,
                rect.x + x0,
                rect.y + y0,
                &t("settings-test-button"),
                Style::default().fg(theme::ansi(6)).bold(),
            );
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
    // The panel owns its own frame loop, so the app's animation registry
    // cannot reach it (task 102, DC-089): a *local* registry runs the modal
    // entrance over ~120 ms — an exit is unnecessary, the app's frame takes
    // over the screen when the panel closes.
    let mut animations = crate::anim::Animations::new(&prefill.ui);
    terminal.draw(|f| {
        panel.render(f);
        // The entrance starts with the panel's own first composed frame as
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
    })?;
    loop {
        // The driving terminal can disappear while the panel is open (a
        // scripted driver that exited): quit cleanly instead of spinning on
        // the hung-up tty.
        if liveness::lost() {
            return Ok(SettingsOutcome::Quit);
        }
        let in_flight = panel.in_flight();
        let event = if in_flight || animations.animating() {
            // In flight (or mid-entrance): poll so the progress repaints
            // ~10 times a second even without input (the wizard modal's
            // pattern).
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
                    // A keypress snaps the entrance to the settled frame (no
                    // trail) and then reaches the panel unchanged.
                    animations.cancel_all();
                    if let Some(outcome) = panel.handle_key(key) {
                        return Ok(outcome);
                    }
                }
                Event::Mouse(mouse) => {
                    animations.cancel_all();
                    match panel.handle_mouse(&mouse) {
                        MouseResult::Unchanged => {}
                        MouseResult::Changed => {}
                        MouseResult::Exit(outcome) => return Ok(outcome),
                    }
                }
                _ => {}
            }
        }
        panel.tick();
        let anim_now = Instant::now();
        animations.tick(anim_now);
        // Draw every iteration (the wizard modal's pattern): a key press,
        // a mouse change, a tick, or an in-flight poll timeout can all
        // change the frame. The draw is a buffer diff — idle cost is tiny.
        terminal.draw(|f| {
            panel.render(f);
            let area = f.area();
            animations.paint(f.buffer_mut(), area, anim_now);
        })?;
    }
}

// ── Small render helpers (the wizard modal's conventions) ──

/// The panel's outer frame: the same box the in-grid pickers wear — a
/// `bar_bg`-backed all-sides border in the theme's dim border color — plus
/// the rect the content lays out in (the block's inner area).
fn panel_frame(area: Rect) -> (Block<'static>, Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::ansi(8)).bg(theme::bar_bg()));
    let inner = block.inner(area);
    (block, inner)
}

/// Fill the whole screen with the background color.
/// The `?` help overlay: the panel's key legend, centered and boxed.
fn render_help(f: &mut Frame) {
    let area = f.area();
    let lines = [
        t("settings-help-move"),
        t("settings-help-tab"),
        t("settings-help-change"),
        t("settings-help-enter"),
        t("settings-help-type"),
        t("settings-help-d"),
        t("settings-help-search"),
        t("settings-help-test"),
        t("settings-help-save"),
        t("settings-help-esc"),
    ];
    let width = 50u16.min(area.width);
    let height = lines.len() as u16 + 4;
    if area.width < 24 || area.height < height {
        return;
    }
    let x = (area.width - width) / 2;
    let y = (area.height - height) / 2;
    let rect = Rect::new(x, y, width, height);
    // The picker's box surface: the legend wears the same frame as the panel
    // itself.
    f.buffer_mut()
        .set_style(rect, Style::default().bg(theme::bar_bg()));
    let border = Style::default().fg(theme::ansi(8)).bg(theme::bar_bg());
    let rule = "─".repeat(width.saturating_sub(2) as usize);
    draw(f, x, y, &format!("┌{rule}┐"), border);
    draw(f, x, y + height - 1, &format!("└{rule}┘"), border);
    for row in 1..height - 1 {
        draw(f, x, y + row, "│", border);
        draw(f, x + width - 1, y + row, "│", border);
    }
    draw(
        f,
        x + 2,
        y + 1,
        &t("settings-help-title"),
        Style::default().fg(theme::ansi(15)).bold(),
    );
    for (i, line) in lines.iter().enumerate() {
        draw(f, x + 2, y + 2 + i as u16, line, plain_style());
    }
    draw(
        f,
        x + 2,
        y + height - 2,
        &t("settings-help-any-key"),
        dim_style(),
    );
}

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

/// A one-line text draw clipped to `max` cells, so a long label never runs
/// into the value column.
fn draw_clipped(f: &mut Frame, x: u16, y: u16, text: &str, max: usize, style: Style) {
    let clipped: String = text.chars().take(max).collect();
    draw(f, x, y, &clipped, style);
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

/// The label of a startup-banner mode (the Appearance row's value).
fn banner_label(mode: BannerMode) -> String {
    match mode {
        BannerMode::Always => t("settings-banner-always"),
        BannerMode::FirstLaunch => t("settings-banner-first-launch"),
        BannerMode::Never => t("settings-banner-never"),
    }
}

/// The Theme row's hint (localized; the theme's own `description` is English).
fn theme_hint() -> String {
    let name = crate::theme::current().name;
    t(&format!("settings-theme-desc-{name}"))
}

/// The label of a `ui.language` word (the Language row's value; the config
/// keeps the raw word). Task 078, DC-066.
fn language_label(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "en" => crate::i18n::t("settings-language-english"),
        "sv" => crate::i18n::t("settings-language-swedish"),
        _ => crate::i18n::t("settings-language-auto"),
    }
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

    /// Navigate (arrows only) to the row with this action, and return its index.
    /// (Exit edit mode and the sub-flow first — while either is open, the
    /// arrows belong to it, not to the panel.)
    fn focus_action(panel: &mut SettingsPanel, action: RowAction) -> usize {
        if panel.editing.is_some() || panel.subflow.is_some() {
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
        target
    }

    /// Navigate (arrows only) to the row with this action, then Enter.
    fn enter_on_action(panel: &mut SettingsPanel, action: RowAction) -> Option<SettingsOutcome> {
        focus_action(panel, action);
        press(panel, KeyCode::Enter)
    }

    /// Navigate to a row by action and return its flat index.
    fn row_of(panel: &SettingsPanel, action: RowAction) -> usize {
        panel
            .model()
            .flat_rows()
            .iter()
            .position(|row| row.action == Some(action))
            .expect("row exists")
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
        // The AI row (task 075): Enter changes the kind (endpoint ↔ local),
        // `←/→` is the on/off switch.
        enter_on_action(&mut p, RowAction::ToggleAi);
        assert_eq!(p.draft.llm.mode, LlmMode::Native);
        enter_on_action(&mut p, RowAction::ToggleAi);
        assert_eq!(p.draft.llm.mode, LlmMode::OpenAiCompatible);
        focus_action(&mut p, RowAction::ToggleAi);
        press(&mut p, KeyCode::Left);
        assert_eq!(p.draft.llm.mode, LlmMode::Disabled);
        press(&mut p, KeyCode::Right);
        assert_eq!(p.draft.llm.mode, LlmMode::OpenAiCompatible);

        // A tool row: `←/→` flips a configured tool, Enter opens its setup.
        let mut p = panel();
        focus_action(&mut p, RowAction::ToggleSearch);
        press(&mut p, KeyCode::Left);
        assert!(!p.draft.tools.searxng.enabled);
        press(&mut p, KeyCode::Right);
        assert!(p.draft.tools.searxng.enabled);
        press(&mut p, KeyCode::Enter);
        assert!(p.subflow.is_some(), "Enter opens the setup");

        // Page fetching mirrors it (managed = configured → a plain flip).
        let mut p = panel();
        p.draft.tools.fetch.enabled = false;
        p.draft.tools.fetch.managed = true;
        focus_action(&mut p, RowAction::ToggleFetch);
        press(&mut p, KeyCode::Right);
        assert!(p.draft.tools.fetch.enabled);
        press(&mut p, KeyCode::Enter);
        assert!(p.subflow.is_some(), "Enter opens the setup");

        // An unconfigured tool opens its setup instead of claiming to be on.
        let mut p = panel();
        p.draft.tools.fetch.enabled = false;
        p.draft.tools.fetch.managed = false;
        p.draft.tools.fetch.base_url = None;
        focus_action(&mut p, RowAction::ToggleFetch);
        press(&mut p, KeyCode::Right);
        assert!(p.subflow.is_some(), "the fetch setup opens");
        assert!(!p.draft.tools.fetch.enabled);

        let mut p = panel();
        assert!(p.draft.tools.notes.enabled);
        enter_on_action(&mut p, RowAction::ToggleNotes);
        assert!(!p.draft.tools.notes.enabled);

        let mut p = panel();
        assert!(p.draft.tools.memory.same_cwd_only);
        enter_on_action(&mut p, RowAction::ToggleMemory);
        assert!(!p.draft.tools.memory.same_cwd_only);

        let mut p = panel();
        enter_on_action(&mut p, RowAction::ToggleReadOnly);
        assert!(p.read_only);
    }

    #[test]
    fn native_mode_shows_an_honest_hint() {
        let mut p = panel();
        p.draft.llm.mode = LlmMode::Native;
        p.draft.llm.local_model = Some(llamacpp::default_model().id.to_owned());
        let rows = p.model().flat_rows();
        let mode = rows
            .iter()
            .find(|row| row.action == Some(RowAction::ToggleAi))
            .expect("mode row");
        assert!(mode.on, "native is preserved as an on state");
        assert!(mode
            .hint
            .as_deref()
            .is_some_and(|hint| hint.contains("Basher runs it")));
        assert_eq!(mode.value, "Local (managed)");
        // The local row shows the curated model and cycles it.
        let local = rows
            .iter()
            .find(|row| row.action == Some(RowAction::CycleLocalModel))
            .expect("local model row");
        assert!(local.value.contains("Gemma 4 E4B"));
        // Enter changes the kind: Native → endpoint (task 075).
        enter_on_action(&mut p, RowAction::ToggleAi);
        assert_eq!(p.draft.llm.mode, LlmMode::OpenAiCompatible);
    }

    // ── Task 094: the cached-model delete row ──

    use std::sync::atomic::{AtomicU64, Ordering};

    static FAKE_CACHE: AtomicU64 = AtomicU64::new(0);
    static FAKE_DELETES: AtomicU64 = AtomicU64::new(0);

    fn fake_cache_bytes() -> u64 {
        FAKE_CACHE.load(Ordering::Relaxed)
    }

    fn fake_delete() -> Result<u64, crate::error::AppError> {
        FAKE_DELETES.fetch_add(1, Ordering::Relaxed);
        Ok(FAKE_CACHE.swap(0, Ordering::Relaxed))
    }

    /// The delete row appears only in local mode, shows the cached size, and
    /// needs two Enters: the first arms (nothing deleted), the second clears
    /// the cache. An arrow key cancels an armed confirmation.
    #[test]
    fn the_cached_models_row_arms_then_deletes() {
        FAKE_CACHE.store(3_000_000_000, Ordering::Relaxed);
        FAKE_DELETES.store(0, Ordering::Relaxed);
        let mut p = panel();
        p.draft.llm.mode = LlmMode::Native;
        p.set_cache_fns(fake_cache_bytes, fake_delete);
        assert_eq!(p.cached_bytes, 3_000_000_000);

        let row = &p.model().flat_rows()[row_of(&p, RowAction::DeleteCachedModels)];
        assert_eq!(row.label, "Cached models");
        assert_eq!(row.value, "3.0 GB", "the row shows the cached size");

        // First Enter arms: nothing is deleted, and the confirm line names
        // the size it is about to free.
        assert_eq!(enter_on_action(&mut p, RowAction::DeleteCachedModels), None);
        assert!(p.delete_armed);
        assert_eq!(
            FAKE_DELETES.load(Ordering::Relaxed),
            0,
            "armed, not deleted"
        );
        assert!(
            p.model()
                .flat_rows()
                .iter()
                .any(|r| r.kind == RowKind::Info && r.value.contains("press Enter again")),
            "the armed line asks for confirmation"
        );

        // The second Enter deletes and reports the freed bytes.
        press(&mut p, KeyCode::Enter);
        assert!(!p.delete_armed);
        assert_eq!(FAKE_DELETES.load(Ordering::Relaxed), 1);
        assert_eq!(p.cached_bytes, 0, "the displayed size follows the disk");
        assert_eq!(
            p.model().flat_rows()[row_of(&p, RowAction::DeleteCachedModels)].value,
            "none"
        );

        // An arrow key cancels a fresh arm (so the confirm never lingers).
        FAKE_CACHE.store(1_000, Ordering::Relaxed);
        p.set_cache_fns(fake_cache_bytes, fake_delete);
        focus_action(&mut p, RowAction::DeleteCachedModels);
        press(&mut p, KeyCode::Enter);
        assert!(p.delete_armed);
        press(&mut p, KeyCode::Down);
        assert!(!p.delete_armed);
        assert_eq!(
            FAKE_DELETES.load(Ordering::Relaxed),
            1,
            "still just one delete"
        );

        // An empty cache says so instead of arming a pointless confirmation.
        FAKE_CACHE.store(0, Ordering::Relaxed);
        p.set_cache_fns(fake_cache_bytes, fake_delete);
        focus_action(&mut p, RowAction::DeleteCachedModels);
        assert_eq!(
            p.model().flat_rows()[row_of(&p, RowAction::DeleteCachedModels)].value,
            "none"
        );
        press(&mut p, KeyCode::Enter);
        assert!(!p.delete_armed);
        assert_eq!(
            FAKE_DELETES.load(Ordering::Relaxed),
            1,
            "no delete on empty"
        );
    }

    /// DC-058: the splash intro is a plain on/off row, on by default.
    #[test]
    fn the_splash_intro_is_a_plain_toggle() {
        let mut p = panel();
        {
            let rows = p.model().flat_rows();
            let row = &rows[row_of(&p, RowAction::ToggleSplash)];
            assert_eq!(row.label, "Splash intro");
            assert!(row.on, "the splash is on by default");
            assert_eq!(row.value, "");
        }
        assert!(p.draft.ui.splash);
        enter_on_action(&mut p, RowAction::ToggleSplash);
        assert!(!p.draft.ui.splash);
        assert!(!p.model().flat_rows()[row_of(&p, RowAction::ToggleSplash)].on);
        enter_on_action(&mut p, RowAction::ToggleSplash);
        assert!(p.draft.ui.splash);
    }

    /// Task 097 (DC-084): the Appearance section carries the animation master
    /// and one indented switch per registered effect (shown only while the
    /// master is on); flipping a row flips the draft and reaches Save.
    #[test]
    fn the_animation_switches_mirror_the_registry() {
        let mut p = panel();

        // The master, on by default.
        let master = &p.model().flat_rows()[row_of(&p, RowAction::ToggleAnimations)];
        assert_eq!(master.label, "Animations");
        assert!(master.on, "animations are on by default");
        assert!(p.draft.ui.animations);

        // One indented switch per registered effect, in registry order, all on.
        let keys: Vec<&str> = p
            .model()
            .flat_rows()
            .iter()
            .filter_map(|row| match row.action {
                Some(RowAction::ToggleAnimation(key)) => Some(key),
                _ => None,
            })
            .collect();
        assert_eq!(
            keys,
            crate::anim::EFFECTS
                .iter()
                .map(|spec| spec.key)
                .collect::<Vec<_>>()
        );
        for spec in &crate::anim::EFFECTS {
            let row = &p.model().flat_rows()[row_of(&p, RowAction::ToggleAnimation(spec.key))];
            assert!(row.label.starts_with("  "), "{} is indented", spec.key);
            assert!(row.on, "{} is on by default", spec.key);
            assert_eq!(row.kind, RowKind::Toggle);
            assert!(row.hint.is_some(), "{} has a hint", spec.key);
        }

        // Flipping an effect row flips the draft and reaches Save.
        enter_on_action(&mut p, RowAction::ToggleAnimation("clear"));
        assert!(!p.draft.ui.animation.clear);
        assert!(
            !p.model().flat_rows()[row_of(&p, RowAction::ToggleAnimation("clear"))].on,
            "the chip follows the draft"
        );
        assert!(!p.final_config().ui.animation.clear);
        assert!(
            p.final_config().ui.animation.output,
            "only the flipped effect moved"
        );

        // The master hides (not disables) the per-effect rows when it is off.
        enter_on_action(&mut p, RowAction::ToggleAnimations);
        assert!(!p.draft.ui.animations);
        assert!(
            p.model()
                .flat_rows()
                .iter()
                .all(|row| !matches!(row.action, Some(RowAction::ToggleAnimation(_)))),
            "with the master off the per-effect rows are hidden"
        );
        assert_eq!(
            p.model().flat_rows()[row_of(&p, RowAction::ToggleAnimations)].label,
            "Animations",
            "the master row itself survives"
        );

        // And turning it back on restores them.
        enter_on_action(&mut p, RowAction::ToggleAnimations);
        assert!(p.draft.ui.animations);
        assert_eq!(
            p.model()
                .flat_rows()
                .iter()
                .filter(|row| matches!(row.action, Some(RowAction::ToggleAnimation(_))))
                .count(),
            crate::anim::EFFECTS.len()
        );
    }

    #[test]
    fn the_startup_banner_cycles_always_first_launch_never() {
        // Card 040/066: every launch by default, with the row on the panel.
        let mut p = panel();
        let rows = p.model().flat_rows();
        let row = &rows[row_of(&p, RowAction::CycleBanner)];
        assert_eq!(row.label, "Startup banner");
        assert_eq!(row.value, "always");
        assert_eq!(p.draft.ui.banner, BannerMode::Always);
        enter_on_action(&mut p, RowAction::CycleBanner);
        assert_eq!(p.draft.ui.banner, BannerMode::FirstLaunch);
        enter_on_action(&mut p, RowAction::CycleBanner);
        assert_eq!(p.draft.ui.banner, BannerMode::Never);
        enter_on_action(&mut p, RowAction::CycleBanner);
        assert_eq!(p.draft.ui.banner, BannerMode::Always);
    }

    /// DC-066: the Language row cycles `ui.language` auto → en → sv and only
    /// edits the draft; the panel itself keeps its language until Save.
    #[test]
    fn the_language_row_cycles_auto_en_sv_in_the_draft() {
        let mut p = panel();
        let row = &p.model().flat_rows()[row_of(&p, RowAction::CycleLanguage)];
        assert_eq!(row.label, "Language");
        assert_eq!(row.value, "Auto (system)");
        assert_eq!(p.draft.ui.language, "auto");
        assert!(!p.dirty());

        enter_on_action(&mut p, RowAction::CycleLanguage);
        assert_eq!(p.draft.ui.language, "en");
        assert_eq!(
            p.model().flat_rows()[row_of(&p, RowAction::CycleLanguage)].value,
            "English"
        );
        enter_on_action(&mut p, RowAction::CycleLanguage);
        assert_eq!(p.draft.ui.language, "sv");
        assert_eq!(
            p.model().flat_rows()[row_of(&p, RowAction::CycleLanguage)].value,
            "Svenska"
        );
        // Back to auto, and the draft is dirty because it left the start value.
        enter_on_action(&mut p, RowAction::CycleLanguage);
        assert_eq!(p.draft.ui.language, "auto");
        assert!(!p.dirty());

        // `←/→` is the same cycle (`change_value`).
        focus_action(&mut p, RowAction::CycleLanguage);
        press(&mut p, KeyCode::Left);
        assert_eq!(p.draft.ui.language, "sv");
        press(&mut p, KeyCode::Right);
        assert_eq!(p.draft.ui.language, "auto");
    }

    /// The Language row's selection flows into the Save outcome (and thus the
    /// config + `apply_config`).
    #[test]
    fn saving_the_language_reaches_the_outcome() {
        let mut p = panel();
        focus_action(&mut p, RowAction::CycleLanguage);
        press(&mut p, KeyCode::Right); // auto → en
        match p.save_outcome() {
            SettingsOutcome::Saved { config, .. } => assert_eq!(config.ui.language, "en"),
            other => panic!("expected Saved, got {other:?}"),
        }
    }

    #[test]
    fn endpoint_and_text_width_edit_and_commit() {
        let mut p = panel();
        // The Endpoint row edits llm.base_url.
        enter_on_action(&mut p, RowAction::EditEndpoint);
        assert_eq!(p.editing, Some(EditTarget::Endpoint));
        p.draft.llm.base_url.clear();
        for c in "http://box:11434/v1".chars() {
            press(&mut p, KeyCode::Char(c));
        }
        press(&mut p, KeyCode::Enter);
        assert_eq!(p.editing, None);
        assert_eq!(p.draft.llm.base_url, "http://box:11434/v1");
        assert_eq!(p.final_config().llm.base_url, "http://box:11434/v1");

        // The Text width row edits ui.text_width; only digits are accepted.
        let mut p = panel();
        enter_on_action(&mut p, RowAction::EditTextWidth);
        assert_eq!(p.editing, Some(EditTarget::TextWidth));
        p.text_width_text.clear();
        press(&mut p, KeyCode::Char('x'));
        assert_eq!(p.text_width_text, "");
        press(&mut p, KeyCode::Char('8'));
        press(&mut p, KeyCode::Char('0'));
        press(&mut p, KeyCode::Enter);
        assert_eq!(p.final_config().ui.text_width, 80);

        // Empty / "0" means full width (the config's sentinel).
        let mut p = panel();
        p.text_width_text = "0".to_owned();
        assert_eq!(p.final_config().ui.text_width, 0);
        p.text_width_text = String::new();
        assert_eq!(p.final_config().ui.text_width, 0);
    }

    #[test]
    fn saving_fetch_config_reaches_the_config() {
        let mut p = panel();
        // The sub-flow wires the fetch config; Save carries it through.
        p.draft.tools.fetch.enabled = true;
        p.draft.tools.fetch.managed = false;
        p.draft.tools.fetch.base_url = Some("http://crawl:11235".to_owned());
        p.draft.tools.fetch.api_key = Some("tok".to_owned());
        let outcome = enter_on_action(&mut p, RowAction::Save);
        match outcome {
            Some(SettingsOutcome::Saved { config, .. }) => {
                assert!(config.tools.fetch.enabled);
                assert_eq!(
                    config.tools.fetch.base_url.as_deref(),
                    Some("http://crawl:11235")
                );
                assert_eq!(config.tools.fetch.api_key.as_deref(), Some("tok"));
            }
            other => panic!("expected Saved, got {other:?}"),
        }
    }

    #[test]
    fn the_model_surfaces_the_parity_rows() {
        // Task 059: the newer configurable options are on the panel with the
        // right labels, values, and toggle states.
        let p = panel();
        let rows = p.model().flat_rows();
        let row = |action: RowAction| {
            rows.iter()
                .find(|r| r.action == Some(action))
                .unwrap_or_else(|| panic!("no row for {action:?}"))
        };
        assert_eq!(row(RowAction::EditEndpoint).label, "Endpoint URL");
        assert_eq!(
            row(RowAction::EditEndpoint).value,
            "https://api.openai.com/v1",
            "the endpoint row shows llm.base_url"
        );
        assert!(
            row(RowAction::EditEndpoint).test,
            "the endpoint carries [Test]"
        );
        assert_eq!(row(RowAction::ToggleNotes).label, "Notes");
        assert!(row(RowAction::ToggleNotes).on, "notes default on");
        assert_eq!(row(RowAction::ToggleMemory).label, "Memory cwd scoping");
        assert!(row(RowAction::ToggleMemory).on, "cwd scoping default on");
        assert!(row(RowAction::ToggleSplash).on, "splash default on");
        assert_eq!(row(RowAction::ToggleSplash).value, "");
        assert_eq!(row(RowAction::EditTextWidth).label, "Text width");
        assert_eq!(row(RowAction::EditTextWidth).value, "100");
        assert_eq!(row(RowAction::ToggleFetch).label, "Page fetching");
        assert_eq!(row(RowAction::ToggleFetch).value, "");
    }

    /// Task 109 (DC-096), requirement 7: `agent.approval_policy` is a config
    /// field *and* a settings row, and the two agree — the row shows the
    /// config's value, its cycle is the field's cycle, the AUTO value carries
    /// the warning, and Save writes it.
    #[test]
    fn the_approval_policy_row_agrees_with_the_config_field() {
        let mut p = panel();
        let find = |p: &SettingsPanel| {
            p.model()
                .flat_rows()
                .into_iter()
                .find(|r| r.action == Some(RowAction::CycleApprovalPolicy))
                .expect("an approval policy row")
        };
        let row = find(&p);
        assert_eq!(row.label, "Approval policy");
        assert_eq!(
            row.value, "Confirm risky",
            "the row shows agent.approval_policy"
        );
        assert!(!row.on, "it is a cycling row, not a toggle");
        assert!(
            row.hint
                .as_deref()
                .is_some_and(|hint| hint.contains("destructive")),
            "{:?}",
            row.hint
        );

        // The row's cycle walks the config field's values, in order.
        enter_on_action(&mut p, RowAction::CycleApprovalPolicy);
        assert_eq!(
            p.draft.agent.approval_policy,
            ApprovalPolicyConfig::ConfirmAll
        );
        assert_eq!(find(&p).value, "Confirm all");
        enter_on_action(&mut p, RowAction::CycleApprovalPolicy);
        assert_eq!(p.draft.agent.approval_policy, ApprovalPolicyConfig::Auto);
        let auto_row = find(&p);
        assert_eq!(auto_row.value, "Auto (AUTO)");
        // The warning lives on the row itself, not only in the runtime banner.
        assert!(
            auto_row
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("AUTO")),
            "{:?}",
            auto_row.hint
        );
        enter_on_action(&mut p, RowAction::CycleApprovalPolicy);
        assert_eq!(
            p.draft.agent.approval_policy,
            ApprovalPolicyConfig::ConfirmRisky,
            "the cycle wraps"
        );

        // Save carries it, and the config round-trips through the file shape.
        enter_on_action(&mut p, RowAction::CycleApprovalPolicy);
        enter_on_action(&mut p, RowAction::CycleApprovalPolicy);
        match p.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)) {
            Some(SettingsOutcome::Saved { config, .. }) => {
                assert_eq!(config.agent.approval_policy, ApprovalPolicyConfig::Auto);
            }
            other => panic!("expected Saved, got {other:?}"),
        }
    }

    #[test]
    fn every_wizard_writable_field_has_a_panel_surface() {
        // DC-050: the parity invariant. Each field the wizard can set must be
        // reachable from a panel row/action (or be deliberately file-only and
        // documented as such — the journal caps and `open_terminal.base_url`).
        let p = panel();
        let actions: Vec<RowAction> = p
            .model()
            .flat_rows()
            .into_iter()
            .filter_map(|row| row.action)
            .collect();
        for (field, action) in [
            ("llm.mode", RowAction::ToggleAi),
            ("llm.base_url", RowAction::EditEndpoint),
            ("llm.api_key", RowAction::EditApiKey),
            ("llm.model", RowAction::EditModel),
            ("llm.context_size", RowAction::EditContext),
            ("tools.searxng.*", RowAction::ToggleSearch),
            ("tools.fetch.*", RowAction::ToggleFetch),
            ("tools.journal.enabled", RowAction::ToggleJournal),
            ("tools.notes.enabled", RowAction::ToggleNotes),
            ("tools.memory.same_cwd_only", RowAction::ToggleMemory),
            ("ui.theme", RowAction::CycleTheme),
            ("ui.splash", RowAction::ToggleSplash),
            ("ui.text_width", RowAction::EditTextWidth),
            ("ui.ghost", RowAction::ToggleGhost),
            ("agent.approval_policy", RowAction::CycleApprovalPolicy),
        ] {
            assert!(
                actions.contains(&action),
                "{field} has no panel row/action (DC-050)"
            );
        }
        // `llm.local_model` is only reachable in the local-model mode.
        let mut native = panel();
        native.draft.llm.mode = LlmMode::Native;
        assert!(
            native
                .model()
                .flat_rows()
                .iter()
                .any(|row| row.action == Some(RowAction::CycleLocalModel)),
            "llm.local_model has no panel row/action (DC-050)"
        );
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
    fn tab_walks_every_row_including_the_buttons_and_wraps() {
        let mut p = panel();
        let rows = p.model().flat_rows();
        let focusable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.action.is_some())
            .map(|(i, _)| i)
            .collect();
        assert!(focusable.len() > 2, "panel has several focusable rows");
        assert_eq!(p.focus, focusable[0]);

        // Tab steps one focusable row forward — straight into the next section
        // rather than onto its (non-focusable) title.
        press(&mut p, KeyCode::Tab);
        assert_eq!(p.focus, focusable[1]);

        // Walking forward reaches the Save and Cancel buttons, then wraps back
        // to the first row after a full cycle.
        let mut seen = vec![p.focus];
        for _ in 1..focusable.len() {
            press(&mut p, KeyCode::Tab);
            seen.push(p.focus);
        }
        assert_eq!(p.focus, focusable[0], "Tab wraps back to the first row");
        for action in [RowAction::Save, RowAction::Cancel] {
            assert!(
                seen.iter().any(|i| rows[*i].action == Some(action)),
                "{action:?} was never reachable by Tab: {seen:?}"
            );
        }

        // Shift+Tab — `BackTab` (`ESC[Z`) from a real terminal — walks
        // backwards and wraps to the last focusable row.
        let _ = p.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE));
        assert_eq!(p.focus, *focusable.last().expect("focusable rows"));
        // The SHIFT-modifier spelling (extended-keyboard terminals) agrees.
        let _ = p.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(p.focus, focusable[focusable.len() - 2]);
    }

    /// DC-114: Home/End jump to the first/last focusable row (the one-key
    /// jump the grammar promises).
    #[test]
    fn home_and_end_jump_to_the_first_and_last_row() {
        let mut p = panel();
        let focusable: Vec<usize> = p
            .model()
            .flat_rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| row.action.is_some())
            .map(|(i, _)| i)
            .collect();
        let first = *focusable.first().expect("focusable rows");
        let last = *focusable.last().expect("focusable rows");
        // End jumps to the last row (Cancel), Home back to the first.
        press(&mut p, KeyCode::End);
        assert_eq!(p.focus, last);
        press(&mut p, KeyCode::Home);
        assert_eq!(p.focus, first);
        // Home/End agree with a full walk.
        let mut walked = panel();
        for _ in 0..focusable.len() {
            press(&mut walked, KeyCode::Tab);
        }
        assert_eq!(walked.focus, first, "Tab wraps back to Home's row");
    }

    /// DC-114: committing the endpoint arms the debounced, keyless probe (and
    /// clears any stale result); nothing runs on the UI thread.
    #[test]
    fn committing_the_endpoint_arms_the_reachability_probe() {
        let mut p = panel();
        assert!(
            !p.draft.llm.base_url.trim().is_empty(),
            "the test config has an endpoint"
        );
        enter_on_action(&mut p, RowAction::EditEndpoint);
        assert_eq!(p.editing, Some(EditTarget::Endpoint));
        press(&mut p, KeyCode::Char('x'));
        press(&mut p, KeyCode::Enter); // commit
        assert_eq!(p.editing, None);
        assert!(
            p.reach_debounce.pending(),
            "committing the endpoint arms the probe"
        );
        assert!(p.llm_test.running().is_none(), "nothing on the UI thread");

        // An empty URL cancels it.
        enter_on_action(&mut p, RowAction::EditEndpoint);
        for _ in 0..p.draft.llm.base_url.len() + 1 {
            press(&mut p, KeyCode::Backspace);
        }
        press(&mut p, KeyCode::Enter);
        assert!(!p.reach_debounce.pending(), "an empty URL cancels");
    }

    #[test]
    fn mouse_clicks_have_key_equivalents() {
        // Every RowAction is reachable by keys (the parity requirement):
        // navigating with arrows alone must be able to land on each of them.
        // A fresh panel per action: activating the AI chip changes which rows
        // exist (DC-053).
        for action in [
            RowAction::ToggleAi,
            RowAction::EditEndpoint,
            RowAction::EditModel,
            RowAction::EditApiKey,
            RowAction::EditContext,
            RowAction::ToggleSearch,
            RowAction::ToggleFetch,
            RowAction::ToggleJournal,
            RowAction::ToggleNotes,
            RowAction::ToggleMemory,
            RowAction::ToggleSplash,
            RowAction::EditTextWidth,
            RowAction::ToggleReadOnly,
            RowAction::CycleApprovalPolicy,
            RowAction::Save,
            RowAction::Cancel,
        ] {
            // enter_on_action navigates with Down only and lands on the row.
            let mut p = panel();
            let _ = enter_on_action(&mut p, action);
        }
        // The local-model row is reachable in the local mode.
        let mut native = panel();
        native.draft.llm.mode = LlmMode::Native;
        let _ = enter_on_action(&mut native, RowAction::CycleLocalModel);
    }

    #[test]
    fn mouse_hover_only_repaints_on_target_change() {
        let mut p = panel();
        p.size = (80, 24);
        let model = p.model();
        let lay = layout::layout(80, 24, &model, 0);
        // The layout is in the frame's inner coordinates; the panel's border
        // adds one column and one row back on.
        let rect = lay.row_rects[0].expect("row visible");
        let event = mouse_event(MouseEventKind::Moved, rect.x + 3 + 1, rect.y + 1);
        assert_eq!(p.handle_mouse(&event), MouseResult::Changed);
        // Same target again: no repaint.
        assert_eq!(p.handle_mouse(&event), MouseResult::Unchanged);
        // A click activates (Save button exits the panel).
        let save = mouse_event(
            MouseEventKind::Down(MouseButton::Left),
            lay.save_rect.x + 1 + 1,
            lay.save_rect.y + 1,
        );
        match p.handle_mouse(&save) {
            MouseResult::Exit(outcome) => {
                assert!(matches!(outcome, SettingsOutcome::Saved { .. }))
            }
            other => panic!("expected Exit(Saved), got {other:?}"),
        }
    }

    /// Open a web-search sub-flow on the panel (tests).
    fn open_searxng(p: &mut SettingsPanel, setup: SearxngSetup) {
        p.subflow = Some(Subflow::Searxng(setup));
    }

    /// Open a page-fetching sub-flow on the panel (tests).
    fn open_fetch(p: &mut SettingsPanel, setup: FetchSetup) {
        p.subflow = Some(Subflow::Fetch(setup));
    }

    #[test]
    fn subflow_opens_and_esc_returns_to_the_panel() {
        let mut p = panel();
        enter_on_action(&mut p, RowAction::ToggleSearch);
        assert!(p.subflow.is_some());
        assert!(matches!(
            p.searxng_setup().map(|setup| &setup.phase),
            Some(SetupPhase::Detecting)
        ));
        // Esc closes the sub-flow; focus lands back on the tool row.
        press(&mut p, KeyCode::Esc);
        assert!(p.subflow.is_none());
        assert_eq!(p.focus, row_of(&p, RowAction::ToggleSearch));
    }

    #[test]
    fn fetch_subflow_opens_and_esc_returns_to_the_panel() {
        let mut p = panel();
        enter_on_action(&mut p, RowAction::ToggleFetch);
        assert!(matches!(
            p.fetch_setup().map(|setup| &setup.phase),
            Some(fetch::Phase::Choosing { .. })
        ));
        // Esc closes it; focus lands back on the page-fetching row.
        press(&mut p, KeyCode::Esc);
        assert!(p.subflow.is_none());
        assert_eq!(p.focus, row_of(&p, RowAction::ToggleFetch));
    }

    #[test]
    fn fetch_subflow_choose_off_disables_and_closes() {
        let mut p = panel();
        p.draft.tools.fetch.enabled = true;
        p.draft.tools.fetch.managed = true;
        open_fetch(&mut p, FetchSetup::starting(true));
        // Options: 0 = own fetcher, 1 = connect, 2 = off.
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Enter);
        assert!(p.subflow.is_none(), "the sub-flow closed");
        assert!(!p.draft.tools.fetch.enabled);
        assert!(!p.draft.tools.fetch.managed);
    }

    #[test]
    fn fetch_subflow_installed_own_wires_managed_and_closes() {
        let mut p = panel();
        open_fetch(&mut p, FetchSetup::starting(true));
        press(&mut p, KeyCode::Enter); // choose "own fetcher" (already installed)
        assert!(matches!(
            p.fetch_setup().map(|setup| &setup.phase),
            Some(fetch::Phase::Success { .. })
        ));
        assert!(p.draft.tools.fetch.enabled);
        assert!(p.draft.tools.fetch.managed);
        // Enter on Success closes it.
        press(&mut p, KeyCode::Enter);
        assert!(p.subflow.is_none());
        assert_eq!(p.focus, row_of(&p, RowAction::ToggleFetch));
    }

    #[test]
    fn fetch_subflow_skip_disables_from_every_phase() {
        for phase in [
            fetch::Phase::Choosing { focus: 0 },
            fetch::Phase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            fetch::Phase::Installing {
                detail: String::new(),
            },
            fetch::Phase::Success {
                detail: String::new(),
            },
            fetch::Phase::Failed {
                message: "boom".to_owned(),
            },
        ] {
            let mut p = panel();
            p.draft.tools.fetch.enabled = true;
            open_fetch(
                &mut p,
                FetchSetup {
                    phase: phase.clone(),
                    token: String::new(),
                    installed: false,
                    progress: None,
                },
            );
            press(&mut p, KeyCode::Char('s'));
            assert!(p.subflow.is_none(), "phase {phase:?} did not close");
            assert!(!p.draft.tools.fetch.enabled, "phase {phase:?}");
        }
    }

    #[test]
    fn the_fetch_row_test_probes_md_and_never_silently_wires_a_failure() {
        // The endpoint connection test and the page-fetching [Test] both go
        // through async jobs; the fetch [Test] only exists against a
        // configured crawl4ai server.
        let mut p = panel();
        let row = row_of(&p, RowAction::ToggleFetch);
        // Off: no [Test] button on the row.
        let lay = layout::layout(80, 24, &p.model(), 0);
        assert!(lay.test_rect(row).is_none());
        // Configured (enabled, not managed, with a URL): the button appears.
        p.draft.tools.fetch.enabled = true;
        p.draft.tools.fetch.managed = false;
        p.draft.tools.fetch.base_url = Some("http://localhost:11235".to_owned());
        let lay = layout::layout(80, 24, &p.model(), 0);
        let rect = lay.test_rect(row).expect("test button on a configured row");
        assert_eq!(
            lay.hit_test(rect.x + 1, rect.y),
            HitTarget::Test(row),
            "the button hit-tests to its row"
        );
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
        open_searxng(
            &mut p,
            panel_mode(Some(("http://localhost:8888".to_owned(), "s".to_owned()))),
        );
        press(&mut p, KeyCode::Enter); // reuse the found instance
        assert!(matches!(
            p.searxng_setup().map(|setup| &setup.phase),
            Some(SetupPhase::Success { .. })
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
        open_searxng(&mut p, panel_mode(None));
        // Options when nothing was found: 0 = connect, 1 = install, 2 = off.
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Down);
        press(&mut p, KeyCode::Enter);
        assert!(p.subflow.is_none(), "the sub-flow closed");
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
            open_searxng(&mut p, SearxngSetup::with_paths(phase.clone(), None, false));
            press(&mut p, KeyCode::Char('s'));
            assert!(p.subflow.is_none(), "phase {phase:?} did not close");
            assert!(!p.draft.tools.searxng.enabled, "phase {phase:?}");
        }
    }

    #[test]
    fn subflow_connect_types_and_saves_on_enter() {
        let mut p = panel();
        open_searxng(
            &mut p,
            SearxngSetup::with_paths(
                SetupPhase::Connect {
                    found: None,
                    address: String::new(),
                    test: None,
                    testing: false,
                },
                None,
                false,
            ),
        );
        // Everything types into the one address field — a URL's characters
        // included (no digits-only field left).
        for c in "http://localhost:8888".chars() {
            press(&mut p, KeyCode::Char(c));
        }
        match p.searxng_setup().map(|setup| &setup.phase) {
            Some(SetupPhase::Connect { address, .. }) => {
                assert_eq!(address, "http://localhost:8888");
            }
            other => panic!("expected Connect, got {other:?}"),
        }
        // DC-114: an address edit arms the debounced probe; nothing runs on
        // the UI thread.
        assert!(p.search_debounce.pending(), "an edit arms the probe");
        // Backspace edits the same field.
        press(&mut p, KeyCode::Backspace);
        match p.searxng_setup().map(|setup| &setup.phase) {
            Some(SetupPhase::Connect { address, .. }) => {
                assert_eq!(address, "http://localhost:888");
            }
            other => panic!("expected Connect, got {other:?}"),
        }
        // DC-114: Enter saves the typed address (the check is advisory).
        press(&mut p, KeyCode::Enter);
        assert!(p.draft.tools.searxng.enabled, "the address saved");
        assert_eq!(
            p.draft.tools.searxng.base_url.as_deref(),
            Some("http://localhost:888")
        );
        assert!(matches!(
            p.searxng_setup().map(|setup| &setup.phase),
            Some(SetupPhase::Success { managed: false, .. })
        ));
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
        open_searxng(
            &mut p,
            SearxngSetup::with_paths(SetupPhase::Detecting, None, false),
        );
        if let Some(Subflow::Searxng(setup)) = p.subflow.as_mut() {
            setup.progress = Some(progress);
        }
        p.tick();
        assert!(matches!(
            p.searxng_setup().map(|setup| &setup.phase),
            Some(SetupPhase::Mode { .. })
        ));
    }

    /// Task 075, DC-064: the section bar is gone — its state rides the section
    /// headings instead, so there is no second row of titles to highlight (and
    /// nothing that can read as a stray selection when the focus sits on a
    /// button).
    #[test]
    fn every_section_heading_carries_its_state() {
        let p = panel();
        let states: Vec<(String, String)> = p
            .model()
            .sections
            .iter()
            .enumerate()
            .map(|(si, section)| {
                let state = p
                    .section_state(si)
                    .unwrap_or_else(|| panic!("no state for {}", section.title));
                (section.title.clone(), state)
            })
            .collect();
        assert_eq!(
            states,
            vec![
                ("AI".to_owned(), "endpoint".to_owned()),
                ("Tools".to_owned(), "3 on".to_owned()),
                (
                    "Appearance".to_owned(),
                    crate::theme::current().name.to_owned()
                ),
                ("General".to_owned(), "read-write".to_owned()),
            ]
        );
        // The rendered headings end with the state, so the overview survives.
        // The panel is taller than the default test size so every section
        // (Appearance carries the animation block) is inside the viewport.
        let mut p = panel();
        p.size = (100, 50);
        let backend = ratatui::backend::TestBackend::new(100, 50);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal.draw(|f| p.render(f)).expect("draw");
        let text = buffer_text(terminal.backend().buffer(), 100, 50);
        assert!(text.contains("AI — endpoint"), "{text}");
        assert!(text.contains("Tools — 3 on"), "{text}");
        assert!(text.contains("General — read-write"), "{text}");
    }

    /// Item 5 of the owner's report: with the AI off, the endpoint fields are
    /// gone — one row, not a form that cannot do anything.
    #[test]
    fn the_ai_fields_are_hidden_when_the_assistant_is_off() {
        let mut p = panel();
        p.draft.llm.mode = LlmMode::Disabled;
        let actions: Vec<RowAction> = p
            .model()
            .flat_rows()
            .into_iter()
            .filter_map(|row| row.action)
            .collect();
        assert_eq!(actions.first(), Some(&RowAction::ToggleAi));
        for hidden in [
            RowAction::EditEndpoint,
            RowAction::EditApiKey,
            RowAction::EditModel,
            RowAction::EditContext,
        ] {
            assert!(!actions.contains(&hidden), "{hidden:?} must be hidden");
        }
        // The row says what "off" means and how to undo it.
        let rows = p.model().flat_rows();
        let mode = rows
            .iter()
            .find(|row| row.action == Some(RowAction::ToggleAi))
            .expect("AI row");
        assert!(!mode.on);
        assert!(mode.value.is_empty(), "no kind to show when off");
        assert!(mode
            .hint
            .as_deref()
            .is_some_and(|hint| hint.contains("turns the assistant on")));
    }

    /// Item 2 of the owner's report: the terminal is not a setting — it is one
    /// note in the Tools section, and no row to edit or toggle.
    #[test]
    fn the_terminal_is_a_note_not_a_row() {
        let p = panel();
        let rows = p.model().flat_rows();
        assert!(
            !rows.iter().any(|row| row.label == "Open Terminal"),
            "the Open Terminal row is gone"
        );
        assert!(
            rows.iter()
                .any(|row| row.kind == RowKind::Info && row.value.contains("Open Terminal")),
            "one informational note stays"
        );
        assert!(
            !rows.iter().any(|row| row.label.starts_with("Set up")),
            "no duplicate 'Set up …' rows: {}",
            rows.iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    #[test]
    fn slash_filters_rows_and_enter_lands_on_a_match() {
        let mut p = panel();
        press(&mut p, KeyCode::Char('/'));
        for c in "theme".chars() {
            press(&mut p, KeyCode::Char(c));
        }
        // Live filter: only the matching row survives (buttons stay).
        let labels: Vec<String> = p
            .model()
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .map(|row| row.label.clone())
            .collect();
        assert_eq!(labels, vec!["Theme".to_owned()], "only the match stays");
        press(&mut p, KeyCode::Enter);
        assert_eq!(p.focused_action(), Some(RowAction::CycleTheme));
        // Esc clears the applied filter before it would cancel the panel.
        press(&mut p, KeyCode::Esc);
        assert!(p.filter.is_empty());
        assert!(p.model().flat_rows().len() > 1, "rows come back");
    }

    #[test]
    fn question_mark_opens_help_and_any_key_closes_it() {
        let mut p = panel();
        press(&mut p, KeyCode::Char('?'));
        assert!(p.help);
        // Any key closes it, and it never reaches the rows.
        assert_eq!(press(&mut p, KeyCode::Char('x')), None);
        assert!(!p.help);
    }

    #[test]
    fn dirty_tracks_edits_and_ctrl_s_saves() {
        let mut p = panel();
        assert!(!p.dirty(), "an untouched panel is clean");
        // `←/→` is the tool row's switch (task 075); Enter opens the setup.
        focus_action(&mut p, RowAction::ToggleSearch);
        press(&mut p, KeyCode::Left);
        assert!(p.dirty(), "a toggle marks the draft unsaved");
        let outcome = p.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(matches!(outcome, Some(SettingsOutcome::Saved { .. })));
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
