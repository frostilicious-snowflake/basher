//! The LLM screen: mode, endpoint, model (combobox), context size, and a
//! connection test.
//!
//! OpenAI-compatible mode shows all fields; Native mode shows a placeholder
//! info bar and always advances. The model combobox lazily fetches the
//! endpoint's model list (blocking, ≤5s — acceptable for a modal wizard) when
//! the Model field gains focus, and degrades to a free-text field on failure.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::Frame;

use crate::config::{Config, LlmMode};
use crate::llm::{LlmClient, Model};
use crate::theme;
use crate::widgets::combobox::Combobox;

use super::{
    dim_style, draw, draw_truncated, error_style, field_row, focused_style, plain_style, Flow,
    WizardShared,
};

/// The LLM screen's fields, in focus order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Mode,
    BaseUrl,
    ApiKey,
    Model,
    ContextSize,
    Test,
}

/// Focus order (Down/Tab walks forward, Up/Shift+Tab backward, wrapping).
const FOCUS_ORDER: [Field; 6] = [
    Field::Mode,
    Field::BaseUrl,
    Field::ApiKey,
    Field::Model,
    Field::ContextSize,
    Field::Test,
];

/// A one-line connection-test result for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestLine {
    /// Whether the test succeeded.
    pub ok: bool,
    /// Human-readable summary ("connected · 7 models · 84ms" / the failure).
    pub message: String,
}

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

/// The LLM screen: one focus position, a model combobox, and an inline error.
pub struct LlmScreen {
    focus: Field,
    model_box: Combobox,
    /// Inline validation error shown when the user tries to advance.
    error: Option<String>,
}

impl LlmScreen {
    /// A new screen focused on the Mode field.
    #[must_use]
    pub fn new() -> Self {
        let mut model_box = Combobox::new();
        model_box.close();
        Self {
            focus: Field::Mode,
            model_box,
            error: None,
        }
    }

    /// Translate a key press (dropdown closed) into a [`Flow`].
    pub fn handle_key(&mut self, key: KeyEvent, shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }

        // While the dropdown is open, the combobox owns the keys.
        if self.focus == Field::Model && self.model_box.is_open() {
            return self.handle_dropdown_key(key, shared);
        }

        match key.code {
            KeyCode::Up => {
                self.move_focus(-1, shared);
                Flow::Stay
            }
            KeyCode::Down => {
                self.move_focus(1, shared);
                Flow::Stay
            }
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.move_focus(-1, shared);
                Flow::Stay
            }
            KeyCode::Tab => {
                self.move_focus(1, shared);
                Flow::Stay
            }
            KeyCode::Left | KeyCode::Right if self.focus == Field::Mode => {
                toggle_mode(&mut shared.config);
                self.error = None;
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

    /// Move the focus one field (wrapping); entering the Model field fetches
    /// the model list when needed.
    fn move_focus(&mut self, delta: isize, shared: &mut WizardShared) {
        let index = FOCUS_ORDER
            .iter()
            .position(|f| *f == self.focus)
            .unwrap_or(0);
        let next = (index as isize + delta).rem_euclid(FOCUS_ORDER.len() as isize) as usize;
        self.focus = FOCUS_ORDER[next];
        if self.focus == Field::Model {
            self.on_model_focus(shared);
        } else {
            self.model_box.close();
        }
    }

    /// Gained focus on the Model field: fetch the model list for the current
    /// base URL when it has not been fetched, then open the dropdown (or
    /// degrade to free text on failure / empty URL).
    fn on_model_focus(&mut self, shared: &mut WizardShared) {
        let url = shared.config.llm.base_url.trim().to_owned();
        if url.is_empty() {
            self.model_box.close();
            self.model_box.set_items(Vec::new());
            shared.fetch_error = Some("set the base URL first".to_owned());
            return;
        }
        if shared.fetch_state() == FetchState::Pending {
            let client = LlmClient::new(&url, api_key_for_request(shared));
            match client.list_models() {
                Ok(models) => {
                    apply_fetch_result(shared, &url, Ok(models));
                    self.model_box
                        .set_items(shared.models.iter().map(|m| m.id.clone()).collect());
                    self.model_box.open();
                }
                Err(err) => {
                    apply_fetch_result(shared, &url, Err(err.to_string()));
                    self.model_box.close();
                }
            }
        } else if shared.fetch_state() == FetchState::Ready {
            self.model_box.open();
        }
        // Failed: stays closed; typing goes straight into the model field.
    }

    /// Enter: run the test when focused there, otherwise validate and advance.
    fn on_enter(&mut self, shared: &mut WizardShared) -> Flow {
        if self.focus == Field::Test {
            self.run_test(shared);
            return Flow::Stay;
        }
        match validate(shared) {
            Some(message) => {
                self.error = Some(message);
                Flow::Stay
            }
            None => Flow::Next,
        }
    }

    fn on_char(&mut self, c: char, shared: &mut WizardShared) {
        self.error = None;
        match self.focus {
            Field::Mode | Field::Test => {}
            Field::BaseUrl => shared.config.llm.base_url.push(c),
            Field::ApiKey => shared.config.llm.api_key.push(c),
            Field::Model => {
                if shared.fetch_state() == FetchState::Failed {
                    shared.config.llm.model.push(c);
                } else {
                    // Typing re-opens the dropdown and filters again.
                    self.model_box.open();
                    self.model_box.type_char(c);
                }
            }
            Field::ContextSize => {
                if c.is_ascii_digit() {
                    shared.context_text.push(c);
                    shared.context_auto = false;
                }
            }
        }
    }

    fn on_backspace(&mut self, shared: &mut WizardShared) {
        match self.focus {
            Field::BaseUrl => {
                shared.config.llm.base_url.pop();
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
            Field::Mode | Field::Test => {}
        }
    }

    /// Run a (blocking) connection test and keep the last result visible.
    fn run_test(&mut self, shared: &mut WizardShared) {
        if shared.config.llm.mode == LlmMode::Native {
            shared.last_test = Some(TestLine {
                ok: false,
                message: "native mode has no endpoint to test".to_owned(),
            });
            return;
        }
        let url = shared.config.llm.base_url.trim().to_owned();
        if url.is_empty() {
            shared.last_test = Some(TestLine {
                ok: false,
                message: "set the base URL first".to_owned(),
            });
            return;
        }
        let client = LlmClient::new(&url, api_key_for_request(shared));
        let model = shared.config.llm.model.trim().to_owned();
        let line = match client.test(Some(&model)) {
            Ok(report) => TestLine {
                ok: true,
                message: report.message,
            },
            Err(err) => TestLine {
                ok: false,
                message: err.to_string(),
            },
        };
        shared.last_test = Some(line);
    }

    /// Paint the screen: title, fields (or the native info bar), the fetch and
    /// test status, and the action hints.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
        let area = f.area();
        let title = Style::default().fg(theme::ANSI[15]).bold();
        draw(f, 2, 0, "LLM", title);

        if shared.config.llm.mode == LlmMode::Native {
            self.render_native(f);
            return;
        }

        // Mode: both options, the active one bright, the other dim.
        let mode_focused = self.focus == Field::Mode;
        let label_style = if mode_focused {
            focused_style()
        } else {
            plain_style()
        };
        let marker = if mode_focused { ">" } else { " " };
        draw(f, 2, 2, &format!("{marker} Mode: "), label_style);
        let active = Style::default().fg(theme::ANSI[15]).bold();
        match shared.config.llm.mode {
            LlmMode::OpenAiCompatible => {
                draw(f, 10, 2, "OpenAI-compatible", active);
                draw(f, 29, 2, " | Native", dim_style());
            }
            _ => {
                draw(f, 10, 2, "OpenAI-compatible", dim_style());
                draw(f, 29, 2, " | Native", active);
            }
        }

        field_row(
            f,
            3,
            "Base URL",
            &shared.config.llm.base_url,
            self.focus == Field::BaseUrl,
        );
        let masked = "*".repeat(shared.config.llm.api_key.len());
        field_row(f, 4, "API key", &masked, self.focus == Field::ApiKey);

        let mut y: u16 = 6;
        if self.model_box.is_open() {
            let visible = shared.models.len().min(8) as u16;
            self.model_box.render(
                f,
                Rect::new(4, 5, area.width.saturating_sub(4), 1 + visible),
            );
            y = 5 + 1 + visible;
        } else {
            field_row(
                f,
                5,
                "Model",
                &shared.config.llm.model,
                self.focus == Field::Model,
            );
            if shared.fetch_state() == FetchState::Ready {
                let info = format!("{} models", shared.models.len());
                draw(
                    f,
                    area.width.saturating_sub(info.len() as u16 + 2),
                    5,
                    &info,
                    dim_style(),
                );
            }
            if let Some(err) = &shared.fetch_error {
                draw_truncated(f, 4, 6, err, error_style());
            }
        }

        // Context size (plus the required-hint when empty).
        let context = if shared.context_auto {
            format!("{} (auto)", shared.context_text)
        } else {
            shared.context_text.clone()
        };
        field_row(
            f,
            y,
            "Context size",
            &context,
            self.focus == Field::ContextSize,
        );
        if context_text_to_u64(&shared.context_text) == 0 {
            draw(
                f,
                4,
                y + 1,
                "required — the compressor needs an accurate value",
                dim_style(),
            );
        }
        y = y.saturating_add(2);

        // Test connection.
        let test_text = match &shared.last_test {
            Some(line) if line.ok => format!("✓ {}", line.message),
            Some(line) => format!("✗ {}", line.message),
            None => "(press Enter to run)".to_owned(),
        };
        let test_focused = self.focus == Field::Test;
        let test_style = if test_focused {
            focused_style()
        } else {
            match &shared.last_test {
                Some(line) if line.ok => Style::default().fg(theme::ANSI[2]),
                Some(_) => error_style(),
                None => plain_style(),
            }
        };
        let marker = if test_focused { ">" } else { " " };
        draw_truncated(f, 2, y, &format!("{marker} Test: {test_text}"), test_style);

        // Bottom: actions, then the inline validation error (clipped to the
        // frame width — task 036).
        let bottom = area.height.saturating_sub(2);
        draw(f, 2, bottom, "Enter — Continue · Esc — Back", dim_style());
        if let Some(err) = &self.error {
            draw_truncated(f, 2, bottom + 1, err, error_style());
        }
    }

    /// Native mode: the mode row plus the placeholder info bar.
    fn render_native(&self, f: &mut Frame) {
        let area = f.area();
        let mode_focused = self.focus == Field::Mode;
        let label_style = if mode_focused {
            focused_style()
        } else {
            plain_style()
        };
        let marker = if mode_focused { ">" } else { " " };
        draw(f, 2, 2, &format!("{marker} Mode: "), label_style);
        draw(f, 10, 2, "OpenAI-compatible", dim_style());
        let active = Style::default().fg(theme::ANSI[15]).bold();
        draw(f, 29, 2, " | Native", active);

        draw(
            f,
            4,
            4,
            "Basher runs its own embedded llama.cpp + model.",
            plain_style(),
        );
        draw(
            f,
            4,
            5,
            "This significantly increases RAM usage and downloads a model",
            plain_style(),
        );
        draw(f, 4, 6, "on first run. (placeholder.)", plain_style());

        let bottom = area.height.saturating_sub(2);
        draw(f, 2, bottom, "Enter — Continue · Esc — Back", dim_style());
        if let Some(err) = &self.error {
            draw_truncated(f, 2, bottom + 1, err, error_style());
        }
    }
}

/// Toggle between OpenAI-compatible and Native (Disabled is never toggled to).
pub fn toggle_mode(config: &mut Config) {
    config.llm.mode = match config.llm.mode {
        LlmMode::OpenAiCompatible => LlmMode::Native,
        _ => LlmMode::OpenAiCompatible,
    };
}

/// The inline error when the user tries to advance with an incomplete
/// OpenAI-compatible setup; `None` when the screen may advance. Native mode
/// always advances.
#[must_use]
pub fn validate(shared: &WizardShared) -> Option<String> {
    if shared.config.llm.mode == LlmMode::Native {
        return None;
    }
    let mut missing: Vec<&str> = Vec::new();
    if shared.config.llm.base_url.trim().is_empty() {
        missing.push("the base URL is required");
    }
    if shared.config.llm.model.trim().is_empty() {
        missing.push("a model is required");
    }
    if context_text_to_u64(&shared.context_text) == 0 {
        missing.push("context size is required — the compressor needs an accurate value");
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
            let current = shared.config.llm.model.trim().to_owned();
            let source = if models.iter().any(|m| m.id == current) {
                Some(current)
            } else if models.len() == 1 {
                Some(models[0].id.clone())
            } else {
                None
            };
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
    fn validate_native_always_passes() {
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Native;
        assert_eq!(validate(&shared), None);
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
    fn mode_toggle_alternates() {
        let mut config = Config::default();
        assert_eq!(config.llm.mode, LlmMode::OpenAiCompatible);
        toggle_mode(&mut config);
        assert_eq!(config.llm.mode, LlmMode::Native);
        toggle_mode(&mut config);
        assert_eq!(config.llm.mode, LlmMode::OpenAiCompatible);
    }

    #[test]
    fn left_right_toggle_mode_on_focus() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(screen.focus, Field::Mode);
        screen.handle_key(press(KeyCode::Left), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::Native);
        screen.handle_key(press(KeyCode::Right), &mut shared);
        assert_eq!(shared.config.llm.mode, LlmMode::OpenAiCompatible);
    }

    #[test]
    fn typing_into_base_url_and_backspace() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.handle_key(press(KeyCode::Down), &mut shared); // → BaseUrl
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
    fn native_mode_advances_without_validation() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        shared.config.llm.mode = LlmMode::Native;
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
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

    #[test]
    fn tab_and_shift_tab_move_focus() {
        let mut screen = LlmScreen::new();
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        screen.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE), &mut shared);
        assert_eq!(screen.focus, Field::BaseUrl);
        screen.handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
            &mut shared,
        );
        assert_eq!(screen.focus, Field::Mode);
    }
}
