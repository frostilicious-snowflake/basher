//! Minimal OpenAI-compatible LLM client.
//!
//! **Hard rule:** every LLM HTTP call in Basher goes through this single
//! module — no other code may talk to an LLM endpoint directly.
//!
//! v1 uses `reqwest`'s blocking client with short timeouts: the wizard UI is
//! modal, so a brief on-demand block is acceptable. Response parsing lives in
//! pure functions (`parse_models` and friends) so it is unit-testable without
//! any network access.

use std::time::{Duration, Instant};

use crate::error::AppError;

/// Total time budget for a request, including the connect phase.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
/// Connect-phase budget (a dead endpoint must not eat the whole total).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// Field names (in order of preference) under which an OpenAI-compatible
/// provider may advertise a model's context size. Explicit context fields win
/// over the generic `max_tokens`.
const CONTEXT_KEYS: &[&str] = &[
    "context_length",
    "max_context_length",
    "context_size",
    "max_context_tokens",
    "max_tokens",
];

/// A model advertised by an OpenAI-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    /// Context size in tokens; `None` when the endpoint does not advertise one.
    pub context_size: Option<u64>,
}

/// Result of an endpoint connection test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    pub ok: bool,
    pub model_count: usize,
    pub latency_ms: u128,
    /// Human-readable summary, e.g. "connected · 7 models · 84ms".
    pub message: String,
}

/// A client for one OpenAI-compatible endpoint.
#[derive(Debug, Clone)]
pub struct LlmClient {
    base_url: String,
    api_key: Option<String>,
    http: reqwest::blocking::Client,
}

impl LlmClient {
    /// Create a client for `base_url` (trailing `/` is trimmed) with an
    /// optional bearer `api_key`.
    #[must_use]
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        // A builder failure (exotic platform TLS setup) falls back to the
        // default client rather than panicking.
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key,
            http,
        }
    }

    /// Fetch the endpoint's model list.
    pub fn list_models(&self) -> Result<Vec<Model>, AppError> {
        let body = self.fetch(&format!("{}/models", self.base_url))?;
        parse_models(&body)
    }

    /// Connect to the endpoint, list its models, and report latency. A `model`
    /// that is absent from the list is not a failure — the message notes it.
    pub fn test(&self, model: Option<&str>) -> Result<TestReport, AppError> {
        let start = Instant::now();
        let models = self.list_models()?;
        let latency_ms = start.elapsed().as_millis();

        let noun = if models.len() == 1 { "model" } else { "models" };
        let mut message = format!(
            "connected · {} {noun} · {latency_ms}ms",
            models.len()
        );
        if let Some(wanted) = model {
            if !models.iter().any(|m| m.id == wanted) {
                message = format!("{message} · '{wanted}' is not in the model list");
            }
        }

        Ok(TestReport {
            ok: true,
            model_count: models.len(),
            latency_ms,
            message,
        })
    }

    /// GET `url` and return the body, mapping transport and HTTP failures to
    /// human-readable [`AppError`]s.
    fn fetch(&self, url: &str) -> Result<String, AppError> {
        let mut request = self.http.get(url);
        if let Some(key) = &self.api_key {
            request = request.header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {key}"),
            );
        }
        let response = request.send().map_err(map_transport_error)?;
        let status = response.status();
        let body = response.text().map_err(map_transport_error)?;
        if !status.is_success() {
            return Err(http_status_error(status));
        }
        Ok(body)
    }
}

/// Turn a reqwest transport error into a human-readable message.
fn map_transport_error(err: reqwest::Error) -> AppError {
    let message = if err.is_timeout() {
        "could not reach the endpoint (timed out)".to_owned()
    } else if err.is_connect() {
        "could not reach the endpoint".to_owned()
    } else {
        format!("request failed: {err}")
    };
    AppError::Llm(message)
}

/// Turn a non-2xx status into a human-readable message.
fn http_status_error(status: reqwest::StatusCode) -> AppError {
    let hint = match status.as_u16() {
        401 | 403 => " (invalid API key?)",
        404 => " (wrong endpoint path?)",
        _ => "",
    };
    AppError::Llm(format!("endpoint returned {status}{hint}"))
}

/// Parse a model list from JSON. Accepts the OpenAI shape
/// `{"data": [...]}` and a bare top-level array `[{...}]`; anything else is an
/// error. Items without a string `id` are skipped.
pub fn parse_models(body: &str) -> Result<Vec<Model>, AppError> {
    let not_a_list = || AppError::Llm("the endpoint did not return a model list".to_owned());

    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| not_a_list())?;

    let items: Vec<serde_json::Value> = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(obj) => match obj.get("data") {
            Some(serde_json::Value::Array(items)) => items.clone(),
            _ => return Err(not_a_list()),
        },
        _ => return Err(not_a_list()),
    };

    let mut models = Vec::new();
    for item in &items {
        if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
            models.push(Model {
                id: id.to_owned(),
                context_size: find_context_size(item),
            });
        }
    }
    Ok(models)
}

/// Scan a model object for a context-size field, preferring explicit context
/// fields over `max_tokens`. Looks top-level and one level down (e.g. inside
/// "meta" or "info"). Returns `None` when nothing is found — never invent a
/// default.
fn find_context_size(item: &serde_json::Value) -> Option<u64> {
    CONTEXT_KEYS.iter().find_map(|key| extract(item, key))
}

/// Look up `key` top-level, then inside each one-level-deep object.
fn extract(item: &serde_json::Value, key: &str) -> Option<u64> {
    if let Some(value) = item.get(key) {
        if let Some(n) = as_u64(Some(value)) {
            return Some(n);
        }
    }
    if let serde_json::Value::Object(fields) = item {
        for value in fields.values() {
            if let serde_json::Value::Object(nested) = value {
                if let Some(n) = as_u64(nested.get(key)) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// Accept an integer or a numeric string.
fn as_u64(value: Option<&serde_json::Value>) -> Option<u64> {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        Some(serde_json::Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_one(body: &str) -> Model {
        let models = parse_models(body).expect("should parse");
        assert_eq!(models.len(), 1);
        models.into_iter().next().expect("one model")
    }

    #[test]
    fn parses_openai_shape() {
        let body = r#"{"object":"list","data":[{"id":"gpt-4o","object":"model"},{"id":"gpt-4o-mini"}]}"#;
        let models = parse_models(body).expect("should parse");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-4o");
        assert_eq!(models[1].id, "gpt-4o-mini");
        assert_eq!(models[0].context_size, None);
    }

    #[test]
    fn parses_bare_array_shape() {
        let body = r#"[{"id":"qwen-35b"},{"id":"swift"}]"#;
        let models = parse_models(body).expect("should parse");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen-35b");
        assert_eq!(models[1].context_size, None);
    }

    #[test]
    fn context_length_top_level_int() {
        let model = parse_one(r#"[{"id":"m","context_length":131072}]"#);
        assert_eq!(model.context_size, Some(131072));
    }

    #[test]
    fn context_size_as_numeric_string() {
        let model = parse_one(r#"[{"id":"m","context_size":"65536"}]"#);
        assert_eq!(model.context_size, Some(65536));
    }

    #[test]
    fn context_length_nested_in_meta() {
        let model = parse_one(r#"[{"id":"m","meta":{"max_context_length":1000000}}]"#);
        assert_eq!(model.context_size, Some(1_000_000));
    }

    #[test]
    fn context_size_nested_in_info() {
        let model = parse_one(r#"[{"id":"m","info":{"context_size":4096}}]"#);
        assert_eq!(model.context_size, Some(4096));
    }

    #[test]
    fn prefers_explicit_context_fields_over_max_tokens() {
        let model = parse_one(r#"[{"id":"m","context_length":4096,"max_tokens":128000}]"#);
        assert_eq!(model.context_size, Some(4096));
    }

    #[test]
    fn falls_back_to_max_tokens() {
        let model = parse_one(r#"[{"id":"m","max_tokens":8192}]"#);
        assert_eq!(model.context_size, Some(8192));
    }

    #[test]
    fn missing_context_size_is_none() {
        let model = parse_one(r#"[{"id":"m","owned_by":"x"}]"#);
        assert_eq!(model.context_size, None);
    }

    #[test]
    fn rejects_error_json_shapes() {
        assert!(parse_models(r#"{"error":{"message":"nope"}}"#).is_err());
        assert!(parse_models(r#""just a string""#).is_err());
        assert!(parse_models("not json at all").is_err());
        assert!(parse_models(r#"{"data":"not an array"}"#).is_err());
    }

    #[test]
    fn skips_items_without_string_id() {
        let body = r#"[{"id":"a"},{"id":42},{"no_id":true}]"#;
        let models = parse_models(body).expect("should parse");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "a");
    }

    #[test]
    fn trailing_slash_is_trimmed() {
        let client = LlmClient::new("https://api.openai.com/v1/", None);
        assert_eq!(client.base_url, "https://api.openai.com/v1");
    }
}
