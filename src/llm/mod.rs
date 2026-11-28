//! Minimal OpenAI-compatible LLM client.
//!
//! **Hard rule:** every LLM HTTP call in Basher goes through this single
//! module — no other code may talk to an LLM endpoint directly.
//!
//! v1 uses `reqwest`'s blocking client with short timeouts: the wizard UI is
//! modal, so a brief on-demand block is acceptable. Response parsing lives in
//! pure functions (`parse_models` and friends) so it is unit-testable without
//! any network access.

use std::io::BufRead;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// Total time budget for a request, including the connect phase.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
/// Connect-phase budget (a dead endpoint must not eat the whole total).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Total budget for a streaming chat request. Long streams (multi-round
/// agent turns, slow reasoning models) need minutes, not seconds; the
/// connect phase keeps the short budget so a dead endpoint fails fast.
const STREAM_TIMEOUT: Duration = Duration::from_secs(600);
/// Total budget for a non-streaming *generation* (the context-compaction
/// summary, card 135). A summary is a real generation — up to
/// `SUMMARY_MAX_TOKENS` tokens over a multi-thousand-token transcript — so
/// the one-shot [`TOTAL_TIMEOUT`] (5 s) is far too short. It is
/// deliberately *not* [`STREAM_TIMEOUT`] (600 s): a summary must not hang a
/// worker for ten minutes, but it must outlast a slow-but-live endpoint.
const GENERATION_TIMEOUT: Duration = Duration::from_secs(120);
/// How many characters of an error body to keep in the surfaced message.
const ERROR_SNIPPET_LEN: usize = 300;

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

/// A message role in the OpenAI chat wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

/// A tool call as it appears on the wire (an assistant message echoes the
/// model's calls so history stays valid; a tool message references one via
/// `tool_call_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: String,
    /// Always `"function"` in the OpenAI wire format.
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

impl ToolCallRecord {
    /// Build a function tool call record.
    #[must_use]
    pub fn function(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: "function".to_owned(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: arguments.into(),
            },
        }
    }
}

/// The `function` payload of a tool call: the name and the arguments as a
/// raw JSON string (exactly as the model produced them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

/// One message in a chat, serialized to the OpenAI wire format exactly.
/// `tool_call_id` and `tool_calls` are omitted when `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Set on `tool` messages: the id of the tool call this answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Set on `assistant` messages that carry the model's tool calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallRecord>>,
}

impl ChatMessage {
    /// A `system` message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    /// A `user` message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    /// An `assistant` message with plain content.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    /// An `assistant` message echoing the model's tool calls (for history).
    #[must_use]
    pub fn assistant_with_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<ToolCallRecord>,
    ) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Some(tool_calls),
        }
    }

    /// A `tool` message answering the call `tool_call_id`.
    #[must_use]
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
        }
    }
}

/// One entry of the `tools[]` request array: a function the model may call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSpec {
    /// Always `"function"` in the OpenAI wire format.
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionSpec,
}

/// The `function` payload of a [`ToolSpec`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolFunctionSpec {
    pub name: String,
    pub description: String,
    /// JSON schema object describing the parameters.
    pub parameters: serde_json::Value,
}

impl ToolSpec {
    /// Build a function tool spec.
    #[must_use]
    pub fn function(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: serde_json::Value,
    ) -> Self {
        Self {
            kind: "function".to_owned(),
            function: ToolFunctionSpec {
                name: name.into(),
                description: description.into(),
                parameters,
            },
        }
    }
}

/// Token usage reported by the provider for a streamed chat completion
/// (the `usage` field, requested via `stream_options.include_usage`).
/// Providers that do not support streaming usage simply omit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    /// Parse the `usage` object of a chat-completion chunk. Missing numbers
    /// count as zero; a missing object (or non-object) yields `None`.
    #[must_use]
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        let usage = value.get("usage")?;
        let get = |key: &str| {
            usage
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        Some(Self {
            prompt_tokens: get("prompt_tokens"),
            completion_tokens: get("completion_tokens"),
            total_tokens: get("total_tokens"),
        })
    }
}

/// A structured event from a streaming chat completion (DC-015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// A fragment of the model's visible answer.
    ContentDelta(String),
    /// A fragment of the model's reasoning (providers that expose it).
    Reasoning(String),
    /// A complete tool call: the model wants `name` invoked with `args`
    /// (a JSON string). `id` pairs the result back to this call.
    ToolCall {
        id: String,
        name: String,
        args: String,
    },
    /// The stream ended. `usage` is the provider's token accounting for the
    /// whole stream when it was reported (task 016).
    Done {
        finish_reason: String,
        usage: Option<Usage>,
    },
}

/// The classification of one SSE line (see [`parse_sse_line`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseLine {
    /// An empty line or an SSE comment (`: ...`) — no payload.
    Ignorable,
    /// The `data: [DONE]` stream terminator.
    Done,
    /// A `data:` line carrying a JSON payload.
    Data(String),
    /// Any other SSE field line (`event:`, `id:`, `retry:`) — unused here.
    Other,
}

/// Classify one SSE line. Pure and total: every line maps to a variant.
#[must_use]
pub fn parse_sse_line(line: &str) -> SseLine {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return SseLine::Ignorable;
    }
    let Some(payload) = trimmed.strip_prefix("data:") else {
        return SseLine::Other;
    };
    let payload = payload.trim();
    if payload == "[DONE]" {
        SseLine::Done
    } else {
        SseLine::Data(payload.to_owned())
    }
}

/// Incremental parser for an OpenAI-compatible SSE chat stream.
///
/// Feed lines (without their newlines) via [`ChatStreamParser::feed_line`];
/// it returns the events that line produced. Tool-call arguments are
/// accumulated per index because models stream them in fragments; the
/// complete calls are emitted when `finish_reason` is `"tool_calls"` (or at
/// the `[DONE]` marker, for providers that omit the finish reason).
/// Malformed data lines are skipped but counted; [`ChatStreamParser::into_result`]
/// turns "nothing was parseable" into an error.
#[derive(Debug, Default)]
pub struct ChatStreamParser {
    /// index → (id, name, accumulated argument fragments)
    pending_tool_calls: std::collections::BTreeMap<usize, (String, String, String)>,
    data_lines_seen: usize,
    data_lines_parsed: usize,
    last_finish_reason: Option<String>,
    /// The provider's usage report, if the stream carried one (usually in a
    /// final chunk that has no `choices`).
    usage: Option<Usage>,
}

impl ChatStreamParser {
    /// Create an empty parser.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of `data:` lines that could not be parsed.
    #[must_use]
    pub fn skipped_line_count(&self) -> usize {
        self.data_lines_seen - self.data_lines_parsed
    }

    /// Feed one SSE line and return the events it produced.
    pub fn feed_line(&mut self, line: &str) -> Vec<StreamEvent> {
        match parse_sse_line(line) {
            SseLine::Ignorable | SseLine::Other => Vec::new(),
            SseLine::Done => self.on_done(),
            SseLine::Data(payload) => self.on_data(&payload),
        }
    }

    /// Consume the parser, erroring when data lines were seen but none could
    /// be parsed (the stream was not a chat stream at all).
    pub fn into_result(self) -> Result<(), AppError> {
        if self.data_lines_seen > 0 && self.data_lines_parsed == 0 {
            return Err(AppError::Llm(crate::i18n::ta(
                "mod-the-model-stream-contained-data-line-s",
                &[("arg1", format!("{}", self.data_lines_seen))],
            )));
        }
        Ok(())
    }

    fn on_data(&mut self, payload: &str) -> Vec<StreamEvent> {
        self.data_lines_seen += 1;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            return Vec::new();
        };
        self.data_lines_parsed += 1;

        // The usage report can arrive in its own chunk (no `choices`), so it
        // must be read before the choices early-return below.
        if let Some(usage) = Usage::from_value(&value) {
            self.usage = Some(usage);
        }

        let mut events = Vec::new();
        let Some(choices) = value.get("choices").and_then(serde_json::Value::as_array) else {
            return events;
        };
        for choice in choices {
            let delta = choice.get("delta");

            if let Some(content) = delta
                .and_then(|d| d.get("content"))
                .and_then(serde_json::Value::as_str)
            {
                if !content.is_empty() {
                    events.push(StreamEvent::ContentDelta(content.to_owned()));
                }
            }

            let reasoning = delta
                .and_then(|d| d.get("reasoning_content").or_else(|| d.get("reasoning")))
                .and_then(serde_json::Value::as_str);
            if let Some(fragment) = reasoning {
                if !fragment.is_empty() {
                    events.push(StreamEvent::Reasoning(fragment.to_owned()));
                }
            }

            if let Some(calls) = delta
                .and_then(|d| d.get("tool_calls"))
                .and_then(serde_json::Value::as_array)
            {
                for call in calls {
                    self.accumulate_tool_call(call);
                }
            }

            if let Some(reason) = choice
                .get("finish_reason")
                .and_then(serde_json::Value::as_str)
            {
                self.last_finish_reason = Some(reason.to_owned());
                if reason == "tool_calls" {
                    events.extend(self.emit_tool_calls());
                }
            }
        }
        events
    }

    fn on_done(&mut self) -> Vec<StreamEvent> {
        // Flush tool calls a provider may have sent without a
        // `finish_reason: "tool_calls"`.
        let mut events = self.emit_tool_calls();
        let finish_reason = self
            .last_finish_reason
            .clone()
            .unwrap_or_else(|| "stop".to_owned());
        events.push(StreamEvent::Done {
            finish_reason,
            usage: self.usage.take(),
        });
        events
    }

    fn accumulate_tool_call(&mut self, call: &serde_json::Value) {
        let index = call
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize;
        let entry = self.pending_tool_calls.entry(index).or_default();
        if let Some(id) = call.get("id").and_then(serde_json::Value::as_str) {
            entry.0 = id.to_owned();
        }
        if let Some(name) = call
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(serde_json::Value::as_str)
        {
            entry.1 = name.to_owned();
        }
        if let Some(fragment) = call
            .get("function")
            .and_then(|f| f.get("arguments"))
            .and_then(serde_json::Value::as_str)
        {
            entry.2.push_str(fragment);
        }
    }

    /// Emit and clear all accumulated tool calls (in index order).
    fn emit_tool_calls(&mut self) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        let pending = std::mem::take(&mut self.pending_tool_calls);
        for (_, (id, name, args)) in pending {
            events.push(StreamEvent::ToolCall { id, name, args });
        }
        events
    }
}

/// A live streaming chat completion: an iterator of [`StreamEvent`]s fed by
/// the SSE response body.
///
/// Iterate to consume events one by one, or call [`ChatStream::drain`] to
/// collect everything and validate that the stream was parseable.
pub struct ChatStream {
    lines: std::io::Lines<std::io::BufReader<reqwest::blocking::Response>>,
    parser: ChatStreamParser,
    pending: std::collections::VecDeque<StreamEvent>,
    read_error: Option<AppError>,
}

impl ChatStream {
    /// Consume the rest of the stream, returning all remaining events.
    /// Errors when the body could not be read or nothing was parseable.
    pub fn drain(self) -> Result<Vec<StreamEvent>, AppError> {
        let mut stream = self;
        let events: Vec<StreamEvent> = stream.by_ref().collect();
        let parser = stream.parser;
        if let Some(err) = stream.read_error {
            return Err(err);
        }
        parser.into_result()?;
        Ok(events)
    }
}

impl Iterator for ChatStream {
    type Item = StreamEvent;

    fn next(&mut self) -> Option<StreamEvent> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
            match self.lines.next() {
                Some(Ok(line)) => {
                    self.pending.extend(self.parser.feed_line(&line));
                }
                Some(Err(err)) => {
                    self.read_error = Some(AppError::Llm(crate::i18n::ta(
                        "mod-the-model-stream-ended-mid-response-err",
                        &[("err", format!("{err}"))],
                    )));
                    return None;
                }
                None => return None,
            }
        }
    }
}

/// A client for one OpenAI-compatible endpoint.
#[derive(Debug, Clone)]
pub struct LlmClient {
    base_url: String,
    api_key: Option<String>,
    /// The model to chat with; set via [`LlmClient::with_model`]. Empty until
    /// set — `list_models`/`test` do not need one.
    model: String,
    http: reqwest::blocking::Client,
    /// Separate client for streaming chat: same connect budget, a long total
    /// budget (see [`STREAM_TIMEOUT`]).
    stream_http: reqwest::blocking::Client,
    /// Separate client for non-streaming generations (the compaction
    /// summary): same connect budget, a generation-length total budget (see
    /// [`GENERATION_TIMEOUT`]).
    generation_http: reqwest::blocking::Client,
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
        let stream_http = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(STREAM_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        let generation_http = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(GENERATION_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key,
            model: String::new(),
            http,
            stream_http,
            generation_http,
        }
    }

    /// Set the model used by [`LlmClient::chat_stream`].
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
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
        let mut message = crate::i18n::ta(
            "mod-connected-noun-latency-ms-ms",
            &[
                ("arg1", format!("{}", models.len())),
                ("noun", format!("{noun}")),
                ("latency_ms", format!("{latency_ms}")),
            ],
        );
        if let Some(wanted) = model {
            if !models.iter().any(|m| m.id == wanted) {
                message = crate::i18n::ta(
                    "mod-message-wanted-is-not-in-the-model",
                    &[
                        ("message", format!("{message}")),
                        ("wanted", format!("{wanted}")),
                    ],
                );
            }
        }

        Ok(TestReport {
            ok: true,
            model_count: models.len(),
            latency_ms,
            message,
        })
    }

    /// Build the JSON body of a streaming chat completion request. Pure, so
    /// the wire shape (including `stream_options.include_usage`, which asks
    /// the provider to report token usage in the final chunk) is unit-testable
    /// without a network.
    pub fn chat_stream_body(
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tool_choice: Option<String>,
    ) -> Result<serde_json::Value, AppError> {
        let mut body = serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::to_value(tools)
                .map_err(|err| AppError::Llm(format!("failed to serialize tools: {err}")))?;
        }
        if let Some(choice) = tool_choice {
            body["tool_choice"] = serde_json::Value::String(choice);
        }
        Ok(body)
    }

    /// Build the JSON body of a non-streaming chat completion request. Pure,
    /// so the wire shape is unit-testable without a network.
    pub fn chat_body(
        model: &str,
        messages: &[ChatMessage],
        max_tokens: u32,
        temperature: f32,
    ) -> Result<serde_json::Value, AppError> {
        let messages = serde_json::to_value(messages)
            .map_err(|err| AppError::Llm(format!("failed to serialize messages: {err}")))?;
        Ok(serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": false,
            "max_tokens": max_tokens,
            "temperature": temperature,
        }))
    }

    /// A single non-streaming chat completion: `POST
    /// {base_url}/chat/completions` with `stream: false`, returning the
    /// assistant's message content.
    ///
    /// This is the client path for short, single-shot calls (e.g. the
    /// ghost-text translation, task 018) that do not need streaming. It uses
    /// the short [`TOTAL_TIMEOUT`] budget — not the streaming one — because
    /// the whole response is expected to arrive in one body. For a real
    /// non-streaming *generation* (the compaction summary) use
    /// [`LlmClient::chat_generation`], which allows a generation-length
    /// budget.
    pub fn chat(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        temperature: f32,
    ) -> Result<String, AppError> {
        self.chat_with(&self.http, messages, max_tokens, temperature)
    }

    /// A single non-streaming chat completion with a generation-length budget
    /// ([`GENERATION_TIMEOUT`], card 135). Wire-identical to
    /// [`LlmClient::chat`]; only the total timeout differs. Use it for a call
    /// that is a real generation over a large transcript (the context
    /// compaction summary) — the one-shot [`TOTAL_TIMEOUT`] would abort it
    /// client-side before a slow-but-live endpoint answers.
    pub fn chat_generation(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        temperature: f32,
    ) -> Result<String, AppError> {
        self.chat_with(&self.generation_http, messages, max_tokens, temperature)
    }

    /// The shared non-streaming `POST /chat/completions` path. `http` selects
    /// the timeout budget — the caller picks the short or the generation
    /// client.
    fn chat_with(
        &self,
        http: &reqwest::blocking::Client,
        messages: &[ChatMessage],
        max_tokens: u32,
        temperature: f32,
    ) -> Result<String, AppError> {
        if self.model.is_empty() {
            return Err(AppError::Llm(
                "no model configured for this client (call with_model first)".to_owned(),
            ));
        }

        let body = Self::chat_body(&self.model, messages, max_tokens, temperature)?;

        let url = format!("{}/chat/completions", self.base_url);
        let mut request = http.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"));
        }

        let response = request.send().map_err(map_transport_error)?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().unwrap_or_default();
            let snippet: String = text.chars().take(ERROR_SNIPPET_LEN).collect();
            return Err(http_status_error_with_body(status, &snippet));
        }

        let text = response.text().map_err(map_transport_error)?;
        parse_chat_content(&text).ok_or_else(|| {
            AppError::Llm(crate::i18n::t("mod-the-endpoint-did-not-return-a-chat").to_owned())
        })
    }

    /// Open a streaming chat completion (DC-015): `POST
    /// {base_url}/chat/completions` with `stream: true` and return a
    /// [`ChatStream`] that yields [`StreamEvent`]s as the SSE stream
    /// arrives.
    ///
    /// `tools` (the `tools[]` array) is sent only when non-empty;
    /// `tool_choice` is sent only when `Some`. A bearer `api_key` is sent
    /// when one was set. The caller must consume the stream and then validate
    /// it with [`ChatStream::drain`] (or iterate to exhaustion).
    pub fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tool_choice: Option<String>,
    ) -> Result<ChatStream, AppError> {
        if self.model.is_empty() {
            return Err(AppError::Llm(
                "no model configured for this client (call with_model first)".to_owned(),
            ));
        }

        let body = Self::chat_stream_body(&self.model, messages, tools, tool_choice)?;

        let url = format!("{}/chat/completions", self.base_url);
        let mut request = self.stream_http.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"));
        }

        let response = request.send().map_err(map_transport_error)?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().unwrap_or_default();
            let snippet: String = text.chars().take(ERROR_SNIPPET_LEN).collect();
            return Err(http_status_error_with_body(status, &snippet));
        }

        // The blocking `Response` implements `Read` over the body stream,
        // so the SSE lines can be consumed incrementally.
        let lines = std::io::BufReader::new(response).lines();
        Ok(ChatStream {
            lines,
            parser: ChatStreamParser::new(),
            pending: std::collections::VecDeque::new(),
            read_error: None,
        })
    }

    /// GET `url` and return the body, mapping transport and HTTP failures to
    /// human-readable [`AppError`]s.
    fn fetch(&self, url: &str) -> Result<String, AppError> {
        let mut request = self.http.get(url);
        if let Some(key) = &self.api_key {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"));
        }
        let response = request.send().map_err(map_transport_error)?;
        let status = response.status();
        let body = response.text().map_err(map_transport_error)?;
        if !status.is_success() {
            return Err(http_status_error(status));
        }
        Ok(body)
    }

    /// A **reachability** probe: GET `{base_url}/models` **without** the API
    /// key and report whether the endpoint answered at all (card 164, DC-114).
    ///
    /// Any HTTP response — a `200`, a `401`, a `404` — counts as *reachable*:
    /// the automatic probe only answers "is the server there?", never "is the
    /// key valid?", and it must never transmit the key. A transport failure
    /// (connect refused, timeout) is the only "not reachable".
    pub fn reachable(&self) -> Result<String, AppError> {
        let url = format!("{}/models", self.base_url);
        let response = self.http.get(&url).send().map_err(map_transport_error)?;
        Ok(crate::i18n::ta(
            "mod-reachable-status",
            &[("status", format!("{}", response.status()))],
        ))
    }
}

/// Turn a reqwest transport error into a human-readable message.
fn map_transport_error(err: reqwest::Error) -> AppError {
    let message = if err.is_timeout() {
        crate::i18n::t("mod-could-not-reach-the-endpoint-timed-out").to_owned()
    } else if err.is_connect() {
        crate::i18n::t("mod-could-not-reach-the-endpoint").to_owned()
    } else {
        crate::i18n::ta("mod-request-failed-err", &[("err", format!("{err}"))])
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
    AppError::Llm(crate::i18n::ta(
        "mod-endpoint-returned-status-hint",
        &[("status", format!("{status}")), ("hint", format!("{hint}"))],
    ))
}

/// Like [`http_status_error`] but with a snippet of the response body (the
/// provider's own error message, which is usually the useful part).
fn http_status_error_with_body(status: reqwest::StatusCode, body_snippet: &str) -> AppError {
    let base = http_status_error(status);
    if body_snippet.trim().is_empty() {
        base
    } else {
        AppError::Llm(format!("{base}: {body_snippet}"))
    }
}

/// Extract the assistant's message content from a non-streaming chat
/// completion body: `choices[0].message.content` as a string. Returns `None`
/// when the shape is not the expected one (no choices, missing content,
/// non-string content).
#[must_use]
pub fn parse_chat_content(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
}

/// Parse a model list from JSON. Accepts the OpenAI shape
/// `{"data": [...]}` and a bare top-level array `[{...}]`; anything else is an
/// error. Items without a string `id` are skipped.
pub fn parse_models(body: &str) -> Result<Vec<Model>, AppError> {
    let not_a_list =
        || AppError::Llm(crate::i18n::t("mod-the-endpoint-did-not-return-a-model").to_owned());

    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| not_a_list())?;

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
        let body =
            r#"{"object":"list","data":[{"id":"gpt-4o","object":"model"},{"id":"gpt-4o-mini"}]}"#;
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

    // --- agent edition: wire format ---

    #[test]
    fn chat_message_system_wire_format() {
        let message = ChatMessage::system("You are Basher.");
        let json = serde_json::to_value(&message).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "role": "system",
                "content": "You are Basher."
            })
        );
    }

    #[test]
    fn chat_message_tool_message_carries_tool_call_id() {
        let message = ChatMessage::tool("call_1", "file contents");
        let json = serde_json::to_value(&message).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "role": "tool",
                "content": "file contents",
                "tool_call_id": "call_1"
            })
        );
    }

    #[test]
    fn chat_message_assistant_echoes_tool_calls() {
        let message = ChatMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRecord::function(
                "call_9",
                "read_file",
                r#"{"path":"a.txt"}"#,
            )],
        );
        let json = serde_json::to_value(&message).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": "call_9",
                    "type": "function",
                    "function": {
                        "name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"
                    }
                }]
            })
        );
    }

    #[test]
    fn chat_message_round_trips_through_json() {
        let message = ChatMessage::assistant_with_tool_calls(
            "let me check",
            vec![ToolCallRecord::function("c1", "f", "{}")],
        );
        let json = serde_json::to_string(&message).expect("serialize");
        let back: ChatMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(message, back);
    }

    #[test]
    fn tool_spec_wire_format() {
        let spec = ToolSpec::function(
            "read_file",
            "Read a file.",
            serde_json::json!({"type": "object", "properties": {}}),
        );
        let json = serde_json::to_value(&spec).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file.",
                    "parameters": {"type": "object", "properties": {}}
                }
            })
        );
    }

    // --- agent edition: SSE parsing (pure, no HTTP) ---

    fn feed(parser: &mut ChatStreamParser, lines: &[&str]) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        for line in lines {
            events.extend(parser.feed_line(line));
        }
        events
    }

    #[test]
    fn sse_content_deltas() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"content":"Hel"},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{"content":"lo"},"finish_reason":null}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::ContentDelta("Hel".to_owned()),
                StreamEvent::ContentDelta("lo".to_owned()),
                StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                },
            ]
        );
        parser.into_result().expect("parseable");
    }

    #[test]
    fn sse_reasoning_deltas() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"reasoning_content":"hmm "},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{"reasoning":"more"},"finish_reason":null}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::Reasoning("hmm ".to_owned()),
                StreamEvent::Reasoning("more".to_owned()),
                StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                },
            ]
        );
    }

    #[test]
    fn sse_tool_call_arguments_accumulate_across_fragments() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"pa"}}]},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"/"}}]},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"a.txt\"}"}}]},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_eq!(
            events,
            vec![StreamEvent::ToolCall {
                id: "call_1".to_owned(),
                name: "read_file".to_owned(),
                args: r#"{"path":"/a.txt"}"#.to_owned(),
            }]
        );
        parser.into_result().expect("parseable");
    }

    #[test]
    fn sse_done_marker_emits_done() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events.last(),
            Some(&StreamEvent::Done {
                finish_reason: "stop".to_owned(),
                usage: None,
            })
        );
    }

    #[test]
    fn sse_malformed_lines_are_skipped_but_counted() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                "data: {not json",
                r#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":null}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(parser.skipped_line_count(), 1);
        assert_eq!(
            events,
            vec![
                StreamEvent::ContentDelta("ok".to_owned()),
                StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                },
            ]
        );
        parser.into_result().expect("partially parseable is fine");
    }

    #[test]
    fn sse_comments_and_empty_lines_are_ignored() {
        let mut parser = ChatStreamParser::new();
        let events = feed(&mut parser, &["", ": keep-alive", "event: x", "id: 7"]);
        assert!(events.is_empty());
        assert_eq!(parser.skipped_line_count(), 0);
        parser.into_result().expect("no data lines at all is fine");
    }

    #[test]
    fn sse_two_tool_calls_in_one_response() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"tool_calls":[
                    {"index":0,"id":"a","function":{"name":"read_file","arguments":"{\"path\":\"x\"}"}},
                    {"index":1,"id":"b","function":{"name":"search","arguments":"{\"q\":\"y\"}"}}
                ]},"finish_reason":null}]}"#,
                r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::ToolCall {
                    id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    args: r#"{"path":"x"}"#.to_owned(),
                },
                StreamEvent::ToolCall {
                    id: "b".to_owned(),
                    name: "search".to_owned(),
                    args: r#"{"q":"y"}"#.to_owned(),
                },
            ]
        );
    }

    #[test]
    fn sse_finish_reason_tool_calls_resets_accumulation() {
        let mut parser = ChatStreamParser::new();
        let first = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"f","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_eq!(first.len(), 1);
        // A second round of tool calls must not be mixed into the first.
        let second = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"b","function":{"name":"g","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            ],
        );
        assert_eq!(
            second,
            vec![StreamEvent::ToolCall {
                id: "b".to_owned(),
                name: "g".to_owned(),
                args: "{}".to_owned(),
            }]
        );
    }

    #[test]
    fn sse_done_flushes_tool_calls_without_finish_reason() {
        // Some providers send complete tool calls and then [DONE] without a
        // `finish_reason: "tool_calls"` chunk.
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"z","function":{"name":"h","arguments":"{}"}}]},"finish_reason":null}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events,
            vec![
                StreamEvent::ToolCall {
                    id: "z".to_owned(),
                    name: "h".to_owned(),
                    args: "{}".to_owned(),
                },
                StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                },
            ]
        );
    }

    #[test]
    fn sse_finish_reason_mapping() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"content":"x"},"finish_reason":"length"}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events.last(),
            Some(&StreamEvent::Done {
                finish_reason: "length".to_owned(),
                usage: None,
            })
        );
    }

    #[test]
    fn sse_usage_in_final_chunk_without_choices() {
        // Providers that honor `stream_options.include_usage` send the token
        // accounting in a final chunk that has no `choices`.
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}"#,
                r#"data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events.last(),
            Some(&StreamEvent::Done {
                finish_reason: "stop".to_owned(),
                usage: Some(Usage {
                    prompt_tokens: 10,
                    completion_tokens: 4,
                    total_tokens: 14,
                }),
            })
        );
    }

    #[test]
    fn sse_missing_usage_reports_none() {
        let mut parser = ChatStreamParser::new();
        let events = feed(
            &mut parser,
            &[
                r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}"#,
                "data: [DONE]",
            ],
        );
        assert_eq!(
            events.last(),
            Some(&StreamEvent::Done {
                finish_reason: "stop".to_owned(),
                usage: None,
            })
        );
    }

    #[test]
    fn usage_from_value_handles_missing_and_partial() {
        assert_eq!(Usage::from_value(&serde_json::json!({"choices": []})), None);
        // A usage object with missing fields counts them as zero.
        assert_eq!(
            Usage::from_value(&serde_json::json!({"usage": {"total_tokens": 7}})),
            Some(Usage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 7,
            })
        );
    }

    #[test]
    fn chat_stream_body_requests_stream_usage() {
        let body = LlmClient::chat_stream_body("m1", &[ChatMessage::user("hello")], &[], None)
            .expect("body");
        assert_eq!(body["model"], "m1");
        assert_eq!(body["stream"], serde_json::Value::Bool(true));
        assert_eq!(
            body["stream_options"],
            serde_json::json!({"include_usage": true})
        );
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn chat_stream_body_includes_tools_and_choice_when_given() {
        let body = LlmClient::chat_stream_body(
            "m1",
            &[ChatMessage::user("hello")],
            &[ToolSpec::function("t", "d", serde_json::json!({}))],
            Some("auto".to_owned()),
        )
        .expect("body");
        assert_eq!(body["tools"][0]["function"]["name"], "t");
        assert_eq!(body["tool_choice"], "auto");
    }

    #[test]
    fn chat_body_is_non_streaming_with_sampling_params() {
        let body =
            LlmClient::chat_body("m1", &[ChatMessage::user("hello")], 100, 0.0).expect("body");
        assert_eq!(body["model"], "m1");
        assert_eq!(body["stream"], serde_json::Value::Bool(false));
        assert_eq!(body["max_tokens"], serde_json::Value::from(100u32));
        assert_eq!(body["temperature"], serde_json::Value::from(0.0f32));
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], "hello");
    }

    #[test]
    fn timeout_budgets_are_ordered_short_generation_stream() {
        // The summary (a real non-streaming generation) must outlast the
        // one-shot 5 s budget — card 135's whole point — while staying well
        // under the 10-minute streaming budget so a stuck summary cannot hang
        // a worker for ten minutes.
        assert!(
            TOTAL_TIMEOUT < GENERATION_TIMEOUT,
            "the generation budget must exceed the one-shot budget"
        );
        assert!(
            GENERATION_TIMEOUT < STREAM_TIMEOUT,
            "the generation budget must stay under the streaming budget"
        );
        assert_eq!(GENERATION_TIMEOUT, Duration::from_secs(120));
    }

    #[test]
    fn parse_chat_content_extracts_the_assistant_message() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"ls -la"}}]}"#;
        assert_eq!(parse_chat_content(body).as_deref(), Some("ls -la"));
    }

    #[test]
    fn parse_chat_content_rejects_missing_or_non_string_content() {
        assert_eq!(parse_chat_content(r#"{"choices":[]}"#), None);
        assert_eq!(parse_chat_content(r#"{"choices":[{"message":{}}]}"#), None);
        assert_eq!(
            parse_chat_content(r#"{"choices":[{"message":{"content":42}}]}"#),
            None
        );
        assert_eq!(parse_chat_content("not json"), None);
    }

    #[test]
    fn parser_into_result_errors_when_nothing_parseable() {
        let mut parser = ChatStreamParser::new();
        feed(&mut parser, &["data: {broken", "data: also broken"]);
        assert!(parser.into_result().is_err());
    }

    #[test]
    fn parse_sse_line_variants() {
        assert_eq!(parse_sse_line(""), SseLine::Ignorable);
        assert_eq!(parse_sse_line("   "), SseLine::Ignorable);
        assert_eq!(parse_sse_line(": ping"), SseLine::Ignorable);
        assert_eq!(parse_sse_line("data: [DONE]"), SseLine::Done);
        assert_eq!(parse_sse_line("data:[DONE]"), SseLine::Done);
        assert_eq!(
            parse_sse_line(r#"data: {"a":1}"#),
            SseLine::Data(r#"{"a":1}"#.to_owned())
        );
        assert_eq!(parse_sse_line("event: message"), SseLine::Other);
        assert_eq!(parse_sse_line("id: 42"), SseLine::Other);
    }
}
