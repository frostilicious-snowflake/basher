//! HTTP client for the Open Terminal sidecar service.
//!
//! A thin blocking `reqwest` wrapper carrying the sidecar's base URL and API
//! key. Every request sends `Authorization: Bearer <key>`; requests that need
//! a per-session working directory also send `X-Session-Id` (the
//! conversation id). Timeouts are short and fixed: the sidecar is local, so
//! anything slower than a few seconds is already a failure. Polling budgets
//! for long-running commands live in the API layer (`crate::tools`), not here.

use crate::error::AppError;

/// Connect-phase budget: the sidecar is on localhost.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// Per-request budget.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// How many characters of an error body to keep in the surfaced message.
const ERROR_SNIPPET_LEN: usize = 300;

/// A blocking HTTP client bound to one Open Terminal instance.
#[derive(Debug, Clone)]
pub struct SidecarHttpClient {
    base_url: String,
    api_key: String,
    http: reqwest::blocking::Client,
}

impl SidecarHttpClient {
    /// Create a client for `base_url` (trailing `/` is trimmed) with the
    /// instance's `api_key`.
    #[must_use]
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            http,
        }
    }

    /// GET `path` (must start with `/`, query string included) and parse the
    /// JSON body.
    pub fn get_json(
        &self,
        path: &str,
        session_id: Option<&str>,
    ) -> Result<serde_json::Value, AppError> {
        let request = self.http.get(self.url(path));
        self.send(request, session_id)
    }

    /// POST a JSON body to `path` and parse the JSON response body.
    pub fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
        session_id: Option<&str>,
    ) -> Result<serde_json::Value, AppError> {
        let request = self.http.post(self.url(path)).json(body);
        self.send(request, session_id)
    }

    /// DELETE `path` (query string included) and parse the JSON response body.
    ///
    /// The sidecar uses `DELETE` for its one destructive control verb —
    /// killing a running command (`DELETE /execute/{id}`) — so this is the
    /// same seam as [`get_json`](Self::get_json): one client, one set of
    /// timeouts, one error shape.
    pub fn delete_json(
        &self,
        path: &str,
        session_id: Option<&str>,
    ) -> Result<serde_json::Value, AppError> {
        let request = self.http.delete(self.url(path));
        self.send(request, session_id)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn send(
        &self,
        request: reqwest::blocking::RequestBuilder,
        session_id: Option<&str>,
    ) -> Result<serde_json::Value, AppError> {
        let request = request.header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", self.api_key),
        );
        let request = match session_id {
            Some(id) => request.header("X-Session-Id", id),
            None => request,
        };

        let response = request.send().map_err(|err| {
            transport_error(err, &crate::i18n::t("client-the-open-terminal-sidecar"))
        })?;
        let status = response.status();
        let body = response.text().map_err(|err| {
            transport_error(err, &crate::i18n::t("client-the-open-terminal-sidecar-2"))
        })?;
        if !status.is_success() {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "client-open-terminal-returned-status",
                &[
                    ("status", format!("{status}")),
                    (
                        "arg1",
                        format!(
                            "{}",
                            body.chars().take(ERROR_SNIPPET_LEN).collect::<String>()
                        ),
                    ),
                ],
            )));
        }
        serde_json::from_str(&body).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "client-open-terminal-returned-invalid-json-err",
                &[("err", format!("{err}"))],
            ))
        })
    }
}

/// Percent-encode a value for use in a URL query string. Encodes everything
/// except the unreserved characters `A-Z a-z 0-9 - _ . ~`.
#[must_use]
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Turn a reqwest transport error into a human-readable message.
fn transport_error(err: reqwest::Error, what: &str) -> AppError {
    let message = if err.is_timeout() {
        crate::i18n::ta(
            "client-could-not-reach-what-timed-out",
            &[("what", format!("{what}"))],
        )
    } else if err.is_connect() {
        crate::i18n::ta(
            "client-could-not-reach-what-is-the-sidecar",
            &[("what", format!("{what}"))],
        )
    } else {
        crate::i18n::ta(
            "client-request-to-what-failed-err",
            &[("what", format!("{what}")), ("err", format!("{err}"))],
        )
    };
    AppError::Sidecar(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_slash_is_trimmed() {
        let client = SidecarHttpClient::new("http://127.0.0.1:8000/", "key");
        assert_eq!(client.base_url, "http://127.0.0.1:8000");
        assert_eq!(client.url("/health"), "http://127.0.0.1:8000/health");
    }

    #[test]
    fn percent_encode_leaves_unreserved_chars() {
        assert_eq!(percent_encode("abcXYZ019-_.~"), "abcXYZ019-_.~");
    }

    #[test]
    fn percent_encode_encodes_spaces_and_specials() {
        assert_eq!(percent_encode("a b/c"), "a%20b%2Fc");
        assert_eq!(
            percent_encode("home/user/file.txt"),
            "home%2Fuser%2Ffile.txt"
        );
        assert_eq!(percent_encode("a&b=c?d"), "a%26b%3Dc%3Fd");
    }

    #[test]
    fn percent_encode_handles_utf8_bytes() {
        // "é" is 0xC3 0xA9 in UTF-8.
        assert_eq!(percent_encode("é"), "%C3%A9");
    }
}
