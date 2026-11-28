//! The LLM screen: how Basher should talk to a model, the endpoint fields, the
//! model picker, the managed local model (card 041, DC-053), the context size,
//! and an asynchronous connection test.
//!
//! `Enter` continues (card 037: it never has a side effect, except that a local
//! model must be downloaded before the wizard can finish). `Ctrl+T` runs the
//! connection test and `d` opens the model picker (endpoint) or starts/cancels
//! the model download (local); both run in the background and report through a
//! spinner/progress line, so the event loop never blocks.
//!
//! The mode is three focusable rows (task 075, DC-064): an OpenAI-compatible
//! endpoint, a local model Basher runs itself (`LlmMode::Native`), or no AI at
//! all (`LlmMode::Disabled`). `↑/↓` and `Tab`/`Shift+Tab` all walk the focus
//! between rows and `Enter` picks the focused mode — no jump-to-end, no hidden
//! `←/→` step (DC-114). `Home`/`End` jump to the first/last row.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::Frame;

use crate::config::LlmMode;
use crate::i18n::{t, ta};
use crate::llm::Model;
use crate::sidecar::gpu::{self, Flavor};
use crate::sidecar::llamacpp::{self, CuratedModel};
use crate::sidecar::{policy, release};
use crate::theme;
use crate::widgets::combobox::Combobox;

use super::{
    continue_row, dim_style, draw, draw_footer, draw_header, draw_truncated, draw_wrapped,
    error_style, focused_style, plain_style, spinner, text_field_row_at, value_column,
    wrapped_rows, Flow, Screen, TestLine, WizardShared, LABEL_COLUMN, VALUE_COLUMN,
};

/// The LLM screen's fields. Which ones are reachable depends on the mode
/// (see [`focused_fields`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The "OpenAI-compatible endpoint" mode radio (task 075).
    ModeEndpoint,
    /// The "local model" mode radio.
    ModeLocal,
    /// The "no AI" mode radio.
    ModeOff,
    BaseUrl,
    ApiKey,
    Model,
    /// The managed local-model radio list (card 041).
    LocalModel,
    ContextSize,
    /// The local-model download action (card 041).
    Download,
    /// The screen's continue action (task 044).
    Continue,
}

/// The mode radio that selects `mode` (task 075: each mode is its own focus
/// stop, so `↑/↓` + `Enter` chooses it — the wizard's fields all work that way).
#[must_use]
pub fn mode_field(mode: LlmMode) -> Field {
    match mode {
        LlmMode::OpenAiCompatible => Field::ModeEndpoint,
        LlmMode::Native => Field::ModeLocal,
        LlmMode::Disabled => Field::ModeOff,
    }
}

/// The mode a mode radio selects (`None` = the field is not a mode radio).
#[must_use]
pub fn field_mode(field: Field) -> Option<LlmMode> {
    match field {
        Field::ModeEndpoint => Some(LlmMode::OpenAiCompatible),
        Field::ModeLocal => Some(LlmMode::Native),
        Field::ModeOff => Some(LlmMode::Disabled),
        _ => None,
    }
}

/// Focus order for a mode (Down/Tab walks forward, Up/Shift+Tab backward,
/// wrapping). The three mode radios are always walkable (task 075): `↑/↓`
/// reaches them from anywhere and `Enter` picks one; the body below them is
/// what depends on the mode.
#[must_use]
pub fn focused_fields(mode: LlmMode) -> Vec<Field> {
    let mut fields = vec![Field::ModeEndpoint, Field::ModeLocal, Field::ModeOff];
    match mode {
        LlmMode::OpenAiCompatible => fields.extend([
            Field::BaseUrl,
            Field::ApiKey,
            Field::Model,
            Field::ContextSize,
            Field::Continue,
        ]),
        LlmMode::Native => fields.extend([
            Field::LocalModel,
            Field::ContextSize,
            Field::Download,
            Field::Continue,
        ]),
        LlmMode::Disabled => fields.push(Field::Continue),
    }
    fields
}

/// The footer legend; the entry at [`PRIMARY_CONTINUE`] is rendered bright.
fn llm_hints() -> Vec<(&'static str, String)> {
    vec![
        // DC-114: `Tab`/`Shift+Tab` and `↑/↓` are the same walk — the legend
        // spells out both so neither is a surprise.
        ("↑/↓/Tab", t("wizard-hint-field")),
        ("←/→", t("wizard-hint-change")),
        ("Ctrl+T", t("wizard-hint-test")),
        ("⏎", t("wizard-hint-select-continue")),
        ("Esc", t("wizard-hint-back")),
    ]
}

/// Index of the footer hint that continues the flow.
const PRIMARY_CONTINUE: usize = 3;

/// The key that runs the connection test (a bare `t` would be swallowed by
/// the address and key fields; card 037).
const TEST_KEY: &str = "Ctrl+T";

/// The state of the model fetch relative to the current base URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchState {
    /// No fetch for the current base URL yet.
    Pending,
    /// A fetch succeeded (see [`WizardShared::models`]).
    Ready,
    /// The last fetch failed (see [`WizardShared::fetch_error`]); the model
    /// field degrades to free text.
    Failed,
}

/// A running or finished managed-model download (card 041). The thread owns
/// the transfer; the screen polls this snapshot for the progress line.
struct LlamaDownload {
    state: Arc<Mutex<DownloadState>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
struct DownloadState {
    model: String,
    received: u64,
    total: u64,
    done: bool,
    /// A cancel or a failure, rendered as the progress line's message.
    error: Option<String>,
}

impl LlamaDownload {
    fn start(candidate: &'static CuratedModel, paths: llamacpp::LlamaPaths) -> Self {
        let state = Arc::new(Mutex::new(DownloadState {
            model: candidate.id.to_owned(),
            received: 0,
            total: candidate.download_bytes,
            done: false,
            error: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_cancel = cancel.clone();
        std::thread::spawn(move || {
            let mut report = |progress: llamacpp::LlamaProgress| {
                if let Ok(mut current) = thread_state.lock() {
                    current.received = progress.received;
                    current.total = progress.total;
                }
            };
            let outcome = llamacpp::download_model(&paths, candidate, &thread_cancel, &mut report);
            if let Ok(mut current) = thread_state.lock() {
                match outcome {
                    Ok(llamacpp::DownloadOutcome::Installed(_)) => {
                        current.done = true;
                        current.received = current.total;
                    }
                    Ok(llamacpp::DownloadOutcome::Cancelled) => {
                        current.error = Some(t("wizard-llm-download-paused"));
                    }
                    Err(err) => current.error = Some(err.to_string()),
                }
            }
        });
        Self { state, cancel }
    }

    fn snapshot(&self) -> Option<DownloadState> {
        self.state.lock().ok().map(|state| state.clone())
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether the transfer is still in flight (cancelled/failed/completed all
    /// count as finished).
    fn running(&self) -> bool {
        self.snapshot()
            .is_some_and(|state| !state.done && state.error.is_none())
    }
}

/// A running or finished *runtime* install (card 073, DC-062): the official
/// llama.cpp archive for the detected backend. It is the model download's
/// prerequisite, so the screen chains them.
struct RuntimeDownload {
    state: Arc<Mutex<RuntimeState>>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
struct RuntimeState {
    flavor: String,
    received: u64,
    total: u64,
    done: bool,
    /// A cancel or a failure, rendered as the progress line's message.
    error: Option<String>,
}

impl RuntimeDownload {
    fn start(flavor: Flavor, paths: llamacpp::LlamaPaths) -> Self {
        let pinned = release::asset(flavor);
        let state = Arc::new(Mutex::new(RuntimeState {
            flavor: flavor.key().to_owned(),
            received: 0,
            total: pinned.bytes,
            done: false,
            error: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_cancel = cancel.clone();
        std::thread::spawn(move || {
            let mut report = |progress: llamacpp::LlamaProgress| {
                if let Ok(mut current) = thread_state.lock() {
                    current.received = progress.received;
                    current.total = progress.total;
                }
            };
            let outcome = release::install(&paths, flavor, &thread_cancel, &mut report);
            if let Ok(mut current) = thread_state.lock() {
                match outcome {
                    Ok(_) => {
                        current.done = true;
                        current.received = current.total;
                    }
                    Err(err) => {
                        current.error = Some(if thread_cancel.load(Ordering::Relaxed) {
                            t("wizard-llm-download-paused")
                        } else {
                            err.to_string()
                        });
                    }
                }
            }
        });
        Self { state, cancel }
    }

    fn snapshot(&self) -> Option<RuntimeState> {
        self.state.lock().ok().map(|state| state.clone())
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn running(&self) -> bool {
        self.snapshot()
            .is_some_and(|state| !state.done && state.error.is_none())
    }
}

/// The LLM screen: one focus position, a model combobox, an inline error, and
/// the managed-model download state.
pub struct LlmScreen {
    focus: Field,
    model_box: Combobox,
    /// The cursor's row in the local-model list (the mode radios' pattern, one
    /// level down): `↑/↓` walks it, `Enter` picks, `←/→` stays a shortcut, and
    /// it may sit on a model that is not the selected one.
    local_model_cursor: usize,
    /// Inline validation error shown when the user tries to advance.
    error: Option<String>,
    /// Open the model dropdown as soon as the in-flight fetch lands (`d`, or
    /// entering the Model row).
    open_on_fetch: bool,
    /// The in-flight/finished local-model download (card 041).
    download: Option<LlamaDownload>,
    /// The runtime install (card 073, DC-062), when one is running.
    runtime: Option<RuntimeDownload>,
}

impl LlmScreen {
    /// A new screen focused on the Mode field.
    #[must_use]
    pub fn new() -> Self {
        let mut model_box = Combobox::new();
        model_box.close();
        Self {
            focus: Field::ModeEndpoint,
            model_box,
            local_model_cursor: 0,
            error: None,
            open_on_fetch: false,
            download: None,
            runtime: None,
        }
    }

    /// Focus the radio for `mode`: the wizard lands the cursor on the active
    /// choice instead of always on the first one (task 075).
    pub(crate) fn focus_mode(&mut self, mode: LlmMode) {
        self.focus = mode_field(mode);
    }

    /// Whether the managed-model download is in flight (the wizard loop keeps
    /// repainting while it is).
    #[must_use]
    pub fn downloading(&self) -> bool {
        self.download.as_ref().is_some_and(LlamaDownload::running)
            || self.runtime.as_ref().is_some_and(RuntimeDownload::running)
    }

    /// Translate a key press (dropdown closed) into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        // Ctrl+T tests the connection from any row and in any state: a bare
        // `t` stays available to the address and key fields.
        if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
            self.start_test(shared);
            return Flow::Stay;
        }

        // While the dropdown is open, the combobox owns the keys.
        if self.focus == Field::Model && self.model_box.is_open() {
            return self.handle_dropdown_key(key, shared);
        }

        match key.code {
            // DC-114: `↑`/`↓` and `Tab`/`Shift+Tab` all walk the focus between
            // rows — identical meaning, wrapping, no jump-to-end. A default
            // terminal delivers Shift+Tab as `BackTab` (`ESC[Z`), not `Tab` +
            // the SHIFT modifier, so both spellings walk back (DC-078).
            KeyCode::Up | KeyCode::BackTab => {
                self.walk(-1, shared);
                Flow::Stay
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.walk(-1, shared);
                Flow::Stay
            }
            KeyCode::Down | KeyCode::Tab => {
                self.walk(1, shared);
                Flow::Stay
            }
            // Home/End jump straight to the first/last row — DC-114's one-key
            // jump, replacing the old `Tab`-to-end.
            KeyCode::Home => {
                self.focus_edge(false, shared);
                Flow::Stay
            }
            KeyCode::End => {
                self.focus_edge(true, shared);
                Flow::Stay
            }
            // `←/→` stays a shortcut for the mode rows; `Enter` picks one. The
            // cursor follows the mode, so the two markers never disagree (press
            // `←` twice and the cursor sits on `No AI`, not on `Endpoint` with
            // `No AI` selected — task 075).
            KeyCode::Left | KeyCode::Right if field_mode(self.focus).is_some() => {
                cycle_mode(shared);
                self.focus = mode_field(shared.config.llm.mode);
                self.error = None;
                Flow::Stay
            }
            KeyCode::Left | KeyCode::Right if self.focus == Field::LocalModel => {
                cycle_local_model(shared);
                // The shortcut drags the cursor with the selection, so the two
                // markers never disagree (the mode radios' rule).
                self.sync_local_model_cursor(shared);
                self.error = None;
                Flow::Stay
            }
            // `d` on the endpoint's model row opens the picker (fetching if
            // needed); on the local model/download rows it starts or cancels
            // the managed download (card 041).
            KeyCode::Char('d') | KeyCode::Char('D') if self.focus == Field::Model => {
                self.open_model_picker(shared);
                Flow::Stay
            }
            KeyCode::Char('d') | KeyCode::Char('D')
                if shared.config.llm.mode == LlmMode::Native =>
            {
                self.toggle_download(shared);
                Flow::Stay
            }
            KeyCode::Enter => self.on_enter(shared),
            KeyCode::Esc => Flow::Back,
            KeyCode::Char(c) => {
                self.on_char(c, shared);
                Flow::Stay
            }
            KeyCode::Backspace => {
                self.on_backspace(shared);
                Flow::Stay
            }
            _ => Flow::Stay,
        }
    }

    /// Keys while the model dropdown is open.
    fn handle_dropdown_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        match key.code {
            KeyCode::Up => {
                self.model_box.move_up();
                Flow::Stay
            }
            KeyCode::Down => {
                self.model_box.move_down();
                Flow::Stay
            }
            // Esc closes the dropdown without changing the model.
            KeyCode::Esc => {
                self.model_box.close();
                Flow::Stay
            }
            KeyCode::Enter => {
                if self.model_box.filtered_items().count() == 0 {
                    // Free-text escape hatch: accept the raw query as a custom
                    // model.
                    shared.config.llm.model = self.model_box.query().to_owned();
                    shared.context_auto = false;
                } else if let Some(picked) = self.model_box.select_highlighted() {
                    shared.config.llm.model = picked.to_owned();
                    apply_context_for_model(shared, &picked);
                }
                self.model_box.close();
                Flow::Stay
            }
            KeyCode::Char(c) => {
                self.model_box.type_char(c);
                Flow::Stay
            }
            KeyCode::Backspace => {
                self.model_box.backspace();
                Flow::Stay
            }
            _ => Flow::Stay,
        }
    }

    /// Walk the focus one row in `delta`'s direction — the shared `↑`/`↓` and
    /// `Tab`/`Shift+Tab` path (DC-114). Inside the local-model list it moves
    /// the list cursor; at either end of the list it moves the field focus.
    fn walk(&mut self, delta: isize, shared: &mut WizardShared) {
        if !self.move_local_model_cursor(delta, shared) {
            self.move_focus(delta, shared);
        }
    }

    /// Move the focus one field (wrapping); entering the Model field fetches
    /// the model list when needed, and entering the local-model list lands the
    /// cursor on the selected model.
    fn move_focus(&mut self, delta: isize, shared: &mut WizardShared) {
        let order = focused_fields(shared.config.llm.mode);
        let index = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(order.len() as isize) as usize;
        self.focus = order[next];
        self.enter_field(shared);
    }

    /// Jump the focus to the first (`last = false`) or last (`last = true`)
    /// row — the `Home`/`End` jump (DC-114).
    fn focus_edge(&mut self, last: bool, shared: &mut WizardShared) {
        let order = focused_fields(shared.config.llm.mode);
        let Some(target) = (if last { order.last() } else { order.first() }).copied() else {
            return;
        };
        self.focus = target;
        self.enter_field(shared);
    }

    /// The side effects of landing on a field: warm/close the model dropdown
    /// and keep the local-model cursor on the selected model.
    fn enter_field(&mut self, shared: &mut WizardShared) {
        match self.focus {
            Field::Model => self.on_model_focus(shared),
            Field::LocalModel => {
                self.sync_local_model_cursor(shared);
                self.model_box.close();
            }
            _ => self.model_box.close(),
        }
    }

    /// The row the local-model cursor sits on, clamped to the list (the list
    /// can shrink when the selection changes).
    fn cursor_index(&self, shared: &WizardShared) -> usize {
        let len = wizard_model_list(shared).len();
        self.local_model_cursor.min(len.saturating_sub(1))
    }

    /// Land the cursor on the selected model (called when the list is entered).
    fn sync_local_model_cursor(&mut self, shared: &WizardShared) {
        let models = wizard_model_list(shared);
        let current = selected_local_model(shared).map(|model| model.id);
        self.local_model_cursor = models
            .iter()
            .position(|model| Some(model.id) == current)
            .unwrap_or(0);
    }

    /// Move the cursor within the local-model list (`↑`/`↓`), keeping the field
    /// focus — the mode radios' pattern, one level down. Returns `false` at
    /// either end, so the caller moves the field focus instead: `↓` from the
    /// last model reaches the context field, `↑` from the first reaches the
    /// mode radios.
    fn move_local_model_cursor(&mut self, delta: isize, shared: &mut WizardShared) -> bool {
        if self.focus != Field::LocalModel {
            return false;
        }
        let len = wizard_model_list(shared).len() as isize;
        let next = self.cursor_index(shared) as isize + delta;
        if next < 0 || next >= len {
            return false;
        }
        self.local_model_cursor = next as usize;
        self.error = None;
        true
    }

    /// Land on the first field below the mode radios after a mode was picked
    /// (task 075), mirroring what a `↓` right after `Enter` would do.
    fn step_into_body(&mut self, shared: &mut WizardShared) {
        let order = focused_fields(shared.config.llm.mode);
        self.focus = order
            .iter()
            .find(|field| field_mode(**field).is_none())
            .copied()
            .unwrap_or(Field::Continue);
        self.enter_field(shared);
    }

    /// Gained focus on the Model field: fetch the model list for the current
    /// base URL when it has not been fetched, then open the dropdown (or
    /// degrade to free text on failure / empty URL).
    /// Entering the model row warms the endpoint's list in the background
    /// (card 037: the fetch never blocks the UI). A ready list opens the
    /// dropdown; a failure leaves the field as free text.
    fn on_model_focus(&mut self, shared: &mut WizardShared) {
        // Task 044: focusing the field never opens the picker by itself —
        // Enter must always mean "continue", so the dropdown is opened
        // deliberately with `d` (or by the `d` fetch landing).
        if shared.config.llm.base_url.trim().is_empty() {
            self.model_box.close();
            self.model_box.set_items(Vec::new());
            shared.fetch_error = Some(t("wizard-llm-need-base-url"));
            return;
        }
        match shared.fetch_state() {
            // Ready/Pending: closed, but the list may be warmed up so the
            // picker opens instantly when asked for.
            FetchState::Ready => self.model_box.close(),
            FetchState::Pending => {
                self.open_on_fetch = false;
                if shared.model_fetch.running().is_none() {
                    self.start_model_fetch(shared);
                }
            }
            FetchState::Failed => self.model_box.close(),
        }
    }

    /// Enter: on a mode radio, pick that mode; on the download row, start the
    /// install; anywhere else validate the draft and continue. `Ctrl+T` tests
    /// the connection, `d` opens the model picker (card 037).
    fn on_enter(&mut self, shared: &mut WizardShared) -> Flow {
        // A mode radio: Enter picks a *different* choice and steps into its
        // fields (task 075). On the radio that is already active it falls
        // through to continue — the wizard's `Enter` still moves forward.
        if let Some(mode) = field_mode(self.focus) {
            if shared.config.llm.mode != mode {
                select_mode(shared, mode);
                self.error = None;
                self.step_into_body(shared);
                return Flow::Stay;
            }
        }
        // A local-model row: Enter picks the model under the cursor (the mode
        // radios' pattern). On the already-selected row it falls through to
        // validate/continue, so hammering Enter still walks the wizard forward.
        if self.focus == Field::LocalModel {
            let cursor_id = wizard_model_list(shared)
                .get(self.cursor_index(shared))
                .map(|candidate| candidate.id);
            if let Some(id) = cursor_id {
                if shared.config.llm.local_model.as_deref() != Some(id) {
                    shared.config.llm.local_model = Some(id.to_owned());
                    self.sync_local_model_cursor(shared);
                    self.error = None;
                    return Flow::Stay;
                }
            }
        }
        // Enter on the download row is the install action.
        if self.focus == Field::Download {
            self.toggle_download(shared);
            return Flow::Stay;
        }
        if let Some(message) = validate(shared) {
            self.error = Some(message);
            return Flow::Stay;
        }
        // A local model must exist on disk before the wizard can finish; the
        // download is explicit and resumable (card 041), never silent.
        if shared.config.llm.mode == LlmMode::Native {
            let Some(candidate) = selected_local_model(shared) else {
                self.error = Some(t("wizard-llm-pick-model"));
                return Flow::Stay;
            };
            if !local_model_installed(candidate) {
                if self.downloading() {
                    self.error = Some(t("wizard-llm-still-downloading"));
                } else {
                    self.toggle_download(shared);
                    self.error = Some(ta(
                        "wizard-llm-downloading-enter",
                        &[("model", candidate.label.to_string())],
                    ));
                }
                return Flow::Stay;
            }
        }
        self.error = None;
        Flow::Next
    }

    /// `d`/Enter on the local rows: start the managed download, or cancel a
    /// running one (the partial file is kept for a resume).
    fn toggle_download(&mut self, shared: &mut WizardShared) {
        if self.downloading() {
            if let Some(download) = &self.download {
                download.cancel();
            }
            if let Some(runtime) = &self.runtime {
                runtime.cancel();
            }
            self.error = Some(t("wizard-llm-pausing"));
            return;
        }
        // DC-062: the official runtime comes first — the curated model cannot
        // run without it, and the flavor is not the user's choice.
        if let Some(paths) = llamacpp::LlamaPaths::default_dirs() {
            let flavor = gpu::detection().flavor;
            if release::installed(&paths, flavor).is_none() {
                self.runtime = Some(RuntimeDownload::start(flavor, paths));
                self.error = None;
                return;
            }
        }
        let Some(candidate) = selected_local_model(shared) else {
            self.error = Some(t("wizard-llm-pick-model-first"));
            return;
        };
        if local_model_installed(candidate) {
            self.error = Some(ta(
                "wizard-llm-already-installed",
                &[("model", candidate.label.to_string())],
            ));
            return;
        }
        let Some(paths) = llamacpp::LlamaPaths::default_dirs() else {
            self.error = Some(t("wizard-llm-no-home"));
            return;
        };
        self.download = Some(LlamaDownload::start(candidate, paths));
        self.error = None;
    }

    fn on_char(&mut self, c: char, shared: &mut WizardShared) {
        self.error = None;
        match self.focus {
            Field::ModeEndpoint | Field::ModeLocal | Field::ModeOff => {}
            Field::BaseUrl => {
                shared.config.llm.base_url.push(c);
                // An address change invalidates the last test (card 037): the
                // connection line must never describe a URL that is gone.
                shared.llm_test.clear();
            }
            Field::ApiKey => shared.config.llm.api_key.push(c),
            Field::Model => match shared.fetch_state() {
                FetchState::Ready => {
                    // Typing re-opens the dropdown and filters again.
                    self.model_box.open();
                    self.model_box.type_char(c);
                }
                // The list is on its way (or absent): the character edits the
                // model name directly, so typing is never lost (card 037).
                _ => shared.config.llm.model.push(c),
            },
            Field::ContextSize => {
                if c.is_ascii_digit() {
                    shared.context_text.push(c);
                    shared.context_auto = false;
                }
            }
            Field::LocalModel | Field::Download | Field::Continue => {}
        }
    }

    fn on_backspace(&mut self, shared: &mut WizardShared) {
        match self.focus {
            Field::BaseUrl => {
                shared.config.llm.base_url.pop();
                shared.llm_test.clear();
            }
            Field::ApiKey => {
                shared.config.llm.api_key.pop();
            }
            Field::Model => {
                if shared.fetch_state() == FetchState::Failed {
                    shared.config.llm.model.pop();
                } else {
                    self.model_box.backspace();
                }
            }
            Field::ContextSize => {
                if shared.context_text.pop().is_some() {
                    shared.context_auto = false;
                }
            }
            Field::ModeEndpoint
            | Field::ModeLocal
            | Field::ModeOff
            | Field::LocalModel
            | Field::Download
            | Field::Continue => {}
        }
    }

    /// `Ctrl+T`: run the connection test on a background thread (card 037).
    /// The spinner line renders while it runs; the result replaces it.
    fn start_test(&mut self, shared: &mut WizardShared) {
        self.error = None;
        if shared.config.llm.mode == LlmMode::Disabled {
            shared
                .llm_test
                .set(TestLine::failed(&t("wizard-llm-test-no-ai")));
            return;
        }
        if shared.config.llm.mode == LlmMode::Native {
            shared
                .llm_test
                .set(TestLine::failed(&t("wizard-llm-test-managed")));
            return;
        }
        let url = shared.config.llm.base_url.trim().to_owned();
        if url.is_empty() {
            shared
                .llm_test
                .set(TestLine::failed(&t("wizard-llm-need-base-url")));
            return;
        }
        let key = api_key_for_request(shared);
        let model = shared.config.llm.model.trim().to_owned();
        shared.llm_test.start(
            url.clone(),
            move || match crate::setup::llm::test_connection(&url, key, &model) {
                Ok(message) => TestLine::ok(message),
                Err(message) => TestLine::failed(message),
            },
        );
    }

    /// `d`: open the model picker, fetching the list first when needed.
    fn open_model_picker(&mut self, shared: &mut WizardShared) {
        match shared.fetch_state() {
            FetchState::Ready => self.model_box.open(),
            FetchState::Pending => {
                self.open_on_fetch = true;
                if shared.model_fetch.running().is_none() {
                    self.start_model_fetch(shared);
                }
            }
            FetchState::Failed => {
                // The endpoint lists no models: type the name by hand.
                self.error = Some(
                    shared
                        .fetch_error
                        .clone()
                        .unwrap_or_else(|| t("wizard-llm-no-models")),
                );
            }
        }
    }

    /// Fetch the endpoint's model list on a background thread (card 037); the
    /// result is consumed by [`LlmScreen::tick`].
    fn start_model_fetch(&mut self, shared: &mut WizardShared) {
        let url = shared.config.llm.base_url.trim().to_owned();
        if url.is_empty() {
            shared.fetch_error = Some(t("wizard-llm-need-base-url"));
            return;
        }
        let key = api_key_for_request(shared);
        shared.model_fetch.start(url.clone(), move || {
            let result = crate::setup::llm::fetch_models(&url, key);
            (url, result)
        });
    }

    /// Consume a finished model fetch between frames (card 037): the dropdown
    /// gets the fetched items and opens when the user asked for it; a failure
    /// degrades the field to free text with the error inline.
    pub fn tick(&mut self, shared: &mut WizardShared) {
        // DC-062: when the runtime install lands, the model download starts on
        // its own — one key press takes an empty machine to a running model.
        if let Some(state) = self.runtime.as_ref().and_then(RuntimeDownload::snapshot) {
            if state.done {
                self.runtime = None;
                if let Some(candidate) = selected_local_model(shared) {
                    if !local_model_installed(candidate) && self.download.is_none() {
                        if let Some(paths) = llamacpp::LlamaPaths::default_dirs() {
                            self.download = Some(LlamaDownload::start(candidate, paths));
                        }
                    }
                }
            }
        }
        while let Some((url, outcome)) = shared.model_fetch.take() {
            let ok = outcome.is_ok();
            apply_fetch_result(shared, &url, outcome);
            if ok {
                self.model_box
                    .set_items(shared.models.iter().map(|model| model.id.clone()).collect());
                if self.open_on_fetch {
                    self.model_box.open();
                }
            } else {
                self.model_box.close();
            }
            self.open_on_fetch = false;
        }
    }

    /// Paint the screen: the mode choice, the mode's fields (or the no-AI
    /// note), the connection line, and the footer.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        draw_header(f, Screen::Llm);
        draw(f, 2, 2, &t("wizard-llm-mode-question"), plain_style());
        // One value column for the whole screen, measured from the widest
        // label it will draw, so copy and layout cannot collide (BR-028).
        let width = f.area().width;
        let extra = match shared.config.llm.mode {
            LlmMode::Native => self.native_prefixes(shared),
            LlmMode::OpenAiCompatible => self.endpoint_prefixes(),
            LlmMode::Disabled => Vec::new(),
        };
        let value_x = self.column_for(width, &extra);
        self.render_mode_row(f, shared, value_x);
        match shared.config.llm.mode {
            LlmMode::OpenAiCompatible => self.render_endpoint(f, shared, value_x),
            LlmMode::Native => self.render_native(f, shared, value_x),
            LlmMode::Disabled => self.render_disabled(f),
        }
    }

    /// The three mode labels, in row order.
    fn mode_labels(&self) -> [String; 3] {
        [
            t("wizard-llm-mode-endpoint"),
            t("wizard-llm-mode-local"),
            t("wizard-llm-mode-off"),
        ]
    }

    /// The column this screen's values start at: two columns past the widest
    /// `prefix` (a row's marker + label, drawn from `x=2`), never before
    /// [`VALUE_COLUMN`], and never so late that a value has fewer than twelve
    /// columns left.
    fn column_for(&self, width: u16, extra: &[String]) -> u16 {
        let mut prefixes: Vec<String> = self
            .mode_labels()
            .iter()
            .map(|label| format!("  ( ) {label}"))
            .collect();
        prefixes.extend(extra.iter().cloned());
        value_column(&prefixes, VALUE_COLUMN).min(width.saturating_sub(12).max(VALUE_COLUMN))
    }

    /// The label prefixes of the local-model screen's rows, for [`column_for`].
    fn native_prefixes(&self, shared: &WizardShared) -> Vec<String> {
        let mut prefixes = vec![
            format!("  {}", t("wizard-llm-context-size")),
            format!("  {}", t("wizard-llm-download-row")),
        ];
        for candidate in wizard_model_list(shared) {
            prefixes.push(format!("  ( ) {}", candidate.label));
        }
        prefixes
    }

    /// The label prefixes of the endpoint screen's rows, for [`column_for`].
    fn endpoint_prefixes(&self) -> Vec<String> {
        [
            t("wizard-llm-base-url"),
            t("wizard-llm-api-key"),
            t("wizard-llm-model-field"),
            t("wizard-llm-context-size"),
        ]
        .iter()
        .map(|label| format!("  {label}"))
        .collect()
    }

    /// The mode rows (task 075, DC-064): one focusable row per mode, so `↑/↓`
    /// walks them and `Enter` picks one. The active mode is bright, the focused
    /// row carries the marker — no hidden `←/→` step (the reason the old single
    /// focus stop read as "the list just swallowed the arrow keys").
    fn render_mode_row(&self, f: &mut Frame, shared: &WizardShared, value_x: u16) {
        let active = Style::default().fg(theme::ansi(15)).bold();
        let width = f.area().width;
        let options: [(Field, LlmMode, String, String); 3] = [
            (
                Field::ModeEndpoint,
                LlmMode::OpenAiCompatible,
                t("wizard-llm-mode-endpoint"),
                t("wizard-llm-mode-endpoint-tag"),
            ),
            (
                Field::ModeLocal,
                LlmMode::Native,
                t("wizard-llm-mode-local"),
                t("wizard-llm-mode-local-tag"),
            ),
            (
                Field::ModeOff,
                LlmMode::Disabled,
                t("wizard-llm-mode-off"),
                t("wizard-llm-mode-off-tag"),
            ),
        ];
        for (i, (field, mode, label, tag)) in options.iter().enumerate() {
            let focused = self.focus == *field;
            let selected = shared.config.llm.mode == *mode;
            let style = if focused {
                focused_style()
            } else if selected {
                active
            } else {
                dim_style()
            };
            let y = 3 + i as u16;
            draw_truncated(
                f,
                2,
                y,
                &format!(
                    "{} {} {label}",
                    if focused { ">" } else { " " },
                    if selected { "(•)" } else { "( )" }
                ),
                style,
            );
            // The one-word tag rides the shared value column, and only when it
            // fits whole: a half-word ("Basher kör den å") is worse than no tag
            // at all (BR-028).
            if value_x + tag.chars().count() as u16 <= width {
                draw(f, value_x, y, tag, dim_style());
            }
        }
    }

    /// The managed local-model list, its size/RAM/tool-calling facts, the
    /// context size, and the download progress/action (card 041).
    fn render_native(&self, f: &mut Frame, shared: &WizardShared, value_x: u16) {
        let width = f.area().width;
        let height = f.area().height;
        // The action row and the continue row are pinned to the bottom, so the
        // body above them can never paint over them (BR-028: at 44×18 the
        // download row used to land on top of "Fortsätt").
        let download_y = height.saturating_sub(6);
        let models: Vec<&CuratedModel> = wizard_model_list(shared);
        let selected = selected_local_model(shared);
        let focused = self.focus == Field::LocalModel;
        let cursor = self.cursor_index(shared);

        // `Modell` is a heading, not a field: the focus marker belongs on the
        // selected radio row, so the caption and the first model can never
        // share a row (BR-028: it printed `Modell( ) Gemma 4 E2B`).
        let mut y: u16 = 7;
        if y < download_y {
            draw(
                f,
                LABEL_COLUMN,
                y,
                &t("wizard-llm-model-label"),
                dim_style(),
            );
            y += 1;
        }

        let details: Vec<String> = models
            .iter()
            .map(|candidate| {
                ta(
                    "wizard-llm-model-detail",
                    &[
                        ("size", llamacpp::display_size(candidate.download_bytes)),
                        ("ram", llamacpp::display_size(candidate.ram_bytes_8k)),
                        (
                            "tools",
                            if candidate.tool_calling {
                                t("wizard-llm-tools")
                            } else {
                                t("wizard-llm-no-tools")
                            },
                        ),
                    ],
                )
            })
            .collect();
        let details_fit = details
            .iter()
            .all(|detail| value_x as usize + detail.chars().count() <= width as usize);

        // Vertical budget first: the action row and "Fortsätt" are pinned, the
        // state line may use what is left between the model block and them —
        // and none at all when the screen is short (BR-028: at 44×18 the old
        // layout painted the download row on top of the context field).
        let (status, status_style) = self.native_status(shared);
        let status_width = width.saturating_sub(4).max(1);
        let status_lines = wrapped_rows(&status, status_width);
        let model_rows = models.len() as u16 + u16::from(!details_fit);
        let status_room = download_y.saturating_sub(7 + model_rows + 2);
        let status_rows = status_lines.min(status_room);
        let body_bottom = download_y.saturating_sub(status_rows);

        for (index, (candidate, detail)) in models.iter().zip(&details).enumerate() {
            if y >= body_bottom {
                break;
            }
            let is_active = selected.is_some_and(|model| model.id == candidate.id);
            let is_cursor = focused && index == cursor;
            let style = if is_cursor {
                focused_style()
            } else if is_active {
                Style::default().fg(theme::ansi(15)).bold()
            } else {
                dim_style()
            };
            draw(
                f,
                2,
                y,
                &format!(
                    "{} {} {}",
                    if is_cursor { ">" } else { " " },
                    if is_active { "(•)" } else { "( )" },
                    candidate.label
                ),
                style,
            );
            if details_fit {
                draw(f, value_x, y, detail, dim_style());
                y += 1;
            } else if is_active && y + 1 < body_bottom {
                // Too narrow for a second column: the chosen model's facts get
                // their own wrapped line, the others keep just their name.
                y = draw_wrapped(
                    f,
                    LABEL_COLUMN + 2,
                    y + 1,
                    width.saturating_sub(LABEL_COLUMN + 4),
                    detail,
                    dim_style(),
                );
            } else {
                y += 1;
            }
        }

        // A blank line only when the screen can spare one.
        if y + 1 < body_bottom {
            y += 1;
        }
        let context = if shared.context_auto {
            ta(
                "wizard-llm-context-auto",
                &[("value", shared.context_text.clone())],
            )
        } else {
            shared.context_text.clone()
        };
        let context_focused = self.focus == Field::ContextSize;
        let hint = context_focused.then(|| t("wizard-llm-context-hint"));
        if y < body_bottom {
            text_field_row_at(
                f,
                y,
                &t("wizard-llm-context-size"),
                &context,
                context_focused,
                hint.as_deref(),
                value_x,
            );
            y += 1;
        }

        // The machine line: what will run the model. It used to read
        // `≈ 6.4 GB RAM vid 8k · Apple M2 (Metal) · 0 MB begärd` — a stale
        // "8k", and a token count printed as bytes (BR-028).
        if y < body_bottom {
            let note = match selected {
                Some(_) => Some(ta(
                    "wizard-llm-hardware",
                    &[("detect", gpu::detection().summary())],
                )),
                None if context_text_to_u64(&shared.context_text) == 0 => {
                    Some(t("wizard-llm-context-required"))
                }
                None => None,
            };
            if let Some(note) = note {
                let rows = wrapped_rows(&note, width.saturating_sub(LABEL_COLUMN));
                if y + rows <= body_bottom {
                    draw_wrapped(
                        f,
                        LABEL_COLUMN,
                        y,
                        width.saturating_sub(LABEL_COLUMN),
                        &note,
                        dim_style(),
                    );
                } else {
                    draw_truncated(f, LABEL_COLUMN, y, &note, dim_style());
                }
            }
        }

        // The state line, when the budget allows it. Wrapped, not cut: at 80
        // columns the old one lost "the Metal build … is not installed" behind
        // an ellipsis.
        if status_rows > 0 {
            let status_y = download_y - status_rows;
            if status_rows == status_lines {
                draw_wrapped(f, 2, status_y, status_width, &status, status_style);
            } else {
                draw_truncated(f, 2, status_y, &status, status_style);
            }
        }

        let runtime_installed = runtime_clause_is_ready();
        let download_size = selected.map_or_else(String::new, |model| {
            llamacpp::display_size(model.download_bytes)
        });
        let action = match self.runtime.as_ref().and_then(RuntimeDownload::snapshot) {
            Some(state) if state.error.is_some() => t("wizard-llm-resume"),
            Some(_) => t("wizard-llm-cancel"),
            None => match self.download.as_ref().and_then(LlamaDownload::snapshot) {
                Some(state) if state.done => t("wizard-llm-installed"),
                Some(state) if state.error.is_some() => t("wizard-llm-resume"),
                Some(_) => t("wizard-llm-cancel"),
                None if selected.is_some_and(local_model_installed) => {
                    if runtime_installed {
                        t("wizard-llm-installed")
                    } else {
                        ta(
                            "wizard-llm-get-build",
                            &[
                                ("backend", backend_name().to_string()),
                                (
                                    "size",
                                    // A byte count, not `16915889` (BR-028).
                                    llamacpp::display_size(
                                        release::asset(gpu::detection().flavor).bytes,
                                    ),
                                ),
                            ],
                        )
                    }
                }
                None if !runtime_installed => ta(
                    "wizard-llm-get-build",
                    &[
                        ("backend", backend_name().to_string()),
                        (
                            "size",
                            llamacpp::display_size(release::asset(gpu::detection().flavor).bytes),
                        ),
                    ],
                ),
                None => ta("wizard-llm-download", &[("size", download_size)]),
            },
        };
        let download_focused = self.focus == Field::Download;
        let download_style = if download_focused {
            focused_style()
        } else {
            plain_style()
        };
        draw(
            f,
            2,
            download_y,
            &format!(
                "{} {}",
                if download_focused { ">" } else { " " },
                t("wizard-llm-download-row")
            ),
            download_style,
        );
        draw_truncated(
            f,
            value_x,
            download_y,
            &action,
            if download_focused {
                download_style
            } else {
                dim_style()
            },
        );

        self.render_continue(f);
        self.render_error(f);
        draw_footer(f, &llm_hints(), PRIMARY_CONTINUE);
    }

    /// The runtime's install/progress line, when it has something to say.
    fn runtime_status(&self) -> Option<(String, Style)> {
        let state = self.runtime.as_ref().and_then(RuntimeDownload::snapshot)?;
        if let Some(error) = &state.error {
            return Some((format!("✗ {error}"), error_style()));
        }
        let backend = Flavor::from_key(&state.flavor).map_or("llama.cpp", Flavor::backend);
        if state.done {
            let version = gpu::runtime_version()
                .map(|line| format!(" ({line})"))
                .unwrap_or_default();
            return Some((
                ta(
                    "wizard-llm-build-installed",
                    &[("backend", backend.to_string()), ("version", version)],
                ),
                Style::default().fg(theme::ansi(2)),
            ));
        }
        let percent = state
            .received
            .saturating_mul(100)
            .checked_div(state.total)
            .unwrap_or(0)
            .min(100);
        Some((
            ta(
                "wizard-llm-build-downloading",
                &[
                    ("spin", spinner().to_string()),
                    ("backend", backend.to_string()),
                    ("percent", percent.to_string()),
                    ("done", llamacpp::display_size(state.received)),
                    ("total", llamacpp::display_size(state.total)),
                ],
            ),
            plain_style(),
        ))
    }

    /// The local model's install/progress line and its color.
    fn native_status(&self, shared: &WizardShared) -> (String, Style) {
        if let Some((text, style)) = self.runtime_status() {
            return (text, style);
        }
        let selected = selected_local_model(shared);
        // The runtime is a prerequisite: name its state before the model's.
        let runtime_clause = runtime_clause();
        if let Some(state) = self.download.as_ref().and_then(LlamaDownload::snapshot) {
            if let Some(candidate) = llamacpp::model(&state.model) {
                if state.done {
                    return (
                        ta(
                            "wizard-llm-model-installed",
                            &[
                                ("model", candidate.label.to_string()),
                                ("size", llamacpp::display_size(candidate.download_bytes)),
                            ],
                        ),
                        Style::default().fg(theme::ansi(2)),
                    );
                }
                if let Some(error) = state.error {
                    return (format!("✗ {error}"), error_style());
                }
                let percent = state
                    .received
                    .saturating_mul(100)
                    .checked_div(state.total)
                    .unwrap_or(0)
                    .min(100);
                return (
                    ta(
                        "wizard-llm-model-downloading",
                        &[
                            ("spin", spinner().to_string()),
                            ("model", candidate.label.to_string()),
                            ("percent", percent.to_string()),
                            ("done", llamacpp::display_size(state.received)),
                            ("total", llamacpp::display_size(state.total)),
                        ],
                    ),
                    plain_style(),
                );
            }
        }
        match selected {
            Some(candidate) if local_model_installed(candidate) => (
                ta(
                    "wizard-llm-installed-clause",
                    &[
                        ("model", candidate.label.to_string()),
                        ("size", llamacpp::display_size(candidate.download_bytes)),
                        ("clause", runtime_clause),
                    ],
                ),
                Style::default().fg(theme::ansi(2)),
            ),
            Some(candidate) => (
                ta(
                    "wizard-llm-not-downloaded",
                    &[
                        ("size", llamacpp::display_size(candidate.download_bytes)),
                        ("clause", runtime_clause),
                    ],
                ),
                dim_style(),
            ),
            None => (t("wizard-llm-pick-local"), dim_style()),
        }
    }

    /// The no-AI note.
    fn render_disabled(&self, f: &mut Frame) {
        let width = f.area().width.saturating_sub(6).max(1);
        let y = draw_wrapped(
            f,
            4,
            6,
            width,
            &t("wizard-llm-disabled-line1"),
            plain_style(),
        );
        draw_wrapped(
            f,
            4,
            y + 1,
            width,
            &t("wizard-llm-disabled-line2"),
            dim_style(),
        );
        self.render_continue(f);
        self.render_error(f);
        draw_footer(f, &llm_hints(), PRIMARY_CONTINUE);
    }

    /// The endpoint fields, the fetch state and the connection line.
    fn render_endpoint(&self, f: &mut Frame, shared: &WizardShared, value_x: u16) {
        let area = f.area();
        text_field_row_at(
            f,
            6,
            &t("wizard-llm-base-url"),
            &shared.config.llm.base_url,
            self.focus == Field::BaseUrl,
            (self.focus == Field::BaseUrl).then_some(t("wizard-llm-type-to-edit").as_str()),
            value_x,
        );
        let masked = "*".repeat(shared.config.llm.api_key.len());
        text_field_row_at(
            f,
            7,
            &t("wizard-llm-api-key"),
            &masked,
            self.focus == Field::ApiKey,
            (self.focus == Field::ApiKey).then_some(t("wizard-llm-type-to-edit").as_str()),
            value_x,
        );

        let mut y: u16 = 9;
        if self.model_box.is_open() {
            let visible = shared.models.len().min(8) as u16;
            self.model_box.render(
                f,
                Rect::new(4, 8, area.width.saturating_sub(4), 1 + visible),
            );
            y = 8 + 1 + visible;
        } else {
            text_field_row_at(
                f,
                8,
                &t("wizard-llm-model-field"),
                &shared.config.llm.model,
                self.focus == Field::Model,
                (self.focus == Field::Model).then_some(t("wizard-llm-model-hint").as_str()),
                value_x,
            );
            if shared.model_fetch.running().is_some() {
                let info = ta(
                    "wizard-llm-listing-models",
                    &[("spin", spinner().to_string())],
                );
                draw(
                    f,
                    area.width.saturating_sub(info.chars().count() as u16 + 2),
                    8,
                    &info,
                    dim_style(),
                );
            } else if shared.fetch_state() == FetchState::Ready {
                let info = ta(
                    "wizard-llm-pick-found",
                    &[("count", shared.models.len().to_string())],
                );
                draw(
                    f,
                    area.width.saturating_sub(info.chars().count() as u16 + 2),
                    8,
                    &info,
                    dim_style(),
                );
            }
            if let Some(err) = &shared.fetch_error {
                draw_truncated(f, 8, 9, err, error_style());
                y = 10;
            }
        }

        let context = if shared.context_auto {
            ta(
                "wizard-llm-context-auto",
                &[("value", shared.context_text.clone())],
            )
        } else {
            shared.context_text.clone()
        };
        text_field_row_at(
            f,
            y,
            &t("wizard-llm-context-size"),
            &context,
            self.focus == Field::ContextSize,
            (self.focus == Field::ContextSize).then_some(t("wizard-llm-context-hint").as_str()),
            value_x,
        );
        if context_text_to_u64(&shared.context_text) == 0 {
            draw(f, 6, y + 1, &t("wizard-llm-context-required"), dim_style());
        }
        y = y.saturating_add(2);

        // The connection line (card 037): a spinner while the test runs, the
        // result afterwards — never a frozen screen.
        match shared.llm_test.running() {
            Some(in_flight) => {
                let text = ta(
                    "wizard-llm-test-line",
                    &[
                        ("spin", spinner().to_string()),
                        ("target", in_flight.target.to_string()),
                        ("secs", in_flight.elapsed().as_secs().to_string()),
                    ],
                );
                draw_truncated(f, 2, y, &text, plain_style());
            }
            None => match shared.llm_test.last() {
                Some(line) if line.ok => {
                    let text = ta("wizard-llm-test-ok", &[("message", line.message.clone())]);
                    draw_truncated(f, 2, y, &text, Style::default().fg(theme::ansi(2)));
                }
                Some(line) => {
                    draw_truncated(f, 2, y, &t("wizard-llm-test-failed"), error_style());
                    let width = area.width.saturating_sub(6).max(1);
                    draw_wrapped(f, 6, y + 1, width, &line.message, error_style());
                }
                None => draw_truncated(
                    f,
                    2,
                    y,
                    &ta("wizard-llm-test-untested", &[("key", TEST_KEY.to_string())]),
                    dim_style(),
                ),
            },
        }

        self.render_continue(f);
        self.render_error(f);
        draw_footer(f, &llm_hints(), PRIMARY_CONTINUE);
    }

    /// The screen's continue action row (task 044).
    fn render_continue(&self, f: &mut Frame) {
        continue_row(f, &t("wizard-llm-continue"), self.focus == Field::Continue);
    }

    /// The inline validation error, just above the footer rule.
    fn render_error(&self, f: &mut Frame) {
        if let Some(err) = &self.error {
            let y = f.area().height.saturating_sub(4);
            draw_truncated(f, 2, y, &format!("⚠ {err}"), error_style());
        }
    }
}

/// Pick a mode explicitly (the radio rows, task 075). Entering the local mode
/// seeds the recommended model and a context size so the screen is never empty
/// (card 041; card 074: the model AND the context come from the machine, never
/// from a backend picker). A stored choice is respected.
pub fn select_mode(shared: &mut WizardShared, mode: LlmMode) {
    if shared.config.llm.mode == mode {
        return;
    }
    shared.config.llm.mode = mode;
    if mode == LlmMode::Native {
        let models: Vec<CuratedModel> = wizard_model_list(shared).into_iter().copied().collect();
        let (model_id, ctx) = match shared
            .detection
            .map(|detection| policy::choose(detection.vram_bytes(), &models))
        {
            Some(choice) => (choice.model_id.to_owned(), choice.ctx),
            None => (
                llamacpp::default_model().id.to_owned(),
                llamacpp::DEFAULT_CONTEXT_SIZE,
            ),
        };
        if shared.config.llm.local_model.is_none() {
            shared.config.llm.local_model = Some(model_id);
        }
        if context_text_to_u64(&shared.context_text) == 0 {
            shared.context_text = ctx.to_string();
            shared.context_auto = false;
        }
    }
}

/// Cycle the mode: endpoint → local model → no AI → endpoint. The `←/→`
/// shortcut on the mode rows; `Enter` picks a row through [`select_mode`].
pub fn cycle_mode(shared: &mut WizardShared) {
    let next = match shared.config.llm.mode {
        LlmMode::OpenAiCompatible => LlmMode::Native,
        LlmMode::Native => LlmMode::Disabled,
        LlmMode::Disabled => LlmMode::OpenAiCompatible,
    };
    select_mode(shared, next);
}

/// The detected backend's name ("Metal", "Vulkan", "CPU").
fn backend_name() -> &'static str {
    gpu::detection().flavor.backend()
}

/// Whether the official runtime for the detected backend is installed (and
/// therefore the curated model can run).
fn runtime_clause_is_ready() -> bool {
    let flavor = gpu::detection().flavor;
    llamacpp::LlamaPaths::default_dirs()
        .is_some_and(|paths| release::installed(&paths, flavor).is_some())
}

/// The runtime's state as a clause for the model line.
fn runtime_clause() -> String {
    let flavor = gpu::detection().flavor;
    if runtime_clause_is_ready() {
        return ta(
            "wizard-llm-runtime-ready",
            &[("backend", backend_name().to_string())],
        );
    }
    ta(
        "wizard-llm-build-missing",
        &[
            ("backend", backend_name().to_string()),
            ("size", llamacpp::display_size(release::asset(flavor).bytes)),
        ],
    )
}

/// Cycle the selected curated model (wizard models only; a settings-only
/// model such as the 9B stays selected until the user changes it).
pub fn cycle_local_model(shared: &mut WizardShared) {
    let models: Vec<&'static CuratedModel> = llamacpp::wizard_models().collect();
    if models.is_empty() {
        return;
    }
    let current = selected_local_model(shared).map(|model| model.id);
    let index = models
        .iter()
        .position(|model| Some(model.id) == current)
        .unwrap_or(0);
    let next = (index + 1) % models.len();
    shared.config.llm.local_model = Some(models[next].id.to_owned());
}

/// The curated model named by the draft, if any.
#[must_use]
pub fn selected_local_model(shared: &WizardShared) -> Option<&'static CuratedModel> {
    shared
        .config
        .llm
        .local_model
        .as_deref()
        .and_then(llamacpp::model)
}

/// The models the local screen lists: the onboarding set plus the selected
/// model when it is settings-only (so it stays visible and selectable).
#[must_use]
pub fn wizard_model_list(shared: &WizardShared) -> Vec<&'static CuratedModel> {
    let mut list: Vec<&'static CuratedModel> = llamacpp::wizard_models().collect();
    if let Some(selected) = selected_local_model(shared) {
        if !list.iter().any(|model| model.id == selected.id) {
            list.push(selected);
        }
    }
    list
}

/// Whether the curated model's GGUF is fully on disk.
#[must_use]
pub fn local_model_installed(candidate: &CuratedModel) -> bool {
    llamacpp::LlamaPaths::default_dirs()
        .is_some_and(|paths| llamacpp::model_installed(&paths, candidate))
}

/// The inline error when the user tries to advance with an incomplete
/// OpenAI-compatible setup; `None` when the screen may advance. Any mode other
/// than an endpoint always advances (nothing to validate, card 037).
#[must_use]
pub fn validate(shared: &WizardShared) -> Option<String> {
    if shared.config.llm.mode == LlmMode::Disabled {
        return None;
    }
    if shared.config.llm.mode == LlmMode::Native {
        let mut missing: Vec<String> = Vec::new();
        if shared.config.llm.local_model.is_none() {
            missing.push(t("wizard-llm-req-model"));
        }
        if context_text_to_u64(&shared.context_text) == 0 {
            missing.push(t("wizard-llm-req-context"));
        }
        return (!missing.is_empty()).then(|| missing.join(" · "));
    }
    let mut missing: Vec<String> = Vec::new();
    if shared.config.llm.base_url.trim().is_empty() {
        missing.push(t("wizard-llm-req-base-url"));
    }
    if shared.config.llm.model.trim().is_empty() {
        missing.push(t("wizard-llm-req-model"));
    }
    if context_text_to_u64(&shared.context_text) == 0 {
        missing.push(t("wizard-llm-req-context"));
    }
    (!missing.is_empty()).then(|| missing.join(" · "))
}

/// Parse the context-size draft (`0` when empty or not a number).
#[must_use]
pub fn context_text_to_u64(text: &str) -> u64 {
    text.trim().parse().unwrap_or(0)
}

/// The API key to use: the field's value when non-empty, else the env var's,
/// else the empty string.
#[must_use]
pub fn resolve_api_key(field: &str, env: Option<&str>) -> String {
    if !field.is_empty() {
        field.to_owned()
    } else {
        env.unwrap_or_default().to_owned()
    }
}

/// The bearer key for fetch/test requests (resolved, `None` when empty).
fn api_key_for_request(shared: &WizardShared) -> Option<String> {
    let key = resolve_api_key(&shared.config.llm.api_key, shared.env_api_key.as_deref());
    (!key.is_empty()).then_some(key)
}

/// Record a model-fetch outcome in the shared state. On success the context
/// size is auto-filled from the model the draft already names when the list
/// contains it; a single-model endpoint auto-fills from that model. With
/// several models and no match the field stays empty — the user picks a model
/// (which fills the size) or types a value; never guess.
pub fn apply_fetch_result(
    shared: &mut WizardShared,
    base_url: &str,
    result: Result<Vec<Model>, String>,
) {
    shared.fetched_for = Some(base_url.to_owned());
    match result {
        Ok(models) => {
            let current = shared.config.llm.model.clone();
            let source = crate::setup::llm::context_source(&models, &current);
            shared.models = models;
            if let Some(id) = source {
                apply_context_for_model(shared, &id);
            }
            shared.fetch_error = None;
        }
        Err(message) => {
            shared.models = Vec::new();
            shared.fetch_error = Some(message);
        }
    }
}

/// Set the context-size draft from `model_id`'s advertised context size.
/// `Some(n)` fills the field and marks it auto-detected; `None` (or an
/// unknown model) clears it — the value is required, there is no assumed
/// default.
pub fn apply_context_for_model(shared: &mut WizardShared, model_id: &str) {
    let Some(model) = shared.models.iter().find(|m| m.id == model_id) else {
        return;
    };
    match model.context_size {
        Some(n) => {
            shared.context_text = n.to_string();
            shared.context_auto = true;
        }
        None => {
            shared.context_text.clear();
            shared.context_auto = false;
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

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn shared_with_url() -> WizardShared {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.base_url = "http://localhost:11434/v1".to_owned();
        shared.config.llm.model = "qwen".to_owned();
        shared.context_text = "32768".to_owned();
        shared
    }

    #[test]
    fn validate_requires_all_three_fields() {
        let shared = WizardShared::from_prefill(&Config::default(), true);
        // Default prefill has a base URL and a model, but no context size.
        let error = validate(&shared).expect("should fail");
        assert!(error.contains("context size"));
    }

    #[test]
    fn validate_empty_base_and_model_are_named() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.base_url.clear();
        shared.config.llm.model.clear();
        let error = validate(&shared).expect("should fail");
        assert!(error.contains("base URL"));
        assert!(error.contains("model"));
    }

    #[test]
    fn validate_missing_context_blocks() {
        let mut shared = shared_with_url();
        shared.context_text.clear();
        let error = validate(&shared).expect("should fail");
        assert!(error.contains("context size"));
    }

    #[test]
    fn validate_zero_context_blocks() {
        let mut shared = shared_with_url();
        shared.context_text = "0".to_owned();
        assert!(validate(&shared).is_some());
    }

    #[test]
    fn validate_passes_when_complete() {
        let shared = shared_with_url();
        assert_eq!(validate(&shared), None);
    }

    #[test]
    fn validate_native_needs_a_model_and_context() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Native;
        // No model and no context yet: both are named.
        assert!(validate(&shared).is_some());
        shared.config.llm.local_model = Some("gemma-4-e4b".to_owned());
        shared.context_text = "8192".to_owned();
        assert_eq!(validate(&shared), None);
        shared.config.llm.local_model = None;
        assert!(validate(&shared).is_some());
    }

    #[test]
    fn context_text_parses_numbers() {
        assert_eq!(context_text_to_u64(" 131072 "), 131072);
        assert_eq!(context_text_to_u64(""), 0);
        assert_eq!(context_text_to_u64("abc"), 0);
    }

    #[test]
    fn apply_fetch_result_ready_state_and_auto_context() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.model = "a".to_owned();
        let models = vec![
            Model {
                id: "a".to_owned(),
                context_size: Some(131072),
            },
            Model {
                id: "b".to_owned(),
                context_size: None,
            },
        ];
        apply_fetch_result(&mut shared, "http://x", Ok(models));
        shared.config.llm.base_url = "http://x".to_owned();
        assert_eq!(shared.fetch_state(), FetchState::Ready);
        assert_eq!(shared.models.len(), 2);
        // The draft's own model ("a") is in the list: its context size fills.
        assert_eq!(shared.context_text, "131072");
        assert!(shared.context_auto);
    }

    #[test]
    fn fetch_does_not_guess_context_for_an_unrelated_draft_model() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.model = "gpt-4o".to_owned();
        let models = vec![
            Model {
                id: "a".to_owned(),
                context_size: Some(131072),
            },
            Model {
                id: "b".to_owned(),
                context_size: None,
            },
        ];
        apply_fetch_result(&mut shared, "http://x", Ok(models));
        // Several models and the draft names none of them: no auto-fill.
        assert_eq!(shared.context_text, "");
        assert!(!shared.context_auto);
    }

    #[test]
    fn single_model_fetch_autofills_its_context() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.model = String::new();
        let models = vec![Model {
            id: "only".to_owned(),
            context_size: Some(8192),
        }];
        apply_fetch_result(&mut shared, "http://x", Ok(models));
        assert_eq!(shared.context_text, "8192");
        assert!(shared.context_auto);
    }

    #[test]
    fn apply_fetch_result_failure_degrades_to_free_text() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        apply_fetch_result(&mut shared, "http://x", Err("nope".to_owned()));
        shared.config.llm.base_url = "http://x".to_owned();
        assert_eq!(shared.fetch_state(), FetchState::Failed);
        assert!(shared.models.is_empty());
        assert_eq!(shared.fetch_error.as_deref(), Some("nope"));
    }

    #[test]
    fn fetch_state_goes_pending_when_url_changes() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        apply_fetch_result(
            &mut shared,
            "http://x",
            Ok(vec![Model {
                id: "a".to_owned(),
                context_size: None,
            }]),
        );
        shared.config.llm.base_url = "http://y".to_owned();
        assert_eq!(shared.fetch_state(), FetchState::Pending);
    }

    #[test]
    fn apply_context_for_model_fills_and_clears() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.models = vec![
            Model {
                id: "a".to_owned(),
                context_size: Some(8192),
            },
            Model {
                id: "b".to_owned(),
                context_size: None,
            },
        ];
        apply_context_for_model(&mut shared, "a");
        assert_eq!(shared.context_text, "8192");
        assert!(shared.context_auto);
        apply_context_for_model(&mut shared, "b");
        assert_eq!(shared.context_text, "");
        assert!(!shared.context_auto);
    }

    #[test]
    fn resolve_api_key_prefers_field_then_env() {
        assert_eq!(resolve_api_key("sk-f", Some("sk-e")), "sk-f");
        assert_eq!(resolve_api_key("", Some("sk-e")), "sk-e");
        assert_eq!(resolve_api_key("", None), "");
    }

    #[test]
    fn mode_cycle_visits_all_three_honest_modes() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
        cycle_mode(&mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Native);
        // Entering the local mode seeds the recommended model and 8k context.
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e4b")
        );
        assert_eq!(shared.context_text, "8192");
        cycle_mode(&mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Disabled);
        cycle_mode(&mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
    }

    #[test]
    fn left_right_cycle_the_mode_on_focus() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(screen.focus, Field::ModeEndpoint);
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Native);
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Disabled);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
    }

    #[test]
    fn left_right_cycle_the_local_model() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        cycle_mode(&mut shared);
        screen.focus = Field::LocalModel;
        screen.handle_key(press(KeyCode::Right), &mut shared);
        // E4B → E2B (wizard order), then wraps.
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e2b")
        );
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e4b")
        );
    }

    /// The Gemma list is a list of rows, like the mode radios (the owner's
    /// report: `↓` jumped straight to the context field instead of moving
    /// between the two Gemmas). `↑/↓` walks the cursor — which may sit on a
    /// model that is not selected — `Enter` picks it, and `←/→` stays a
    /// shortcut that drags the cursor along.
    #[test]
    fn the_local_model_rows_walk_with_the_arrows() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        cycle_mode(&mut shared); // endpoint → native (E4B selected)
        screen.focus = Field::LocalModel;
        screen.sync_local_model_cursor(&shared);
        assert_eq!(screen.local_model_cursor, 1, "the cursor starts on E4B");

        // `↑` moves the cursor to E2B and keeps the field focus; the selection
        // does not change until `Enter`.
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, Field::LocalModel);
        assert_eq!(screen.local_model_cursor, 0);
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e4b")
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e2b"),
            "Enter picks the model under the cursor"
        );

        // `↓` walks back to E4B; `↓` again leaves the list for the context row.
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.local_model_cursor, 1);
        assert_eq!(screen.focus, Field::LocalModel);
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, Field::ContextSize);

        // `↑` from the first model leaves the list for the mode radios.
        screen.focus = Field::LocalModel;
        screen.sync_local_model_cursor(&shared); // E2B is selected → cursor 0
        assert_eq!(screen.local_model_cursor, 0);
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, Field::ModeOff);

        // `←/→` stays a shortcut: it cycles the selection and drags the cursor.
        screen.focus = Field::LocalModel;
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(
            shared.config.llm.local_model.as_deref(),
            Some("gemma-4-e4b")
        );
        assert_eq!(screen.local_model_cursor, 1);
    }

    /// Card 037 + task 075: `Enter` never starts a test (`Ctrl+T` does). On a
    /// mode radio it picks the mode; anywhere else it validates and continues.
    #[test]
    fn enter_validates_without_starting_a_test() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        // Enter on the mode radio picks the (already active) mode.
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(shared.llm_test.running().is_none());
        assert!(shared.llm_test.last().is_none());

        // The draft is incomplete: Enter below the radios reports the problem
        // and stays.
        screen.focus = Field::Continue;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.error.is_some());
        assert!(shared.llm_test.running().is_none());
        assert!(shared.llm_test.last().is_none());

        // A complete draft advances.
        shared.config.llm.base_url = "http://127.0.0.1:11434/v1".to_owned();
        shared.config.llm.model = "qwen2.5-coder:14b".to_owned();
        shared.context_text = "32768".to_owned();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
    }

    #[test]
    fn no_ai_mode_advances_without_fields() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Disabled;
        screen.focus_mode(LlmMode::Disabled);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
    }

    #[test]
    fn a_bare_t_still_types_into_the_address_field() {
        // `Ctrl+T` tests; `t` must keep working in URLs (card 037).
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        // `↓` walks the three mode radios first, then the endpoint fields
        // (task 075).
        for _ in 0..3 {
            screen.handle_key(press(KeyCode::Down), &mut shared); // → BaseUrl
        }
        screen.handle_key(press(KeyCode::Char('t')), &mut shared);
        assert!(
            shared.config.llm.base_url.ends_with('t'),
            "url was: {:?}",
            shared.config.llm.base_url
        );
    }

    /// `Ctrl+T` with nothing to test reports at once (no thread, no network).
    #[test]
    fn ctrl_t_without_a_url_reports_immediately() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.base_url.clear();
        let flow = screen.handle_key(ctrl(KeyCode::Char('t')), &mut shared);
        assert_eq!(flow, Flow::Stay);
        assert!(shared.llm_test.running().is_none());
        let line = shared.llm_test.last().expect("a result");
        assert!(!line.ok);
        assert!(line.message.contains("base URL"), "was: {}", line.message);
    }

    #[test]
    fn ctrl_t_in_no_ai_mode_says_there_is_nothing_to_test() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Disabled;
        screen.handle_key(ctrl(KeyCode::Char('t')), &mut shared);
        let line = shared.llm_test.last().expect("a result");
        assert!(!line.ok);
        assert!(line.message.contains("no AI"), "was: {}", line.message);
    }

    /// `d` on the model row asks for the list without blocking the UI.
    #[test]
    fn d_on_the_model_row_requests_the_list_without_blocking() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        // An empty base URL: the request fails at once, on the UI thread.
        shared.config.llm.base_url.clear();
        screen.focus = Field::Model;
        let flow = screen.handle_key(press(KeyCode::Char('d')), &mut shared);
        assert_eq!(flow, Flow::Stay);
        assert!(shared.model_fetch.running().is_none());
        assert!(shared.fetch_error.is_some());
    }

    #[test]
    fn typing_into_base_url_and_backspace() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        // Three `↓`s walk the mode radios, then the base URL (task 075).
        for _ in 0..3 {
            screen.handle_key(press(KeyCode::Down), &mut shared);
        }
        for c in "abc".chars() {
            screen.handle_key(press(KeyCode::Char(c)), &mut shared);
        }
        screen.handle_key(press(KeyCode::Backspace), &mut shared);
        assert!(shared.config.llm.base_url.ends_with("ab"));
    }

    #[test]
    fn api_key_field_accepts_input() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.focus = Field::ApiKey;
        screen.handle_key(press(KeyCode::Char('k')), &mut shared);
        assert!(shared.config.llm.api_key.ends_with('k'));
    }

    #[test]
    fn context_size_accepts_digits_only() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.focus = Field::ContextSize;
        shared.context_text.clear();
        screen.handle_key(press(KeyCode::Char('x')), &mut shared);
        screen.handle_key(press(KeyCode::Char('5')), &mut shared);
        assert_eq!(shared.context_text, "5");
        assert!(!shared.context_auto);
    }

    #[test]
    fn enter_advances_when_valid() {
        let mut screen = LlmScreen::new();
        let mut shared = shared_with_url();
        screen.focus = Field::ContextSize;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
    }

    #[test]
    fn enter_shows_inline_error_when_invalid() {
        let mut screen = LlmScreen::new();
        let mut shared = shared_with_url();
        shared.context_text.clear();
        screen.focus = Field::ContextSize;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen
            .error
            .as_deref()
            .unwrap_or("")
            .contains("context size"));
    }

    #[test]
    fn native_mode_requires_a_selected_model_to_advance() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Native;
        screen.focus_mode(LlmMode::Native);
        shared.context_text = "8192".to_owned();
        // No model chosen: Enter stays and names the problem (never starts a
        // download for an unknown model).
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert!(screen.error.as_deref().unwrap_or("").contains("model"));
    }

    #[test]
    fn native_mode_focus_order_has_the_local_rows() {
        // The three radios come first, then the mode's body (task 075).
        assert_eq!(
            focused_fields(LlmMode::Native),
            vec![
                Field::ModeEndpoint,
                Field::ModeLocal,
                Field::ModeOff,
                Field::LocalModel,
                Field::ContextSize,
                Field::Download,
                Field::Continue
            ]
        );
        assert_eq!(
            focused_fields(LlmMode::Disabled),
            vec![
                Field::ModeEndpoint,
                Field::ModeLocal,
                Field::ModeOff,
                Field::Continue
            ]
        );
    }

    /// Task 075: the mode is a radio group — `↑/↓` walks the three rows,
    /// `Enter` picks the focused one and steps into its fields.
    #[test]
    fn the_mode_rows_walk_and_enter_picks() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(screen.focus, Field::ModeEndpoint);
        // Down/Up walk the radios (the old screen jumped straight to Base URL).
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, Field::ModeLocal);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
        screen.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(screen.focus, Field::ModeOff);
        screen.handle_key(press(KeyCode::Up), &mut shared);
        assert_eq!(screen.focus, Field::ModeLocal);
        // Enter picks the focused mode and lands on the first field below it.
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert_eq!(shared.config.llm.mode, LlmMode::Native);
        assert_eq!(screen.focus, Field::LocalModel);
        // Picking "no AI" leaves only the continue action below the radios.
        screen.focus = Field::ModeOff;
        screen.handle_key(press(KeyCode::Enter), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Disabled);
        assert_eq!(screen.focus, Field::Continue);
        assert_eq!(field_mode(Field::ModeOff), Some(LlmMode::Disabled));
        assert_eq!(field_mode(Field::BaseUrl), None);
    }

    /// Task 075: the arrows cycle the mode *and* move the cursor with it, so
    /// the `>` and the `(•)` never point at different rows — and a following
    /// `Enter` then simply continues (which is what the old flow relied on).
    #[test]
    fn the_arrows_cycle_the_mode_and_the_cursor_follows() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
        screen.focus = Field::ModeEndpoint;
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Native);
        assert_eq!(screen.focus, Field::ModeLocal);
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Disabled);
        assert_eq!(screen.focus, Field::ModeOff);
        // On the radio that is already active, Enter continues (no re-pick).
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
        assert_eq!(shared.config.llm.mode, LlmMode::Disabled);
    }

    #[test]
    fn esc_with_closed_dropdown_goes_back() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Back
        );
    }

    #[test]
    fn dropdown_empty_filter_enter_accepts_raw_query() {
        let mut screen = LlmScreen::new();
        let mut shared = shared_with_url();
        shared.models = vec![Model {
            id: "alpha".to_owned(),
            context_size: None,
        }];
        shared.fetched_for = Some(shared.config.llm.base_url.clone());
        screen.focus = Field::Model;
        screen.model_box.set_items(vec!["alpha".to_owned()]);
        screen.model_box.open();
        screen.handle_key(press(KeyCode::Char('z')), &mut shared);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert_eq!(shared.config.llm.model, "z");
        assert!(!screen.model_box.is_open());
    }

    #[test]
    fn dropdown_enter_selects_and_autofills_context() {
        let mut screen = LlmScreen::new();
        let mut shared = shared_with_url();
        shared.models = vec![Model {
            id: "beta".to_owned(),
            context_size: Some(4096),
        }];
        shared.fetched_for = Some(shared.config.llm.base_url.clone());
        screen.focus = Field::Model;
        screen.model_box.set_items(vec!["beta".to_owned()]);
        screen.model_box.open();
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Stay
        );
        assert_eq!(shared.config.llm.model, "beta");
        assert_eq!(shared.context_text, "4096");
        assert!(shared.context_auto);
        assert!(!screen.model_box.is_open());
    }

    #[test]
    fn esc_closes_open_dropdown_without_backing_out() {
        let mut screen = LlmScreen::new();
        let mut shared = shared_with_url();
        screen.focus = Field::Model;
        screen.model_box.set_items(vec!["a".to_owned()]);
        screen.model_box.open();
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Stay
        );
        assert!(!screen.model_box.is_open());
    }

    /// DC-114: `Tab` is the next row, `↑/↓` is the next row — the same walk
    /// (the old `Tab`-to-action-row is gone), and `Home`/`End` jump to the
    /// first/last row. Shift+Tab (delivered as `BackTab`) steps back one row.
    #[test]
    fn tab_walks_the_fields_like_the_arrows() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        // Tab from the first row lands on the second, exactly as `↓` does.
        assert_eq!(screen.focus, Field::ModeEndpoint);
        screen.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &mut shared);
        assert_eq!(screen.focus, Field::ModeLocal);
        // A fresh screen: `↓` agrees.
        let mut down = LlmScreen::new();
        down.handle_key(press(KeyCode::Down), &mut shared);
        assert_eq!(down.focus, screen.focus, "Tab and ↓ must agree");
        // Tab keeps walking (wrapping at the end) — it never jumps to the
        // action row.
        screen.handle_key(press(KeyCode::Tab), &mut shared);
        assert_eq!(screen.focus, Field::ModeOff);
        screen.handle_key(press(KeyCode::Tab), &mut shared);
        assert_eq!(screen.focus, Field::BaseUrl);
        // Shift+Tab arrives as `BackTab` (`ESC[Z`).
        screen.handle_key(press(KeyCode::BackTab), &mut shared);
        assert_eq!(screen.focus, Field::ModeOff);
        // The SHIFT-modifier spelling (extended-keyboard terminals) agrees.
        screen.handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
            &mut shared,
        );
        assert_eq!(screen.focus, Field::ModeLocal);
        // Home/End jump to the first/last row.
        screen.handle_key(press(KeyCode::Home), &mut shared);
        assert_eq!(screen.focus, Field::ModeEndpoint);
        screen.handle_key(press(KeyCode::End), &mut shared);
        assert_eq!(screen.focus, Field::Continue);
    }

    /// DC-114: `Tab` and `↓` walk identically on every mode — the endpoint
    /// body and the local-model body included.
    #[test]
    fn tab_and_down_walk_identically_in_every_mode() {
        for mode in [
            LlmMode::OpenAiCompatible,
            LlmMode::Native,
            LlmMode::Disabled,
        ] {
            let mut shared = WizardShared::from_prefill(&Config::default(), true);
            shared.config.llm.mode = mode;
            let mut tab = LlmScreen::new();
            tab.focus_mode(mode);
            let mut down = LlmScreen::new();
            down.focus_mode(mode);
            // Walk the whole focus order both ways and compare at each step.
            for _ in 0..focused_fields(mode).len() + 1 {
                tab.handle_key(press(KeyCode::Tab), &mut shared);
                down.handle_key(press(KeyCode::Down), &mut shared);
                assert_eq!(tab.focus, down.focus, "mode {mode:?}");
            }
        }
    }

    /// Paint the LLM screen and return its rows as text (one string per row).
    fn rendered_rows(width: u16, height: u16, shared: &WizardShared) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        let screen = LlmScreen::new();
        terminal
            .draw(|frame| screen.render(frame, shared))
            .expect("draw");
        let cells = terminal.backend().buffer().content().to_vec();
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| cells[(row * width + column) as usize].symbol().to_owned())
                    .collect::<String>()
            })
            .collect()
    }

    fn native_shared() -> WizardShared {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        select_mode(&mut shared, LlmMode::Native);
        shared
    }

    /// BR-028: the model caption used to be drawn on the first model's row, so
    /// the screen read `Modell( ) Gemma 4 E2B`. The caption is a heading now.
    #[test]
    fn the_model_heading_never_shares_a_row_with_the_first_model() {
        let rows = rendered_rows(100, 30, &native_shared());
        let heading = rows
            .iter()
            .position(|row| row.trim() == t("wizard-llm-model-label"))
            .expect("the model heading is drawn");
        let first = rows
            .iter()
            .position(|row| row.contains("Gemma 4 E2B"))
            .expect("the first model is drawn");
        assert!(first > heading, "heading {heading}, first model {first}");
        assert!(
            !rows
                .iter()
                .any(|row| row.contains("()") || row.contains("( )Gemma")),
            "a label is glued to a value: {rows:#?}"
        );
    }

    /// BR-028: the download row's label and its action were drawn at x=2 and
    /// x=12, so a Swedish `Ladda ner` printed `Nedladdnladda ner …`.
    #[test]
    fn the_download_label_and_its_action_keep_a_gap_at_any_width() {
        for width in [44, 60, 80, 120] {
            let rows = rendered_rows(width, 24, &native_shared());
            let label = t("wizard-llm-download-row");
            let row = rows
                .iter()
                .find(|row| row.contains(&label))
                .unwrap_or_else(|| panic!("no download row at {width}: {rows:#?}"));
            let end = row.find(&label).expect("label") + label.chars().count();
            let rest = &row[end..];
            assert!(
                rest.starts_with("  ") || rest.trim().is_empty(),
                "at {width} columns the value starts inside the label: {row:?}"
            );
        }
    }

    /// BR-028: at 44×18 the body used to paint over the context field and the
    /// action row. Nothing may overwrite a mandatory row, and every mandatory
    /// row must still be there.
    #[test]
    fn a_short_narrow_screen_keeps_its_mandatory_rows() {
        let rows = rendered_rows(44, 18, &native_shared()).join("\n");
        for required in [
            "Gemma 4 E2B",
            t("wizard-llm-context-size").as_str(),
            t("wizard-llm-download-row").as_str(),
            t("wizard-llm-continue").as_str(),
        ] {
            assert!(rows.contains(required), "missing {required:?}:\n{rows}");
        }
        assert!(
            !rows.contains("nerorlek") && !rows.contains("Downloadorlek"),
            "the action row overwrote the context field:\n{rows}"
        );
    }
}
