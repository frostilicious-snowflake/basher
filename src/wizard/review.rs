//! The Review screen: a summary of everything the wizard will save.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use crate::config::{config_path, LlmMode};
use crate::sidecar::SidecarStage;

use super::{
    continue_row, dim_style, draw, draw_footer, draw_header, draw_wrapped,
    llm::{context_text_to_u64, resolve_api_key},
    plain_style,
    prefs::splash_label,
    spinner,
    tools::InstallState,
    Flow, Screen, WizardShared,
};

/// The footer legend (the first entry is the primary action).
const REVIEW_HINTS: &[(&str, &str)] = &[("⏎", "save & launch"), ("Esc", "back")];

/// The Review screen (stateless: everything is derived from the draft).
#[derive(Debug, Clone, Copy, Default)]
pub struct Review;

impl Review {
    /// Translate a key press into a [`Flow`]: Enter → Save & launch (the
    /// Done screen), Esc → back to Appearance.
    pub fn handle_key(&mut self, key: KeyEvent, _shared: &mut WizardShared) -> Flow {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            return Flow::Abort;
        }
        match key.code {
            KeyCode::Enter => Flow::Next,
            KeyCode::Esc => Flow::Back,
            _ => Flow::Stay,
        }
    }

    /// Paint the summary, the live service state, and the footer.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared, install: Option<&InstallState>) {
        draw_header(f, Screen::Review);
        let area = f.area();

        let saved_to = config_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "~/.config/basher/config.json".to_owned());
        // Word-wrapped to the frame width (task 036): the LLM line is often
        // longer than a narrow terminal, and a hard cut reads as garbled.
        let width = area.width.saturating_sub(4).max(1);
        let mut row: u16 = 3;
        for line in &summary_lines(shared, &saved_to) {
            row = draw_wrapped(f, 4, row, width, line, plain_style());
        }

        // The live state of both services (card 037): what is actually running
        // right now — the thing finishing the wizard accepts.
        row = row.saturating_add(1);
        draw(f, 4, row, "Running now", dim_style());
        row = row.saturating_add(1);
        draw(
            f,
            6,
            row,
            &format!("Open Terminal  {}", terminal_state(install)),
            plain_style(),
        );
        row = row.saturating_add(1);
        draw(
            f,
            6,
            row,
            &format!("Web search     {}", searxng_state(shared)),
            plain_style(),
        );
        if shared.config.llm.mode == LlmMode::Native {
            row = row.saturating_add(1);
            draw(
                f,
                6,
                row,
                &format!("Local model    {}", local_state(shared)),
                plain_style(),
            );
        }

        continue_row(f, "Save and launch", true);
        draw_footer(f, REVIEW_HINTS, 0);
    }
}

/// One line describing the background sidecar install's live state.
#[must_use]
fn terminal_state(install: Option<&InstallState>) -> String {
    match install {
        None => "not started yet (it starts with the first turn)".to_owned(),
        Some(state) => match state.stage {
            None => "starting…".to_owned(),
            Some(SidecarStage::Ready) => state.detail.clone(),
            Some(SidecarStage::Failed) => format!(
                "failed — {}",
                state.error.as_deref().unwrap_or("unknown error")
            ),
            Some(_) => format!("{} {}", spinner(), state.detail),
        },
    }
}

/// One line describing the managed local model's install state (card 041).
#[must_use]
fn local_state(shared: &WizardShared) -> String {
    let Some(candidate) = shared
        .config
        .llm
        .local_model
        .as_deref()
        .and_then(crate::sidecar::llamacpp::model)
    else {
        return "no model selected".to_owned();
    };
    if super::llm::local_model_installed(candidate) {
        format!("✓ {} installed", candidate.label)
    } else {
        format!(
            "not downloaded yet — open the AI step to download {}",
            crate::sidecar::llamacpp::display_size(candidate.download_bytes)
        )
    }
}

/// One line describing the web-search draft.
#[must_use]
fn searxng_state(shared: &WizardShared) -> String {
    let searxng = &shared.config.tools.searxng;
    if !searxng.enabled {
        return "off — the AI will not search the web".to_owned();
    }
    let url = searxng
        .base_url
        .clone()
        .unwrap_or_else(|| "http://localhost:8888".to_owned());
    format!("on — {url}")
}

/// The summary lines (pure; `saved_to` is the resolved config-file path).
///
/// Covers: LLM mode · model · base URL · API key set? (never the key
/// itself) · context size (with an "auto-detected" marker); the tools; the
/// theme and splash mode; and the save path.
#[must_use]
pub fn summary_lines(shared: &WizardShared, saved_to: &str) -> Vec<String> {
    let llm = &shared.config.llm;
    let native = llm.mode == LlmMode::Native;

    let (model, url, key_set) = if native {
        let label = llm
            .local_model
            .as_deref()
            .and_then(crate::sidecar::llamacpp::model)
            .map_or_else(
                || "—".to_owned(),
                |candidate| {
                    format!(
                        "{} ({})",
                        candidate.label,
                        crate::sidecar::llamacpp::display_size(candidate.download_bytes)
                    )
                },
            );
        (label, "managed by Basher".to_owned(), false)
    } else {
        (
            llm.model.clone(),
            llm.base_url.clone(),
            !resolve_api_key(&llm.api_key, shared.env_api_key.as_deref()).is_empty(),
        )
    };
    let context = if context_text_to_u64(&shared.context_text) > 0 {
        let auto = if shared.context_auto {
            " (auto-detected)"
        } else {
            ""
        };
        format!("{} tokens{auto}", shared.context_text)
    } else {
        "unset".to_owned()
    };

    let searxng = &shared.config.tools.searxng;
    let searxng_state = if searxng.enabled {
        format!(
            "on ({})",
            searxng
                .base_url
                .clone()
                .unwrap_or_else(|| "http://localhost:8888".to_owned())
        )
    } else {
        "off".to_owned()
    };

    // Grouped so the review reads as an overview, not one run-on line.
    let ai_detail = if native {
        format!(
            "  mode: {} · model: {model} · {url} · context: {context}",
            mode_label(llm.mode)
        )
    } else {
        format!("  mode: {} · model: {model}", mode_label(llm.mode))
    };
    let mut lines = vec!["AI".to_owned(), ai_detail];
    if !native {
        lines.push(format!(
            "  endpoint: {url} · API key: {} · context: {context}",
            if key_set { "yes" } else { "no" }
        ));
    }
    lines.push("Tools".to_owned());
    lines.push(format!("  Open Terminal: on · SearXNG: {searxng_state}"));
    lines.push("Appearance".to_owned());
    lines.push(format!(
        "  Theme: {} · splash: {}",
        shared.config.ui.theme,
        splash_label(shared.config.ui.splash)
    ));
    lines.push(format!("Saved to: {saved_to}"));
    lines
}

/// The LLM-mode label (the documented config spelling).
#[must_use]
pub fn mode_label(mode: LlmMode) -> &'static str {
    match mode {
        LlmMode::OpenAiCompatible => "openai_compatible",
        LlmMode::Native => "native",
        LlmMode::Disabled => "disabled",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, SplashMode};

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn review_shared() -> WizardShared {
        let mut config = Config::default();
        config.llm.mode = LlmMode::OpenAiCompatible;
        config.llm.base_url = "http://localhost:11434/v1".to_owned();
        config.llm.model = "qwen35".to_owned();
        config.llm.api_key = "sk-secret".to_owned();
        config.tools.searxng.enabled = true;
        config.tools.searxng.base_url = Some("http://sx:8888".to_owned());
        config.ui.theme = "light".to_owned();
        config.ui.splash = SplashMode::Never;
        let mut shared = WizardShared::from_prefill(&config, true);
        shared.context_text = "131072".to_owned();
        shared.context_auto = true;
        shared
    }

    #[test]
    fn summary_contains_the_key_facts() {
        let shared = review_shared();
        let all = summary_lines(&shared, "/cfg/config.json").join("\n");
        assert!(all.contains("openai_compatible"));
        assert!(all.contains("qwen35"));
        assert!(all.contains("http://localhost:11434/v1"));
        assert!(all.contains("API key: yes"));
        assert!(all.contains("131072 tokens"));
        assert!(all.contains("auto-detected"));
        assert!(all.contains("SearXNG: on (http://sx:8888)"));
        assert!(all.contains("Theme: light"));
        assert!(all.contains("never"));
        assert!(all.contains("Saved to: /cfg/config.json"));
    }

    #[test]
    fn summary_never_shows_the_api_key_value() {
        let shared = review_shared();
        for line in summary_lines(&shared, "/cfg/config.json") {
            assert!(!line.contains("sk-secret"));
        }
    }

    #[test]
    fn summary_reports_no_key_when_unset() {
        let mut shared = review_shared();
        shared.config.llm.api_key.clear();
        let all = summary_lines(&shared, "/x").join("\n");
        assert!(all.contains("API key: no"));
    }

    #[test]
    fn summary_falls_back_to_env_key_for_key_set() {
        let mut shared = review_shared();
        shared.config.llm.api_key.clear();
        shared.env_api_key = Some("sk-env".to_owned());
        let all = summary_lines(&shared, "/x").join("\n");
        assert!(all.contains("API key: yes"));
    }

    #[test]
    fn enter_advances_and_esc_goes_back() {
        let mut screen = Review;
        let mut shared = WizardShared::from_prefill(&Config::default(), true);
        assert_eq!(
            screen.handle_key(press(KeyCode::Enter), &mut shared),
            Flow::Next
        );
        assert_eq!(
            screen.handle_key(press(KeyCode::Esc), &mut shared),
            Flow::Back
        );
    }
}
