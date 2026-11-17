//! `fetch_url` — a web page as clean, LLM-friendly Markdown (task 050).
//!
//! Two backends, chosen by the config:
//!
//! - **managed**: Basher's own fetcher (a private uv environment running
//!   trafilatura — no browser, no system packages, ≈20 MB). Installed on the
//!   first call; see [`crate::sidecar::fetch`].
//! - **crawl4ai**: an already-running crawl4ai server the user points at with
//!   `tools.fetch.base_url`. It renders JavaScript, which is the one thing the
//!   managed fetcher cannot do.
//!
//! The tool is read-only (it fetches, it never writes), so it needs no
//! approval gate.

use serde_json::Value;

use crate::error::AppError;
use crate::sidecar::fetch::{self, FetchPaths, MAX_MARKDOWN_BYTES};
use crate::tools::{Tool, ToolContext, ToolResult};

/// Where the Markdown comes from.
#[derive(Debug, Clone)]
pub enum Backend {
    /// Basher's own trafilatura environment, installed under `paths`.
    Managed(FetchPaths),
    /// An external crawl4ai server.
    Crawl4ai {
        /// The server's base URL (no trailing slash).
        base_url: String,
        /// The bearer token, when the server requires one.
        api_key: Option<String>,
    },
}

/// The `fetch_url` tool.
#[derive(Debug, Clone)]
pub struct FetchUrlTool {
    backend: Backend,
    http: reqwest::blocking::Client,
}

impl FetchUrlTool {
    /// A tool for `backend`.
    #[must_use]
    pub fn new(backend: Backend) -> Self {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(3))
            .timeout(fetch::FETCH_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self { backend, http }
    }

    /// Fetch through the configured backend.
    fn fetch(&mut self, url: &str) -> Result<String, AppError> {
        match self.backend.clone() {
            Backend::Managed(paths) => {
                // Lazy install: the first fetch pays for the environment (a
                // few MB, no browser), and every later one is a single
                // process.
                if !fetch::is_installed(&paths) {
                    let log = paths.log_file.clone();
                    let mut report = |stage: &str| fetch::append_log(&log, stage);
                    fetch::ensure_installed(&paths, &mut report)?;
                }
                fetch::fetch(&paths, url)
            }
            Backend::Crawl4ai { base_url, api_key } => {
                self.fetch_via_crawl4ai(&base_url, api_key.as_deref(), url)
            }
        }
    }

    /// POST to crawl4ai's `/md` endpoint and read the Markdown out.
    fn fetch_via_crawl4ai(
        &self,
        base_url: &str,
        api_key: Option<&str>,
        url: &str,
    ) -> Result<String, AppError> {
        let mut request = self
            .http
            .post(format!("{base_url}/md"))
            .json(&serde_json::json!({ "url": url }));
        if let Some(key) = api_key.filter(|key| !key.trim().is_empty()) {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .map_err(|err| AppError::Tool(format!("crawl4ai at {base_url}: {err}")))?;
        let status = response.status();
        let body = response
            .text()
            .map_err(|err| AppError::Tool(format!("crawl4ai at {base_url}: {err}")))?;
        if !status.is_success() {
            let detail = body.trim();
            let detail: String = detail.chars().take(300).collect();
            return Err(AppError::Tool(format!(
                "crawl4ai at {base_url} answered {status}: {detail}"
            )));
        }
        let parsed: Value = serde_json::from_str(&body)
            .map_err(|err| AppError::Tool(format!("crawl4ai returned invalid JSON: {err}")))?;
        // `/md` answers `{"markdown": …, "success": true}`; `/crawl` wraps the
        // same field in a results array. Accept both.
        let markdown = parsed
            .get("markdown")
            .and_then(Value::as_str)
            .or_else(|| {
                parsed
                    .get("results")
                    .and_then(Value::as_array)
                    .and_then(|results| results.first())
                    .and_then(|first| first.get("markdown"))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default();
        if markdown.trim().is_empty() {
            return Err(AppError::Tool(format!(
                "crawl4ai at {base_url} returned no markdown for {url}"
            )));
        }
        Ok(cap(markdown))
    }
}

/// Cap the Markdown the model sees (a page can be megabytes).
fn cap(text: &str) -> String {
    if text.len() <= MAX_MARKDOWN_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_MARKDOWN_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n\n[truncated: {} of {} bytes shown]",
        &text[..end],
        end,
        text.len()
    )
}

impl Tool for FetchUrlTool {
    fn name(&self) -> &str {
        "fetch_url"
    }

    fn description(&self) -> &str {
        "Fetch a web page and return its main content as Markdown. Use it when \
         a search result's snippet is not enough: read the documentation page, \
         the article, the release notes. Returns the page's readable text, not \
         its HTML."
    }

    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "The absolute URL to fetch (http or https)."
                }
            },
            "required": ["url"]
        })
    }

    fn execute(&mut self, args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(url) = args.get("url").and_then(Value::as_str) else {
            return Ok(ToolResult::fail("missing required argument 'url'"));
        };
        let url = url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Ok(ToolResult::fail(
                "argument 'url' must be an absolute http(s) URL",
            ));
        }
        match self.fetch(url) {
            Ok(markdown) => Ok(ToolResult::ok(markdown)),
            Err(err) => Ok(ToolResult::fail(format!("could not fetch {url}: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(backend: Backend) -> FetchUrlTool {
        FetchUrlTool::new(backend)
    }

    fn context() -> ToolContext<'static> {
        ToolContext {
            session_id: "test".to_owned(),
            config: crate::config::Config::default(),
            read_only: false,
            cwd: None,
            extra: std::collections::HashMap::new(),
            on_event: None,
            stop: None,
            call_id: None,
            human_busy: None,
            auto_run: false,
        }
    }

    #[test]
    fn the_tool_is_named_and_described_for_the_model() {
        let tool = tool(Backend::Crawl4ai {
            base_url: "http://localhost:11235".to_owned(),
            api_key: None,
        });
        assert_eq!(tool.name(), "fetch_url");
        assert!(tool.description().contains("Markdown"));
        assert_eq!(
            tool.parameters()["required"][0].as_str(),
            Some("url"),
            "the url argument is required"
        );
    }

    #[test]
    fn a_missing_or_relative_url_is_a_failed_result_not_a_panic() {
        let mut tool = tool(Backend::Crawl4ai {
            base_url: "http://localhost:11235".to_owned(),
            api_key: None,
        });
        let missing = tool
            .execute(&serde_json::json!({}), &context())
            .expect("result");
        assert!(!missing.ok);
        assert!(missing.output.contains("missing required argument"));

        let relative = tool
            .execute(&serde_json::json!({"url": "example.com"}), &context())
            .expect("result");
        assert!(!relative.ok);
        assert!(relative.output.contains("absolute http(s) URL"));
    }

    #[test]
    fn an_unreachable_crawl4ai_server_fails_readably() {
        // Port 1 is closed: the tool must report it, not hang or panic.
        let mut tool = tool(Backend::Crawl4ai {
            base_url: "http://127.0.0.1:1".to_owned(),
            api_key: Some("sk-test".to_owned()),
        });
        let result = tool
            .execute(
                &serde_json::json!({"url": "https://example.com"}),
                &context(),
            )
            .expect("result");
        assert!(!result.ok);
        assert!(
            result.output.contains("could not fetch"),
            "{}",
            result.output
        );
    }

    #[test]
    fn the_cap_truncates_and_says_so() {
        assert_eq!(cap("short"), "short");
        let long = "y".repeat(MAX_MARKDOWN_BYTES + 5);
        let capped = cap(&long);
        assert!(capped.contains("[truncated:"));
        assert!(capped.len() < long.len() + 60);
    }
}
