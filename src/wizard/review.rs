//! The Review screen: a summary of everything the wizard will save.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;

use crate::config::{config_path, LlmMode};
use crate::i18n::{t, ta};

use super::{
    continue_row, dim_style, draw, draw_footer, draw_header, draw_wrapped,
    llm::{context_text_to_u64, resolve_api_key},
    plain_style, Flow, Screen, WizardShared,
};

/// The footer legend (the first entry is the primary action).
fn review_hints() -> Vec<(&'static str, String)> {
    vec![
        ("⏎", t("wizard-hint-save-launch")),
        ("Esc", t("wizard-hint-back")),
    ]
}

/// The Review screen (stateless: everything is derived from the draft).
#[derive(Debug, Clone, Copy, Default)]
pub struct Review;

impl Review {
    /// Translate a key press into a [`Flow`]: Enter → Save & launch (the
    /// Done screen), Esc → back to Tools.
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

    /// Paint the summary, the live tool state, and the footer.
    pub fn render(&self, f: &mut Frame, shared: &WizardShared) {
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

        // The live state of the tools (card 037): what the AI can actually do
        // right now — the thing finishing the wizard accepts. The terminal is
        // not a setting any more (task 075), so it is not listed here either.
        row = row.saturating_add(1);
        draw(f, 4, row, &t("wizard-review-tools-now"), dim_style());
        row = row.saturating_add(1);
        draw(
            f,
            6,
            row,
            &format!(
                "{:<15}{}",
                t("wizard-review-web-search"),
                searxng_state(shared)
            ),
            plain_style(),
        );
        row = row.saturating_add(1);
        draw(
            f,
            6,
            row,
            &format!(
                "{:<15}{}",
                t("wizard-review-page-fetching"),
                fetch_state_line(shared)
            ),
            plain_style(),
        );
        if shared.config.llm.mode == LlmMode::Native {
            row = row.saturating_add(1);
            draw(
                f,
                6,
                row,
                &format!(
                    "{:<15}{}",
                    t("wizard-review-local-model"),
                    local_state(shared)
                ),
                plain_style(),
            );
        }

        continue_row(f, &t("wizard-review-continue"), true);
        draw_footer(f, &review_hints(), 0);
    }
}

/// One line describing the page-fetching draft.
#[must_use]
fn fetch_state_line(shared: &WizardShared) -> String {
    let fetch = &shared.config.tools.fetch;
    if !fetch.enabled {
        return t("wizard-review-fetch-off-snippets");
    }
    if fetch.managed {
        return t("wizard-review-fetch-line-managed");
    }
    let no_address = t("wizard-review-no-address");
    let address = fetch.base_url.as_deref().unwrap_or(&no_address);
    ta(
        "wizard-review-fetch-crawl4ai",
        &[("address", address.to_string())],
    )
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
        return t("wizard-review-no-model");
    };
    if super::llm::local_model_installed(candidate) {
        ta(
            "wizard-review-model-installed",
            &[("model", candidate.label.to_string())],
        )
    } else {
        ta(
            "wizard-review-model-missing",
            &[(
                "size",
                crate::sidecar::llamacpp::display_size(candidate.download_bytes),
            )],
        )
    }
}

/// One line describing the web-search draft.
#[must_use]
fn searxng_state(shared: &WizardShared) -> String {
    let searxng = &shared.config.tools.searxng;
    if !searxng.enabled {
        return t("wizard-review-search-off");
    }
    let url = searxng
        .base_url
        .clone()
        .unwrap_or_else(|| "http://localhost:8888".to_owned());
    ta("wizard-review-search-on", &[("url", url)])
}

/// The summary lines (pure; `saved_to` is the resolved config-file path).
///
/// Covers: LLM mode · model · base URL · API key set? (never the key
/// itself) · context size (with an "auto-detected" marker); the tools; and the
/// save path. Appearance is not part of onboarding any more (task 075).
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
        (label, t("wizard-review-managed"), false)
    } else {
        (
            llm.model.clone(),
            llm.base_url.clone(),
            !resolve_api_key(&llm.api_key, shared.env_api_key.as_deref()).is_empty(),
        )
    };
    let context = if context_text_to_u64(&shared.context_text) > 0 {
        let auto = if shared.context_auto {
            format!(" ({})", t("wizard-review-context-auto"))
        } else {
            String::new()
        };
        ta(
            "wizard-review-context-tokens",
            &[("count", shared.context_text.clone()), ("auto", auto)],
        )
    } else {
        t("wizard-review-unset")
    };

    let searxng = &shared.config.tools.searxng;
    let searxng_state = if searxng.enabled {
        ta(
            "wizard-review-on-paren",
            &[(
                "value",
                searxng
                    .base_url
                    .clone()
                    .unwrap_or_else(|| "http://localhost:8888".to_owned()),
            )],
        )
    } else {
        t("wizard-review-off")
    };

    let fetch = &shared.config.tools.fetch;
    let fetch_state = if fetch.enabled {
        if fetch.managed {
            t("wizard-review-fetch-on-managed")
        } else {
            ta(
                "wizard-review-on-paren",
                &[(
                    "value",
                    fetch.base_url.clone().unwrap_or_else(|| "—".to_owned()),
                )],
            )
        }
    } else {
        t("wizard-review-off")
    };

    // Grouped so the review reads as an overview, not one run-on line.
    let ai_detail = if native {
        format!(
            "  {}",
            ta(
                "wizard-review-ai-native",
                &[
                    ("mode", mode_label(llm.mode).to_string()),
                    ("model", model.clone()),
                    ("url", url.clone()),
                    ("context", context.clone()),
                ],
            )
        )
    } else {
        format!(
            "  {}",
            ta(
                "wizard-review-ai-basic",
                &[
                    ("mode", mode_label(llm.mode).to_string()),
                    ("model", model.clone()),
                ],
            )
        )
    };
    let mut lines = vec![t("wizard-review-section-ai")];
    if llm.mode == LlmMode::Disabled {
        // Item 5 of the owner's report, on this screen too: with the assistant
        // off there is no model, endpoint or key to report — say what that
        // means instead of listing the fields of a mode that is not in use.
        lines.push(format!("  {}", t("wizard-review-ai-off")));
    } else {
        lines.push(ai_detail);
        if !native {
            lines.push(format!(
                "  {}",
                ta(
                    "wizard-review-ai-endpoint",
                    &[
                        ("url", url.clone()),
                        (
                            "key",
                            if key_set {
                                t("wizard-review-yes")
                            } else {
                                t("wizard-review-no")
                            }
                        ),
                        ("context", context.clone()),
                    ],
                )
            ));
        }
    }
    lines.push(t("wizard-review-section-tools"));
    lines.push(format!(
        "  {}",
        ta("wizard-review-line-web-search", &[("state", searxng_state)])
    ));
    lines.push(format!(
        "  {}",
        ta(
            "wizard-review-line-page-fetching",
            &[("state", fetch_state)]
        )
    ));
    lines.push(ta(
        "wizard-review-line-saved-to",
        &[("path", saved_to.to_owned())],
    ));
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
    use crate::config::Config;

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
        config.tools.fetch.enabled = true;
        config.tools.fetch.managed = true;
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
        assert!(all.contains("Web search: on (http://sx:8888)"));
        assert!(all.contains("Page fetching: on (Basher's own fetcher)"));
        // Appearance is not part of onboarding (task 075): the summary never
        // mentions the theme or the splash.
        assert!(!all.contains("Theme"), "{all}");
        assert!(!all.contains("splash"), "{all}");
        assert!(!all.contains("Open Terminal"), "{all}");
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
    fn summary_says_what_off_means_instead_of_listing_fields() {
        let mut shared = review_shared();
        shared.config.llm.mode = LlmMode::Disabled;
        let all = summary_lines(&shared, "/x").join("\n");
        assert!(
            all.contains("off — Basher runs as a plain terminal"),
            "{all}"
        );
        assert!(!all.contains("API key"), "{all}");
        assert!(!all.contains("endpoint:"), "{all}");
        assert!(all.contains("Web search:"), "{all}");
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
