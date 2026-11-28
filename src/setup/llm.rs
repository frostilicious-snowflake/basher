//! The LLM connection helpers shared by the first-run wizard and the permanent
//! settings panel (task 059).
//!
//! Both surfaces ask an OpenAI-compatible endpoint the same two questions —
//! "are you there?" (the connection test) and "which models do you serve?"
//! (the model picker) — and both auto-fill the context size from the picked
//! model the same way. Keeping that logic here (instead of in each screen) is
//! what stops the wizard and the panel from drifting apart (DC-050).

use crate::llm::{LlmClient, Model};

/// Run a connection test against an OpenAI-compatible endpoint.
///
/// Returns the human-readable success message ("connected · N models · Nms"),
/// or the reason it failed.
pub fn test_connection(
    base_url: &str,
    api_key: Option<String>,
    model: &str,
) -> Result<String, String> {
    let client = LlmClient::new(base_url, api_key);
    client
        .test(Some(model))
        .map(|report| report.message)
        .map_err(|err| err.to_string())
}

/// Fetch an endpoint's model list (the model picker's source).
pub fn fetch_models(base_url: &str, api_key: Option<String>) -> Result<Vec<Model>, String> {
    let client = LlmClient::new(base_url, api_key);
    client.list_models().map_err(|err| err.to_string())
}

/// A **reachability** probe: is the endpoint up at all? (card 164, DC-114.)
///
/// This is the *advisory, automatic* check: it runs in the background on
/// commit, never sends the API key (a client with no key), and only reports
/// whether the server answered. The manual `[Test]` chip still runs the full,
/// authenticated [`test_connection`].
pub fn reachability(base_url: &str) -> Result<String, String> {
    let client = LlmClient::new(base_url, None);
    client.reachable().map_err(|err| err.to_string())
}

/// The model the context size should be auto-filled from after a fetch: the
/// model the draft already names when the list contains it, else the only
/// model when the endpoint serves exactly one. `None` when the list has
/// several models and none matches — the user picks (a pick fills the size) or
/// types a value; we never guess.
#[must_use]
pub fn context_source(models: &[Model], current: &str) -> Option<String> {
    let current = current.trim();
    if models.iter().any(|model| model.id == current) {
        Some(current.to_owned())
    } else if models.len() == 1 {
        Some(models[0].id.clone())
    } else {
        None
    }
}

/// The advertised context size of a model, when the endpoint reports one.
#[must_use]
pub fn context_size_for(models: &[Model], model_id: &str) -> Option<u64> {
    models
        .iter()
        .find(|model| model.id == model_id)
        .and_then(|model| model.context_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(entries: &[(&str, Option<u64>)]) -> Vec<Model> {
        entries
            .iter()
            .map(|(id, size)| Model {
                id: (*id).to_owned(),
                context_size: *size,
            })
            .collect()
    }

    #[test]
    fn the_draft_model_is_preferred_for_auto_context() {
        let list = models(&[("a", Some(1)), ("b", Some(2))]);
        assert_eq!(context_source(&list, "b").as_deref(), Some("b"));
    }

    #[test]
    fn a_single_model_endpoint_auto_fills() {
        let list = models(&[("only", Some(3))]);
        assert_eq!(
            context_source(&list, "something-else").as_deref(),
            Some("only")
        );
    }

    #[test]
    fn several_models_and_no_match_never_guesses() {
        let list = models(&[("a", Some(1)), ("b", Some(2))]);
        assert_eq!(context_source(&list, "c"), None);
    }

    #[test]
    fn the_context_size_is_read_from_the_model() {
        let list = models(&[("a", Some(4096)), ("b", None)]);
        assert_eq!(context_size_for(&list, "a"), Some(4096));
        assert_eq!(context_size_for(&list, "b"), None);
        assert_eq!(context_size_for(&list, "missing"), None);
    }
}
