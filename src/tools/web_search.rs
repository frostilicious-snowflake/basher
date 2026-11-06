//! `web_search` — the SearXNG metasearch tool (DC-005).
//!
//! SearXNG is a plain search API, **not** an LLM endpoint: talking to it here
//! does not touch the single-LLM-client rule (which covers LLM providers
//! only). The tool is registered only when `config.tools.searxng.enabled`
//! (see [`crate::tools::build_default_registry`]).

use serde_json::Value;

use crate::error::AppError;
use crate::tools::{Tool, ToolContext, ToolResult};

/// How many results to surface to the model.
const MAX_RESULTS: usize = 8;
/// How many characters of a snippet to keep.
const SNIPPET_LEN: usize = 300;

/// The `web_search` tool backed by a SearXNG instance.
#[derive(Debug, Clone)]
pub struct WebSearchTool {
    base_url: String,
    http: reqwest::blocking::Client,
}

impl WebSearchTool {
    /// A tool for the SearXNG instance at `base_url` (trailing `/` trimmed).
    #[must_use]
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(2))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            http,
        }
    }
}

impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        "Search the web (SearXNG metasearch) and return the top results as \
         titles, URLs and short snippets. Use it for current events, \
         documentation, or anything not on the local filesystem."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The search query."
                }
            },
            "required": ["query"]
        })
    }
    fn execute(&mut self, args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(query) = args.get("query").and_then(Value::as_str) else {
            return Ok(ToolResult::fail("missing required argument 'query'"));
        };
        if query.trim().is_empty() {
            return Ok(ToolResult::fail("argument 'query' must not be empty"));
        }

        let response = self
            .http
            .get(format!("{}/search", self.base_url))
            .query(&[("q", query), ("format", "json")])
            .send()
            .map_err(|err| map_transport_error(err, &self.base_url))?;
        let status = response.status();
        // A 403 is the JSON-API trap (task 026): stock SearXNG refuses
        // `format=json` unless its settings allow it. Name the exact fix so
        // the model can relay it to the user (same wording as the setup
        // probe, `crate::setup::searxng::JSON_BLOCKED_FIX`).
        if status.as_u16() == 403 {
            return Err(AppError::Tool(format!(
                "SearXNG at {} refused the JSON API (403). Fix: {}",
                self.base_url,
                crate::setup::searxng::JSON_BLOCKED_FIX
            )));
        }
        let body = response
            .text()
            .map_err(|err| map_transport_error(err, &self.base_url))?;
        if !status.is_success() {
            return Err(AppError::Tool(format!(
                "searxng returned {status} for the search request"
            )));
        }

        let value: Value = serde_json::from_str(&body)
            .map_err(|err| AppError::Tool(format!("searxng returned invalid JSON: {err}")))?;
        let formatted = format_results(&value);
        if formatted.is_empty() {
            Ok(ToolResult::fail(format!("no results for '{query}'")))
        } else {
            Ok(ToolResult::ok(formatted))
        }
    }
}

/// Format a SearXNG `/search` response body into a numbered text block of
/// title / URL / snippet for the top [`MAX_RESULTS`] results.
pub fn format_results(body: &Value) -> String {
    let Some(results) = body.get("results").and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = String::new();
    for (i, result) in results.iter().take(MAX_RESULTS).enumerate() {
        let title = result
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("(no title)");
        let url = result.get("url").and_then(Value::as_str).unwrap_or("");
        let snippet = result
            .get("content")
            .and_then(Value::as_str)
            .map(|s| {
                let mut chars = s.chars();
                let cut: String = chars.by_ref().take(SNIPPET_LEN).collect();
                if chars.next().is_some() {
                    format!("{cut}…")
                } else {
                    cut
                }
            })
            .unwrap_or_default();
        out.push_str(&format!("{}. {title}\n   {url}\n", i + 1));
        if !snippet.trim().is_empty() {
            out.push_str(&format!("   {snippet}\n"));
        }
    }
    out
}

/// Turn a reqwest transport error into a human-readable message.
fn map_transport_error(err: reqwest::Error, base_url: &str) -> AppError {
    let message = if err.is_timeout() {
        format!("could not reach searxng at {base_url} (timed out)")
    } else if err.is_connect() {
        format!("could not reach searxng at {base_url} (is it running?)")
    } else {
        format!("searxng request failed: {err}")
    };
    AppError::Tool(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    /// A stub SearXNG: a TCP listener that answers every request with the
    /// given HTTP response (same pattern as the sidecar client tests).
    fn stub_server(response: &str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        let response = response.to_owned();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    #[test]
    fn format_results_numbered_block() {
        let body = serde_json::json!({
            "results": [
                { "title": "First", "url": "https://a.example", "content": "alpha" },
                { "title": "Second", "url": "https://b.example", "content": "" }
            ]
        });
        let text = format_results(&body);
        assert!(text.contains("1. First\n   https://a.example\n   alpha"));
        assert!(text.contains("2. Second\n   https://b.example"));
    }

    #[test]
    fn format_results_caps_at_max() {
        let results: Vec<Value> = (0..20)
            .map(|i| serde_json::json!({ "title": format!("t{i}"), "url": "u" }))
            .collect();
        let body = serde_json::json!({ "results": results });
        let text = format_results(&body);
        assert!(text.contains("8. t7"));
        assert!(!text.contains("9. t8"));
    }

    #[test]
    fn format_results_truncates_long_snippets() {
        let long = "x".repeat(SNIPPET_LEN + 50);
        let body = serde_json::json!({
            "results": [{ "title": "T", "url": "u", "content": long }]
        });
        let text = format_results(&body);
        assert!(text.contains('…'));
        assert!(!text.contains(&"x".repeat(SNIPPET_LEN + 1)));
    }

    #[test]
    fn format_results_empty() {
        assert_eq!(format_results(&serde_json::json!({"results": []})), "");
        assert_eq!(format_results(&serde_json::json!({})), "");
    }

    #[test]
    fn web_search_schema_and_identity() {
        let tool = WebSearchTool::new("http://localhost:8888/");
        assert_eq!(tool.name(), "web_search");
        assert_eq!(tool.base_url, "http://localhost:8888");
        let params = tool.parameters();
        assert_eq!(
            params
                .get("required")
                .and_then(Value::as_array)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn web_search_requires_query() {
        let mut tool = WebSearchTool::new("http://localhost:8888");
        let ctx = ToolContext::new("conv-1", crate::config::Config::default());
        let result = tool
            .execute(&Value::Object(Default::default()), &ctx)
            .expect("no query");
        assert!(!result.ok);
        assert!(result.output.contains("query"));
    }

    #[test]
    fn web_search_403_names_the_formats_fix() {
        let port =
            stub_server("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let mut tool = WebSearchTool::new(format!("http://127.0.0.1:{port}"));
        let ctx = ToolContext::new("conv-1", crate::config::Config::default());
        let err = tool
            .execute(&serde_json::json!({"query": "test"}), &ctx)
            .expect_err("a 403 is an error");
        match err {
            AppError::Tool(message) => {
                assert!(message.contains("403"), "message: {message}");
                assert!(
                    message.contains("search.formats: [html, json]"),
                    "the fix must name the setting: {message}"
                );
                assert!(message.contains("settings.yml"), "message: {message}");
                assert!(message.contains("restart"), "message: {message}");
            }
            other => panic!("expected a Tool error, got {other:?}"),
        }
    }
}
