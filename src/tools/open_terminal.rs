//! Open Terminal tools: shell execution and filesystem access via the
//! Basher-managed sidecar (DC-005, DC-014).
//!
//! [`OpenTerminalClient`] is the HTTP implementation of the
//! [`OpenTerminalApi`] trait; the five tools hold the trait object, so tests
//! (and later, mocks) can substitute any implementation. Every request sends
//! `Authorization: Bearer <key>` (via the client) and
//! `X-Session-Id: <conversation id>` (from the [`ToolContext`]) so the
//! service keeps a per-conversation working directory.
//!
//! [`ToolContext`]: crate::tools::ToolContext

use serde_json::Value;

use crate::error::AppError;
use crate::sidecar::client::{percent_encode, SidecarHttpClient};
use crate::tools::{Tool, ToolContext, ToolResult};

/// Inline wait (seconds) passed to `POST /execute`: give short commands a
/// chance to finish in the request, then keep polling in the background
/// (DC-015: no hard command-duration limit).
const DEFAULT_INLINE_WAIT: f64 = 5.0;
/// How many tail lines to request from `POST /execute`.
const DEFAULT_TAIL: u32 = 200;
/// Overall budget for the post-inline polling loop.
const POLL_BUDGET: std::time::Duration = std::time::Duration::from_secs(600);
/// `wait` value for each status poll (seconds; kept under the client's
/// per-request timeout).
const STATUS_POLL_WAIT: u32 = 15;
/// Maximum grep matches to fetch.
const SEARCH_MAX_RESULTS: u32 = 50;

/// The (possibly still-running) outcome of a command execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecuteOutcome {
    pub process_id: String,
    /// `"running"` while the command is active; the provider's terminal
    /// status (`"completed"`, ...) once it is done.
    pub status: String,
    pub exit_code: Option<i64>,
    /// Accumulated stdout/stderr text.
    pub output: String,
    /// Offset for tailing new output on the next status poll.
    pub next_offset: u64,
    /// Where the service stores the full log, if it reports one.
    pub log_path: Option<String>,
}

impl ExecuteOutcome {
    /// Whether the command has finished.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.status != "running"
    }
}

/// The Open Terminal service API the tools depend on.
pub trait OpenTerminalApi {
    /// Run `command`, waiting inline up to `wait_seconds` (default
    /// [`DEFAULT_INLINE_WAIT`]) and then polling in the background for up to
    /// [`POLL_BUDGET`]. A command still running at the budget's end comes
    /// back with `status == "running"` — the caller may poll again later.
    fn execute(
        &mut self,
        session_id: &str,
        command: &str,
        wait_seconds: Option<f64>,
    ) -> Result<ExecuteOutcome, AppError>;

    /// Read a text file, returning its content.
    fn read_file(&self, session_id: &str, path: &str) -> Result<String, AppError>;

    /// Write `content` to `path` (parents are created), returning a short
    /// confirmation message.
    fn write_file(&self, session_id: &str, path: &str, content: &str) -> Result<String, AppError>;

    /// List a directory, returning a human-readable listing.
    fn list_dir(&self, session_id: &str, directory: &str) -> Result<String, AppError>;

    /// Search file contents (grep), returning human-readable matches.
    fn search(&self, session_id: &str, query: &str, path: &str) -> Result<String, AppError>;
}

/// The HTTP implementation of [`OpenTerminalApi`].
#[derive(Debug, Clone)]
pub struct OpenTerminalClient {
    http: SidecarHttpClient,
}

impl OpenTerminalClient {
    /// A client for the sidecar at `base_url` with its `api_key`.
    #[must_use]
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            http: SidecarHttpClient::new(base_url, api_key),
        }
    }

    /// Point the sidecar session's working directory at `path`.
    ///
    /// The sidecar keeps a per-session cwd (keyed by `X-Session-Id`) and
    /// resolves every relative tool path against it; it does NOT track `cd`
    /// run inside `execute`. The UI thread must re-sync it before each turn
    /// so `run_command`/`read_file`/`list_dir` operate where the user's
    /// prompt actually is (see the "harmonized locations" fix).
    pub fn set_session_cwd(
        &self,
        session_id: &str,
        path: &std::path::Path,
    ) -> Result<(), AppError> {
        let body = serde_json::json!({ "path": path.to_string_lossy() });
        self.http
            .post_json("/files/cwd", &body, Some(session_id))
            .map(|_| ())
    }
}

impl OpenTerminalApi for OpenTerminalClient {
    fn execute(
        &mut self,
        session_id: &str,
        command: &str,
        wait_seconds: Option<f64>,
    ) -> Result<ExecuteOutcome, AppError> {
        let wait = wait_seconds.unwrap_or(DEFAULT_INLINE_WAIT);
        let body = serde_json::json!({
            "command": command,
            "cwd": null,
            "env": null,
        });
        let path = format!("/execute?wait={wait}&tail={DEFAULT_TAIL}");
        let value = self.http.post_json(&path, &body, Some(session_id))?;
        let mut outcome = parse_execute_response(&value.to_string())?;
        if !outcome.is_finished() {
            outcome = poll_to_completion(&self.http, &outcome, session_id)?;
        }
        Ok(outcome)
    }

    fn read_file(&self, session_id: &str, path: &str) -> Result<String, AppError> {
        let value = self.http.get_json(
            &format!("/files/read?path={}", percent_encode(path)),
            Some(session_id),
        )?;
        extract_text(&value)
    }

    fn write_file(&self, session_id: &str, path: &str, content: &str) -> Result<String, AppError> {
        let body = serde_json::json!({ "path": path, "content": content });
        self.http
            .post_json("/files/write", &body, Some(session_id))?;
        Ok(format!("wrote {} byte(s) to {path}", content.len()))
    }

    fn list_dir(&self, session_id: &str, directory: &str) -> Result<String, AppError> {
        let value = self.http.get_json(
            &format!("/files/list?directory={}", percent_encode(directory)),
            Some(session_id),
        )?;
        Ok(format_listing(&value))
    }

    fn search(&self, session_id: &str, query: &str, path: &str) -> Result<String, AppError> {
        let value = self.http.get_json(
            &format!(
                "/files/grep?query={}&path={}&regex=false&match_per_line=true&max_results={SEARCH_MAX_RESULTS}",
                percent_encode(query),
                percent_encode(path)
            ),
            Some(session_id),
        )?;
        Ok(format_search(&value))
    }
}

/// Poll `GET /execute/{id}/status` until the command finishes or
/// [`POLL_BUDGET`] elapses, tailing new output by offset. Returning a
/// `running` outcome at the budget's end is *not* an error: long commands
/// simply keep running (DC-015).
fn poll_to_completion(
    http: &SidecarHttpClient,
    outcome: &ExecuteOutcome,
    session_id: &str,
) -> Result<ExecuteOutcome, AppError> {
    use std::time::Instant;

    let deadline = Instant::now() + POLL_BUDGET;
    let mut current = outcome.clone();
    while !current.is_finished() {
        if Instant::now() >= deadline {
            return Ok(current);
        }
        let path = format!(
            "/execute/{}/status?offset={}&wait={STATUS_POLL_WAIT}",
            percent_encode(&current.process_id),
            current.next_offset
        );
        let value = http.get_json(&path, Some(session_id))?;
        if let Some(status) = value.get("status").and_then(Value::as_str) {
            current.status = status.to_owned();
        }
        if let Some(code) = value.get("exit_code").and_then(Value::as_i64) {
            current.exit_code = Some(code);
        }
        if let Some(offset) = value.get("next_offset").and_then(Value::as_u64) {
            current.next_offset = offset;
        }
        let new_output = join_output(value.get("output"));
        if !new_output.is_empty() {
            if !current.output.is_empty() && !current.output.ends_with('\n') {
                current.output.push('\n');
            }
            current.output.push_str(&new_output);
        }
    }
    Ok(current)
}

/// Parse a `POST /execute` (or status) response body into an
/// [`ExecuteOutcome`]. `output` may be an array of lines or a plain string.
pub fn parse_execute_response(body: &str) -> Result<ExecuteOutcome, AppError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|err| AppError::Tool(format!("invalid execute response: {err}")))?;
    let process_id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::Tool("the execute response has no process id".to_owned()))?
        .to_owned();
    Ok(ExecuteOutcome {
        process_id,
        status: value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned(),
        exit_code: value.get("exit_code").and_then(Value::as_i64),
        output: join_output(value.get("output")),
        next_offset: value
            .get("next_offset")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        log_path: value
            .get("log_path")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// Turn an `output` field (array of lines, or a plain string) into text.
///
/// Entries may be plain strings (treated as lines) or objects of the shape
/// the 0.16 sidecar actually logs: `{"type": "stdout|stderr|output", "data":
/// "<chunk>"}`. Object entries are stream *fragments*, so they are
/// concatenated as-is instead of getting a newline separator between them —
/// the chunks already carry their own `\r\n` where lines end.
fn join_output(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => {
            let mut text = String::new();
            for item in items {
                match item {
                    Value::String(line) => {
                        if !text.is_empty() && !text.ends_with('\n') {
                            text.push('\n');
                        }
                        text.push_str(line);
                    }
                    Value::Object(fields) => {
                        if let Some(chunk) = fields.get("data").and_then(Value::as_str) {
                            text.push_str(chunk);
                        }
                    }
                    other => text.push_str(&other.to_string()),
                }
            }
            text
        }
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Pull readable text out of a `/files/read` response (a string, an object
/// with a `content` field, or the raw body).
fn extract_text(value: &Value) -> Result<String, AppError> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Object(fields) => fields
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| AppError::Tool("the read response has no text content".to_owned())),
        other => Ok(other.to_string()),
    }
}

/// Format a `/files/list` response as a short human-readable listing.
pub fn format_listing(body: &Value) -> String {
    let dir = body.get("dir").and_then(Value::as_str).unwrap_or(".");
    let writable = body
        .get("writable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut out = format!(
        "{dir} (writable: {})\n",
        if writable { "yes" } else { "no" }
    );
    match body.get("entries").and_then(Value::as_array) {
        Some(entries) if !entries.is_empty() => {
            for entry in entries {
                match entry {
                    Value::String(name) => out.push_str(&format!("- {name}\n")),
                    Value::Object(fields) => {
                        let name = fields.get("name").and_then(Value::as_str).unwrap_or("?");
                        let is_dir = matches!(
                            fields.get("type").and_then(Value::as_str),
                            Some("dir") | Some("directory")
                        );
                        out.push_str(&format!("- {name}{}\n", if is_dir { " (dir)" } else { "" }));
                    }
                    other => out.push_str(&format!("- {other}\n")),
                }
            }
        }
        _ => out.push_str("(empty)\n"),
    }
    out
}

/// Format a `/files/grep` response as `path:line: text` matches. Accepts
/// `{"matches": [...]}`, `{"results": [...]}` or a bare array; items may be
/// strings or objects with `path`/`line`/`text` fields.
pub fn format_search(body: &Value) -> String {
    let items = body
        .get("matches")
        .or_else(|| body.get("results"))
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    match items {
        Some(items) if !items.is_empty() => {
            let mut out = String::new();
            for item in items {
                match item {
                    Value::String(text) => out.push_str(&format!("{text}\n")),
                    Value::Object(fields) => {
                        let path = fields.get("path").and_then(Value::as_str).unwrap_or("");
                        let text = fields
                            .get("text")
                            .or_else(|| fields.get("line_text"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        match fields.get("line").and_then(Value::as_u64) {
                            Some(line) => out.push_str(&format!("{path}:{line}: {text}\n")),
                            None => out.push_str(&format!("{path}: {text}\n")),
                        }
                    }
                    other => out.push_str(&format!("{other}\n")),
                }
            }
            out
        }
        _ => "no matches".to_owned(),
    }
}

/// Format an [`ExecuteOutcome`] as the text the model sees.
pub fn format_outcome(outcome: &ExecuteOutcome) -> String {
    let exit = outcome
        .exit_code
        .map(|code| format!(" (exit {code})"))
        .unwrap_or_default();
    let status = if outcome.is_finished() {
        format!("{}{exit}", outcome.status)
    } else {
        format!("{} — still running", outcome.status)
    };
    let mut out = format!("process: {}\nstatus: {status}\n", outcome.process_id);
    if !outcome.output.trim().is_empty() {
        out.push('\n');
        out.push_str(&outcome.output);
        if !outcome.output.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Pull a required string argument out of a tool call's args object.
fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `run_command` — run a shell command in the conversation's working
/// directory.
pub struct RunCommandTool {
    api: Box<dyn OpenTerminalApi>,
}

impl RunCommandTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for RunCommandTool {
    fn name(&self) -> &str {
        "run_command"
    }
    fn description(&self) -> &str {
        "Run a shell command in the user's working directory and return its output. \
         Short commands finish inline; long ones report status 'running' with the \
         output so far — re-run with the same command or check the files to see \
         progress. The command runs with the user's permissions."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The shell command to run."
                },
                "wait_seconds": {
                    "type": "number",
                    "description": "How long (seconds) to wait inline before reporting a running command. Defaults to 5."
                }
            },
            "required": ["command"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(command) = arg_str(args, "command") else {
            return Ok(ToolResult::fail("missing required argument 'command'"));
        };
        if command.trim().is_empty() {
            return Ok(ToolResult::fail("argument 'command' must not be empty"));
        }
        let wait = args
            .get("wait_seconds")
            .and_then(Value::as_f64)
            .filter(|w| *w >= 0.0 && *w <= 300.0);
        // Journal + snapshots (DC-024): the pre-command snapshot is taken
        // *synchronously* (bounded: files over 1 MiB are skipped) *before*
        // the command runs — that is the only moment the pre-change state
        // is observable — and the record append happens on a background
        // thread. Relative paths resolve against the conversation's
        // working directory (the PTY cwd captured at turn start — the
        // sidecar keeps the session cwd in sync with it).
        let cwd = ctx.cwd.clone();
        let snap = crate::journal::take_snapshot(command, cwd.clone());
        crate::journal::record_ai(command, cwd, snap);
        let outcome = self.api.execute(&ctx.session_id, command, wait);
        // Task 029: the command has finished, so its post-state is
        // observable now — hash the tracked files on the journal thread
        // (bounded, best-effort) so a later :undo can detect edits made
        // outside basher. Runs on the error path too: a failed command may
        // still have touched files.
        crate::journal::spawn_fingerprint_previous();
        let outcome = outcome?;
        Ok(ToolResult::ok(format_outcome(&outcome)))
    }
}

/// `read_file` — read a text file.
pub struct ReadFileTool {
    api: Box<dyn OpenTerminalApi>,
}

impl ReadFileTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Read a text file from the user's filesystem and return its content."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path of the file to read."
                }
            },
            "required": ["path"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(path) = arg_str(args, "path") else {
            return Ok(ToolResult::fail("missing required argument 'path'"));
        };
        match self.api.read_file(&ctx.session_id, path) {
            Ok(content) => Ok(ToolResult::ok(content)),
            Err(err) => Ok(ToolResult::fail(format!("failed to read {path}: {err}"))),
        }
    }
}

/// `write_file` — write a text file (parents created).
pub struct WriteFileTool {
    api: Box<dyn OpenTerminalApi>,
}

impl WriteFileTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Write text content to a file on the user's filesystem, creating parent \
         directories as needed. Overwrites the file if it exists."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path of the file to write."
                },
                "content": {
                    "type": "string",
                    "description": "The full content to write."
                }
            },
            "required": ["path", "content"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(path) = arg_str(args, "path") else {
            return Ok(ToolResult::fail("missing required argument 'path'"));
        };
        let Some(content) = arg_str(args, "content") else {
            return Ok(ToolResult::fail("missing required argument 'content'"));
        };
        if ctx.read_only {
            return Ok(ToolResult::fail(
                "read-only mode is on: files cannot be modified",
            ));
        }
        match self.api.write_file(&ctx.session_id, path, content) {
            Ok(message) => Ok(ToolResult::ok(message)),
            Err(err) => Ok(ToolResult::fail(format!("failed to write {path}: {err}"))),
        }
    }
}

/// `list_dir` — list a directory.
pub struct ListDirTool {
    api: Box<dyn OpenTerminalApi>,
}

impl ListDirTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for ListDirTool {
    fn name(&self) -> &str {
        "list_dir"
    }
    fn description(&self) -> &str {
        "List the entries of a directory on the user's filesystem."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path of the directory to list. Defaults to the working directory when omitted."
                }
            }
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let path = arg_str(args, "path").unwrap_or(".");
        match self.api.list_dir(&ctx.session_id, path) {
            Ok(listing) => Ok(ToolResult::ok(listing)),
            Err(err) => Ok(ToolResult::fail(format!("failed to list {path}: {err}"))),
        }
    }
}

/// `search` — grep file contents.
pub struct SearchTool {
    api: Box<dyn OpenTerminalApi>,
}

impl SearchTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for SearchTool {
    fn name(&self) -> &str {
        "search"
    }
    fn description(&self) -> &str {
        "Search file contents (grep) under a directory on the user's filesystem \
         and return matching lines."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The literal text to search for."
                },
                "path": {
                    "type": "string",
                    "description": "Directory to search under. Defaults to the working directory when omitted."
                }
            },
            "required": ["query"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(query) = arg_str(args, "query") else {
            return Ok(ToolResult::fail("missing required argument 'query'"));
        };
        let path = arg_str(args, "path").unwrap_or(".");
        match self.api.search(&ctx.session_id, query, path) {
            Ok(matches) => Ok(ToolResult::ok(matches)),
            Err(err) => Ok(ToolResult::fail(format!("search failed: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    /// A scripted in-memory [`OpenTerminalApi`] for tool tests.
    #[derive(Default)]
    struct MockApi {
        outcome: Option<ExecuteOutcome>,
        file_content: String,
        listing: Value,
        search_body: Value,
    }

    impl OpenTerminalApi for MockApi {
        fn execute(
            &mut self,
            _session_id: &str,
            _command: &str,
            _wait_seconds: Option<f64>,
        ) -> Result<ExecuteOutcome, AppError> {
            self.outcome
                .clone()
                .ok_or_else(|| AppError::Tool("mock: no execute outcome scripted".to_owned()))
        }
        fn read_file(&self, _session_id: &str, _path: &str) -> Result<String, AppError> {
            Ok(self.file_content.clone())
        }
        fn write_file(
            &self,
            _session_id: &str,
            path: &str,
            content: &str,
        ) -> Result<String, AppError> {
            Ok(format!("wrote {} byte(s) to {path}", content.len()))
        }
        fn list_dir(&self, _session_id: &str, _directory: &str) -> Result<String, AppError> {
            Ok(format_listing(&self.listing))
        }
        fn search(&self, _session_id: &str, _query: &str, _path: &str) -> Result<String, AppError> {
            Ok(format_search(&self.search_body))
        }
    }

    fn ctx() -> ToolContext {
        ToolContext::new("conv-42", Config::default())
    }

    /// An HTTP stub that answers `POST /files/cwd` with `200` and *anything
    /// else* with `404`, so the client is verified against the exact endpoint
    /// the sidecar exposes for re-syncing the session cwd.
    fn cwd_endpoint_stub() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let request = String::from_utf8_lossy(&buffer);
                let is_cwd_post = request.starts_with("POST /files/cwd ");
                let response: &str = if is_cwd_post {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"cwd\":\"/tmp\"}"
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    #[test]
    fn set_session_cwd_posts_to_files_cwd() {
        let port = cwd_endpoint_stub();
        let client = OpenTerminalClient::new(format!("http://127.0.0.1:{port}"), "key");
        client
            .set_session_cwd("conv-42", std::path::Path::new("/home/u"))
            .expect("POST /files/cwd must succeed");
    }

    // --- journal hook (DC-024, task 013) ---

    #[test]
    fn run_command_records_the_ai_line_in_the_journal() {
        use crate::config::JournalConfig;
        use crate::journal::{self, Author, Record};

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("basher-ai-journal-{}-{nanos}", std::process::id()));
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).expect("make cwd");
        let target = cwd.join("ai-target.txt");
        std::fs::write(&target, b"ai content").expect("seed target");

        // Arms the process-wide journal at an explicit temp root. A second
        // call (from other tests) is a no-op — `OnceLock`.
        journal::init_at(&base, JournalConfig::default());
        journal::set_enabled(true);

        let mut tool = RunCommandTool::new(Box::new(MockApi {
            outcome: Some(ExecuteOutcome {
                process_id: "p-1".to_owned(),
                status: "completed".to_owned(),
                exit_code: Some(0),
                output: String::new(),
                next_offset: 0,
                log_path: None,
            }),
            ..Default::default()
        }));
        let mut ctx = ctx();
        ctx.cwd = Some(cwd.clone());

        let result = tool
            .execute(&serde_json::json!({"command": "rm ai-target.txt"}), &ctx)
            .expect("execute");
        assert!(result.ok);

        // The record lands on a background thread: poll briefly.
        let file = base.join("journal/commands.jsonl");
        let mut line = None;
        for _ in 0..100 {
            if let Ok(raw) = std::fs::read_to_string(&file) {
                if let Some(l) = raw.lines().find(|l| l.contains("ai-target.txt")) {
                    line = Some(l.to_owned());
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let Some(line) = line else {
            let _ = std::fs::remove_dir_all(&base);
            panic!("no AI journal record within 5 s");
        };
        let record: Record = serde_json::from_str(&line).expect("record json");
        assert_eq!(record.author, Author::Ai);
        assert_eq!(record.line, "rm ai-target.txt");
        assert_eq!(record.cwd, Some(cwd.display().to_string()));
        assert_eq!(record.tracked.len(), 1);
        assert_eq!(record.tracked[0].path, target.display().to_string());
        let hash = record.tracked[0].hash.clone().expect("snapshot stored");
        let blob = base.join("snapshots").join(&hash[..2]).join(&hash[2..]);
        assert_eq!(std::fs::read(&blob).expect("blob"), b"ai content");
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- parse_execute_response ---

    #[test]
    fn parse_execute_response_completed() {
        let body = r#"{
            "id": "p-1",
            "command": "ls",
            "cwd": "/home/u",
            "status": "completed",
            "exit_code": 0,
            "log_path": "/logs/p-1.log",
            "output": ["a", "b"],
            "next_offset": 2
        }"#;
        let outcome = parse_execute_response(body).expect("parse");
        assert_eq!(outcome.process_id, "p-1");
        assert_eq!(outcome.status, "completed");
        assert!(outcome.is_finished());
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(outcome.output, "a\nb");
        assert_eq!(outcome.next_offset, 2);
        assert_eq!(outcome.log_path.as_deref(), Some("/logs/p-1.log"));
    }

    #[test]
    fn parse_execute_response_running() {
        let body = r#"{
            "id": "p-2",
            "status": "running",
            "exit_code": null,
            "output": ["building..."],
            "next_offset": 1
        }"#;
        let outcome = parse_execute_response(body).expect("parse");
        assert!(!outcome.is_finished());
        assert_eq!(outcome.exit_code, None);
        assert_eq!(outcome.output, "building...");
    }

    #[test]
    fn parse_execute_response_accepts_string_output() {
        let body = r#"{ "id": "p-3", "status": "completed", "output": "plain text" }"#;
        let outcome = parse_execute_response(body).expect("parse");
        assert_eq!(outcome.output, "plain text");
    }

    /// The 0.16 sidecar logs output entries as
    /// `{"type": "stdout|stderr|output", "data": "<chunk>"}` objects (see the
    /// owner report "shell command output isn't being captured": the old
    /// parser read every entry as a string and dropped them all).
    #[test]
    fn parse_execute_response_reads_object_entries_data_field() {
        let body = r#"{
            "id": "p-4",
            "status": "done",
            "exit_code": 0,
            "output": [{"type": "output", "data": "/tmp\r\n"}],
            "next_offset": 1
        }"#;
        let outcome = parse_execute_response(body).expect("parse");
        assert_eq!(outcome.output, "/tmp\r\n");
        assert!(format_outcome(&outcome).contains("/tmp"));
    }

    /// Object entries are stream fragments: no separator is injected between
    /// them (their own `\r\n` carries the line breaks).
    #[test]
    fn parse_execute_response_concatenates_object_entry_fragments() {
        let body = r#"{
            "id": "p-5",
            "status": "done",
            "output": [
                {"type": "stdout", "data": "hel"},
                {"type": "stdout", "data": "lo\r\n"},
                {"type": "stderr", "data": "!"},
                {"type": "stdout", "data": "\nnext line"}
            ]
        }"#;
        let outcome = parse_execute_response(body).expect("parse");
        assert_eq!(outcome.output, "hello\r\n!\nnext line");
    }

    #[test]
    fn parse_execute_response_missing_id_is_an_error() {
        assert!(parse_execute_response(r#"{ "status": "completed" }"#).is_err());
    }

    #[test]
    fn parse_execute_response_invalid_json_is_an_error() {
        assert!(parse_execute_response("not json").is_err());
    }

    // --- formatters ---

    #[test]
    fn format_outcome_completed_with_output() {
        let outcome = ExecuteOutcome {
            process_id: "p-1".to_owned(),
            status: "completed".to_owned(),
            exit_code: Some(0),
            output: "hello".to_owned(),
            next_offset: 1,
            log_path: None,
        };
        let text = format_outcome(&outcome);
        assert!(text.contains("process: p-1"));
        assert!(text.contains("status: completed (exit 0)"));
        assert!(text.contains("hello"));
    }

    #[test]
    fn format_outcome_running_marks_still_running() {
        let outcome = ExecuteOutcome {
            process_id: "p-2".to_owned(),
            status: "running".to_owned(),
            exit_code: None,
            output: "so far".to_owned(),
            next_offset: 5,
            log_path: None,
        };
        let text = format_outcome(&outcome);
        assert!(text.contains("status: running — still running"));
        assert!(text.contains("so far"));
    }

    #[test]
    fn format_listing_entries() {
        let body = serde_json::json!({
            "dir": "/home/u",
            "writable": true,
            "entries": [
                "file.txt",
                { "name": "src", "type": "dir" }
            ]
        });
        let text = format_listing(&body);
        assert!(text.starts_with("/home/u (writable: yes)"));
        assert!(text.contains("- file.txt"));
        assert!(text.contains("- src (dir)"));
    }

    #[test]
    fn format_listing_empty() {
        let body = serde_json::json!({ "dir": "/empty", "writable": false, "entries": [] });
        let text = format_listing(&body);
        assert!(text.contains("(empty)"));
    }

    #[test]
    fn format_search_object_matches() {
        let body = serde_json::json!({
            "matches": [
                { "path": "a.rs", "line": 3, "text": "fn main" },
                { "path": "b.rs", "line": 9, "text": "fn main" }
            ]
        });
        let text = format_search(&body);
        assert!(text.contains("a.rs:3: fn main"));
        assert!(text.contains("b.rs:9: fn main"));
    }

    #[test]
    fn format_search_string_matches_and_empty() {
        let body = serde_json::json!({ "results": ["x:1: found"] });
        assert!(format_search(&body).contains("x:1: found"));
        assert_eq!(
            format_search(&serde_json::json!({"matches": []})),
            "no matches"
        );
    }

    // --- tools ---

    #[test]
    fn run_command_executes_and_formats() {
        let mut tool = RunCommandTool::new(Box::new(MockApi {
            outcome: Some(ExecuteOutcome {
                process_id: "p-9".to_owned(),
                status: "completed".to_owned(),
                exit_code: Some(0),
                output: "ok".to_owned(),
                next_offset: 1,
                log_path: None,
            }),
            ..Default::default()
        }));
        let result = tool
            .execute(&serde_json::json!({ "command": "echo hi" }), &ctx())
            .expect("run");
        assert!(result.ok);
        assert!(result.output.contains("process: p-9"));
        assert!(result.output.contains("ok"));
    }

    #[test]
    fn run_command_requires_command() {
        let mut tool = RunCommandTool::new(Box::new(MockApi::default()));
        let result = tool.execute(&serde_json::json!({}), &ctx()).expect("run");
        assert!(!result.ok);
        assert!(result.output.contains("command"));
    }

    #[test]
    fn run_command_rejects_empty_command() {
        let mut tool = RunCommandTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(&serde_json::json!({ "command": "   " }), &ctx())
            .expect("run");
        assert!(!result.ok);
    }

    #[test]
    fn read_file_returns_content() {
        let mut tool = ReadFileTool::new(Box::new(MockApi {
            file_content: "line1\nline2".to_owned(),
            ..Default::default()
        }));
        let result = tool
            .execute(&serde_json::json!({ "path": "/a.txt" }), &ctx())
            .expect("read");
        assert!(result.ok);
        assert_eq!(result.output, "line1\nline2");
    }

    #[test]
    fn read_file_requires_path() {
        let mut tool = ReadFileTool::new(Box::new(MockApi::default()));
        let result = tool.execute(&serde_json::json!({}), &ctx()).expect("read");
        assert!(!result.ok);
    }

    #[test]
    fn write_file_writes() {
        let mut tool = WriteFileTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(
                &serde_json::json!({ "path": "/a.txt", "content": "x" }),
                &ctx(),
            )
            .expect("write");
        assert!(result.ok);
        assert!(result.output.contains("/a.txt"));
    }

    #[test]
    fn write_file_blocked_in_read_only_mode() {
        let mut tool = WriteFileTool::new(Box::new(MockApi::default()));
        let mut c = ctx();
        c.read_only = true;
        let result = tool
            .execute(&serde_json::json!({ "path": "/a.txt", "content": "x" }), &c)
            .expect("write");
        assert!(!result.ok);
        assert!(result.output.contains("read-only"));
    }

    #[test]
    fn list_dir_defaults_to_working_directory() {
        let mut tool = ListDirTool::new(Box::new(MockApi {
            listing: serde_json::json!({ "dir": ".", "writable": true, "entries": ["a"] }),
            ..Default::default()
        }));
        let result = tool.execute(&serde_json::json!({}), &ctx()).expect("list");
        assert!(result.ok);
        assert!(result.output.contains("- a"));
    }

    #[test]
    fn search_requires_query() {
        let mut tool = SearchTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(&serde_json::json!({ "path": "." }), &ctx())
            .expect("search");
        assert!(!result.ok);
        assert!(result.output.contains("query"));
    }

    #[test]
    fn search_returns_formatted_matches() {
        let mut tool = SearchTool::new(Box::new(MockApi {
            search_body: serde_json::json!({ "matches": [{ "path": "a", "line": 1, "text": "t" }] }),
            ..Default::default()
        }));
        let result = tool
            .execute(&serde_json::json!({ "query": "t" }), &ctx())
            .expect("search");
        assert!(result.ok);
        assert!(result.output.contains("a:1: t"));
    }

    #[test]
    fn tool_schemas_declare_required_arguments() {
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(RunCommandTool::new(Box::new(MockApi::default()))),
            Box::new(ReadFileTool::new(Box::new(MockApi::default()))),
            Box::new(WriteFileTool::new(Box::new(MockApi::default()))),
            Box::new(ListDirTool::new(Box::new(MockApi::default()))),
            Box::new(SearchTool::new(Box::new(MockApi::default()))),
        ];
        for tool in &tools {
            let params = tool.parameters();
            assert_eq!(params.get("type").and_then(Value::as_str), Some("object"));
            assert!(params.get("properties").is_some());
            assert!(!tool.description().is_empty());
        }
        let run: Vec<Box<dyn Tool>> =
            vec![Box::new(RunCommandTool::new(Box::new(MockApi::default())))];
        let params = run[0].parameters();
        let required = params.get("required").and_then(Value::as_array);
        assert_eq!(required, Some(&vec![Value::String("command".to_owned())]));
    }
}
