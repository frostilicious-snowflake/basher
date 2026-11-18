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

/// The total wait (seconds) `run_command` gives a command before returning a
/// `running` outcome to the model, when the model did not say (task 087).
///
/// This used to be an inline 5 s plus a *ten-minute* background poll, so the
/// model was stuck inside the tool for up to ten minutes and could never
/// decide to stop a slow command — the one thing the waiter exists for. Now
/// `wait_seconds` is the whole budget: the command keeps running in the
/// service, the model gets its id, its log path and the output so far, and
/// decides (read the log, `list_commands`, `kill_command`, `send_input`).
const DEFAULT_WAIT_SECONDS: f64 = 30.0;
/// The most one request may wait inline (seconds): the client's per-request
/// timeout is 30 s, so a long budget must be spent in status polls.
const MAX_INLINE_WAIT: f64 = 15.0;
/// The largest total wait a caller may ask for (seconds).
const MAX_WAIT_SECONDS: f64 = 300.0;
/// How many tail lines to request from `POST /execute`.
const DEFAULT_TAIL: u32 = 200;
/// `wait` value for each status poll (seconds; kept under the client's
/// per-request timeout).
const STATUS_POLL_WAIT: u32 = 15;
/// `wait` for the status read a cancelled `run_command` does before it
/// returns (task 111, DC-094): long enough for the SIGTERM the UI sent to
/// take effect, short enough not to stall the stop.
const CANCEL_SETTLE_WAIT: u32 = 2;
/// How long a graceful (`SIGTERM`) cancel gets before it escalates to
/// `SIGKILL` (task 111, DC-094) — or on the user's second press, whichever
/// comes first. A constant, not a setting: a cancel is a user decision, and
/// its grace is not the model's budget.
pub const CANCEL_ESCALATE: std::time::Duration = std::time::Duration::from_secs(2);
/// `wait` for the status read after `send_input` (task 087): long enough for
/// a prompt answer to take effect, short enough not to stall the turn.
const INPUT_SETTLE_WAIT: u32 = 2;
/// How long the agent's `run_command` waits for a human command's lease
/// (task 110, DC-095) before it gives up and runs anyway. The lease is a
/// *decision about ordering*, not a lock: a stuck `sudo` the user left in
/// the lane must never wedge the turn, so the wait is bounded, and the
/// timeout is traced (the model is told nothing — it never asked to wait).
/// A constant, not a setting: it is a property of the two lanes, not a
/// preference.
pub const HUMAN_LEASE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// How often the bounded lease wait re-reads the flag (task 110): short
/// enough that a finished human command releases the agent promptly.
const HUMAN_LEASE_POLL: std::time::Duration = std::time::Duration::from_millis(100);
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
    /// Start `command`, waiting inline up to `inline_wait` seconds (the
    /// service's `POST /execute`). Returns the (possibly still-running)
    /// outcome as soon as the command has an id — that is the moment
    /// [`crate::agent::events::AgentEvent::CommandStarted`] is published
    /// (task 111, DC-094).
    fn start_command(
        &mut self,
        session_id: &str,
        command: &str,
        inline_wait: f64,
    ) -> Result<ExecuteOutcome, AppError>;

    /// One status poll (`GET /execute/{id}/status`), waiting at most `wait`
    /// seconds server-side and tailing new output from the outcome's
    /// `next_offset`. The returned outcome replaces the previous one
    /// (status, exit code, accumulated output, next offset).
    fn poll_command(
        &self,
        session_id: &str,
        outcome: &ExecuteOutcome,
        wait: u32,
    ) -> Result<ExecuteOutcome, AppError>;

    /// Run `command`, waiting up to `wait_seconds` (default
    /// [`DEFAULT_WAIT_SECONDS`]) — the *total* budget, inline plus status
    /// polls. A command still running at the budget's end comes back with
    /// `status == "running"` and its process id: the caller decides what
    /// happens next (read its log, kill it, feed it input). No timeout ever
    /// kills a command (DC-015).
    ///
    /// The default composes [`start_command`] and [`poll_command`] with no
    /// cancel awareness — callers that must honour the turn's stop flag
    /// (the `run_command` tool) drive the primitives themselves, checking
    /// the flag between polls (task 111, DC-094).
    fn execute(
        &mut self,
        session_id: &str,
        command: &str,
        wait_seconds: Option<f64>,
    ) -> Result<ExecuteOutcome, AppError> {
        let budget = wait_seconds
            .unwrap_or(DEFAULT_WAIT_SECONDS)
            .clamp(0.0, MAX_WAIT_SECONDS);
        let mut outcome = self.start_command(session_id, command, budget.min(MAX_INLINE_WAIT))?;
        if outcome.is_finished() {
            return Ok(outcome);
        }
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs_f64(budget.max(0.0));
        while !outcome.is_finished() {
            if std::time::Instant::now() >= deadline {
                break;
            }
            outcome = self.poll_command(session_id, &outcome, STATUS_POLL_WAIT)?;
        }
        Ok(outcome)
    }

    /// Read a text file, returning its content.
    fn read_file(&self, session_id: &str, path: &str) -> Result<String, AppError>;

    /// Write `content` to `path` (parents are created), returning a short
    /// confirmation message.
    fn write_file(&self, session_id: &str, path: &str, content: &str) -> Result<String, AppError>;

    /// List a directory, returning a human-readable listing.
    fn list_dir(&self, session_id: &str, directory: &str) -> Result<String, AppError>;

    /// Search file contents (grep), returning human-readable matches.
    fn search(&self, session_id: &str, query: &str, path: &str) -> Result<String, AppError>;

    /// Stop a running command (`DELETE /execute/{id}`): SIGTERM, or SIGKILL
    /// when `force` is set. Returns the outcome text (the final status, the
    /// exit code and a tail of the output), so the caller can report what
    /// actually happened.
    fn kill_process(
        &self,
        session_id: &str,
        process_id: &str,
        force: bool,
    ) -> Result<String, AppError>;

    /// Send `input` to a running command's stdin — answering a prompt, or
    /// `\u{3}` (Ctrl+C) to interrupt it. Returns the outcome a moment later.
    fn send_input(
        &self,
        session_id: &str,
        process_id: &str,
        input: &str,
    ) -> Result<String, AppError>;

    /// The commands still running in this session: `(id, command)` pairs.
    fn running_processes(&self, session_id: &str) -> Result<Vec<(String, String)>, AppError>;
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
    fn start_command(
        &mut self,
        session_id: &str,
        command: &str,
        inline_wait: f64,
    ) -> Result<ExecuteOutcome, AppError> {
        let body = serde_json::json!({
            "command": command,
            "cwd": null,
            "env": null,
        });
        let path = format!("/execute?wait={inline_wait}&tail={DEFAULT_TAIL}");
        let value = self.http.post_json(&path, &body, Some(session_id))?;
        parse_execute_response(&value.to_string())
    }

    fn poll_command(
        &self,
        session_id: &str,
        outcome: &ExecuteOutcome,
        wait: u32,
    ) -> Result<ExecuteOutcome, AppError> {
        let mut current = outcome.clone();
        let path = format!(
            "/execute/{}/status?offset={}&wait={wait}",
            percent_encode(&current.process_id),
            current.next_offset
        );
        let value = self.http.get_json(&path, Some(session_id))?;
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
        Ok(current)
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

    fn kill_process(
        &self,
        session_id: &str,
        process_id: &str,
        force: bool,
    ) -> Result<String, AppError> {
        // The service answers `DELETE /execute/{id}` with `{"status":
        // "killed"}` and nothing else, so the outcome (final status, exit
        // code, output tail) is read back from the status endpoint — the
        // caller should see what its kill actually did.
        self.http.delete_json(
            &format!("/execute/{}?force={force}", percent_encode(process_id)),
            Some(session_id),
        )?;
        let outcome = self.status(session_id, process_id, 0, STATUS_POLL_WAIT)?;
        Ok(format!(
            "kill sent ({})\n{}",
            if force { "SIGKILL" } else { "SIGTERM" },
            format_outcome(&outcome)
        ))
    }

    fn send_input(
        &self,
        session_id: &str,
        process_id: &str,
        input: &str,
    ) -> Result<String, AppError> {
        let body = serde_json::json!({ "input": input });
        self.http.post_json(
            &format!("/execute/{}/input", percent_encode(process_id)),
            &body,
            Some(session_id),
        )?;
        // A short wait lets a prompt answer take effect before the caller
        // sees the result; the status endpoint's own `wait` does the pacing.
        let outcome = self.status(session_id, process_id, 0, INPUT_SETTLE_WAIT)?;
        Ok(format!("input sent\n{}", format_outcome(&outcome)))
    }

    fn running_processes(&self, session_id: &str) -> Result<Vec<(String, String)>, AppError> {
        let value = self.http.get_json("/execute", Some(session_id))?;
        Ok(parse_process_list(&value))
    }
}

impl OpenTerminalClient {
    /// Read a process's status (and its output tail) from
    /// `GET /execute/{id}/status`.
    fn status(
        &self,
        session_id: &str,
        process_id: &str,
        offset: u64,
        wait: u32,
    ) -> Result<ExecuteOutcome, AppError> {
        let path = format!(
            "/execute/{}/status?offset={offset}&wait={wait}&tail={DEFAULT_TAIL}",
            percent_encode(process_id)
        );
        let value = self.http.get_json(&path, Some(session_id))?;
        parse_execute_response(&value.to_string())
    }
}

/// The `running: N` + `id  command` listing the model (and `:kill`) sees for
/// the commands still running in a session.
#[must_use]
pub fn format_process_list(processes: &[(String, String)]) -> String {
    if processes.is_empty() {
        return "no commands are running".to_owned();
    }
    let mut out = format!("running: {}\n", processes.len());
    for (id, command) in processes {
        out.push_str(&format!("{id}  {}\n", truncate_command(command, 160)));
    }
    out
}

/// The one-line `:kill` notice: the running ids (the notice box is a single
/// row, so the full listing is for the model, not for the user).
#[must_use]
pub fn format_process_notice(processes: &[(String, String)]) -> String {
    match processes {
        [] => "kill: no commands are running".to_owned(),
        [(id, command)] => format!("kill: 1 running — {id} ({})", truncate_command(command, 40)),
        many => {
            let ids: Vec<&str> = many.iter().map(|(id, _)| id.as_str()).collect();
            format!(
                "kill: {} running — {} (:kill <id|all> [force])",
                many.len(),
                ids.join(" · ")
            )
        }
    }
}

/// Resolve a `:kill <target>` argument against the running ids: an exact id
/// wins, otherwise a unique case-insensitive substring does (`:kill e2cdfd`
/// for `20261114-224933-e2cdfd`). An ambiguous or unknown target is an error
/// message for the user, never a guess.
///
/// # Errors
/// Returns the message to show when nothing matches or several do.
pub fn resolve_process<'a>(
    processes: &'a [(String, String)],
    target: &str,
) -> Result<&'a str, String> {
    if let Some((id, _)) = processes.iter().find(|(id, _)| id == target) {
        return Ok(id.as_str());
    }
    let needle = target.to_lowercase();
    let matches: Vec<&str> = processes
        .iter()
        .filter(|(id, _)| id.to_lowercase().contains(&needle))
        .map(|(id, _)| id.as_str())
        .collect();
    match matches.len() {
        1 => Ok(matches[0]),
        0 => Err(format!("no running command matches '{target}'")),
        n => Err(format!(
            "'{target}' matches {n} running commands: {}",
            matches.join(", ")
        )),
    }
}

/// `s`, shortened to `max` characters with an ellipsis (the process list's
/// one-line format).
fn truncate_command(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// Parse a `GET /execute` body (an array of process objects) into the
/// `(id, command)` pairs that are still running.
fn parse_process_list(value: &Value) -> Vec<(String, String)> {
    value
        .as_array()
        .map(|array| {
            array
                .iter()
                .filter(|p| p.get("status").and_then(Value::as_str) == Some("running"))
                .filter_map(|p| {
                    let id = p.get("id").and_then(Value::as_str)?.to_owned();
                    let command = p
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    Some((id, command))
                })
                .collect()
        })
        .unwrap_or_default()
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
    if let Some(path) = &outcome.log_path {
        out.push_str(&format!("log: {path}\n"));
    }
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

/// Wait while the human lane's lease is held (task 110, DC-095): the user's
/// own shell command is running on the same working tree, so the agent's
/// command waits for it instead of racing it (files, the git index, ports).
///
/// Bounded by [`HUMAN_LEASE_WAIT`] — a human command that never returns (a
/// `sudo` waiting for a password, a REPL) can never wedge the turn — and the
/// turn's stop flag ends the wait immediately. Returns `false` when the turn
/// was stopped while waiting (the caller must start nothing).
fn wait_for_human_lease(ctx: &ToolContext) -> bool {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let Some(busy) = &ctx.human_busy else {
        return true; // Outside the loop, or a sub-agent: no lane to wait for.
    };
    if !busy.load(Ordering::Relaxed) {
        return true;
    }
    let started = Instant::now();
    crate::trace::log(
        "human lane: the agent's run_command waits for the user's command".to_owned(),
    );
    while busy.load(Ordering::Relaxed) && started.elapsed() < HUMAN_LEASE_WAIT {
        if let Some(stop) = &ctx.stop {
            if stop.load(Ordering::Relaxed) {
                crate::trace::log(
                    "human lane: the lease wait was stopped by the turn's stop flag".to_owned(),
                );
                return false;
            }
        }
        std::thread::sleep(HUMAN_LEASE_POLL);
    }
    if busy.load(Ordering::Relaxed) {
        crate::trace::log(format!(
            "human lane: the lease timed out after {:.0}s — the command runs anyway",
            HUMAN_LEASE_WAIT.as_secs_f64()
        ));
    } else {
        crate::trace::log(format!(
            "human lane: the lease cleared after {:.1}s",
            started.elapsed().as_secs_f64()
        ));
    }
    true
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
         The command runs in a non-interactive shell of the sidecar (`/bin/sh` on macOS \
         and Linux, `cmd.exe` on Windows), not the user's interactive shell: aliases, \
         functions and startup files are not loaded, so use the full command or an \
         absolute path and that shell's own syntax only — never zsh- or fish-only \
         syntax on unix, and never PowerShell syntax on Windows. \
         Waits `wait_seconds` (default 30) for it to finish — in total, not per \
         round. A command still running then returns its process id, its log path \
         and the output so far with status 'running': it keeps running, so read its \
         log (read_file), list what is running (list_commands), stop it \
         (kill_command), feed it input (send_input), or run it again with a larger \
         wait_seconds — never start the same command twice. The command runs with \
         the user's permissions."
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
                    "description": "How long (seconds) to wait for the command before reporting it as running. Defaults to 30; at most 300."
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
            .filter(|w| *w >= 0.0 && *w <= MAX_WAIT_SECONDS);
        // The step lease (task 110, DC-095): a shell command the *user* typed
        // in the human lane holds the working tree. Wait for it — bounded —
        // before the snapshot, so both the journal's pre-state and the
        // command itself see the user's command finished. A stop during the
        // wait is honoured: nothing is started.
        if !wait_for_human_lease(ctx) {
            return Ok(ToolResult::fail(
                "stopped by the user: the turn was cancelled while waiting for the user's own \
                 command to finish — nothing was started."
                    .to_owned(),
            ));
        }
        // Journal + snapshots (DC-024): the pre-command snapshot is taken
        // *synchronously* (bounded: files over 1 MiB are skipped) *before*
        // the command runs — that is the only moment the pre-change state
        // is observable — and the record append happens on a background
        // thread. Relative paths resolve against the conversation's
        // working directory (the PTY cwd captured at turn start — the
        // sidecar keeps the session cwd in sync with it).
        let cwd = ctx.cwd.clone();
        let snap = crate::journal::take_snapshot(command, cwd.clone());
        // The record's origin (task 109, DC-096): under AUTO the command went
        // through no gate, so the journal says `go` rather than `ai`.
        if ctx.auto_run {
            crate::journal::record_ai_go(command, cwd, snap);
        } else {
            crate::journal::record_ai(command, cwd, snap);
        }
        let result = run_command(&mut *self.api, &ctx.session_id, command, wait, ctx);
        // Task 029: the command has finished (or been stopped), so its
        // post-state is observable now — hash the tracked files on the
        // journal thread (bounded, best-effort) so a later :undo can
        // detect edits made outside basher. A failed command may still
        // have touched files.
        crate::journal::spawn_fingerprint_previous();
        result
    }
}

/// The `run_command` body (task 111, DC-094): start the command, publish
/// [`AgentEvent::CommandStarted`] the moment the process id exists — before
/// any polling — then poll until it finishes, the budget elapses, or the
/// turn's stop flag is set. A stop is *not* a timeout (DC-015): the UI has
/// already sent the command a SIGTERM, so this returns a truthful stopped
/// result (output so far, exit code, log path) and marks it failed so the
/// model does not retry a command the user just killed.
fn run_command(
    api: &mut dyn OpenTerminalApi,
    session_id: &str,
    command: &str,
    wait: Option<f64>,
    ctx: &ToolContext,
) -> Result<ToolResult, AppError> {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let budget = wait
        .unwrap_or(DEFAULT_WAIT_SECONDS)
        .clamp(0.0, MAX_WAIT_SECONDS);
    let started_at = Instant::now();
    let mut outcome = api.start_command(session_id, command, budget.min(MAX_INLINE_WAIT))?;

    // The id exists: publish it now (the UI shows `> ran: … (pid …, …s)`
    // and can cancel from the UI thread — this call is blocked in a poll,
    // it cannot kill anything itself).
    if let (Some(emit), Some(call_id)) = (&ctx.on_event, &ctx.call_id) {
        emit.emit(crate::agent::events::AgentEvent::CommandStarted {
            call_id: call_id.clone(),
            process_id: outcome.process_id.clone(),
            command: command.to_owned(),
        });
    }

    if outcome.is_finished() {
        return Ok(ToolResult::ok(format_outcome(&outcome)));
    }
    {
        let deadline = started_at + Duration::from_secs_f64(budget);
        loop {
            // The turn's stop flag, checked between polls (the 15 s
            // long-poll must not delay the reaction, DC-094).
            if let Some(stop) = &ctx.stop {
                if stop.load(Ordering::Relaxed) {
                    // One short settle read: the UI's SIGTERM needs a
                    // moment to land, and the result should report what
                    // actually happened (a late cancel — the command
                    // already finished — comes back as a normal result).
                    let settled = api
                        .poll_command(session_id, &outcome, CANCEL_SETTLE_WAIT)
                        .unwrap_or(outcome.clone());
                    if settled.is_finished() {
                        break Ok(ToolResult::ok(format_outcome(&settled)));
                    }
                    let elapsed = started_at.elapsed().as_secs_f64();
                    let exit = settled
                        .exit_code
                        .map(|code| format!(" (exit {code})"))
                        .unwrap_or_default();
                    let mut text = format!(
                        "stopped by the user: SIGTERM after {elapsed:.1}s{exit} — the user cancelled this command; do not retry it."
                    );
                    if !settled.output.trim().is_empty() {
                        text.push_str("\noutput so far:\n");
                        text.push_str(&settled.output);
                        if !settled.output.ends_with('\n') {
                            text.push('\n');
                        }
                    }
                    break Ok(ToolResult::fail(text));
                }
            }
            if Instant::now() >= deadline {
                break Ok(ToolResult::ok(format_outcome(&outcome)));
            }
            outcome = api.poll_command(session_id, &outcome, STATUS_POLL_WAIT)?;
            if outcome.is_finished() {
                break Ok(ToolResult::ok(format_outcome(&outcome)));
            }
        }
    }
}

/// `kill_command` — stop a running command (task 087).
pub struct KillCommandTool {
    api: Box<dyn OpenTerminalApi>,
}

impl KillCommandTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for KillCommandTool {
    fn name(&self) -> &str {
        "kill_command"
    }
    fn description(&self) -> &str {
        "Stop a command that is still running, by process id. Sends SIGTERM; set \
         `force` for SIGKILL when the command ignores it. Use this when a command \
         takes too long, waits for input you cannot answer, or is no longer \
         needed — `list_commands` shows what is running."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "process_id": {
                    "type": "string",
                    "description": "The process id `run_command` reported."
                },
                "force": {
                    "type": "boolean",
                    "description": "Send SIGKILL instead of SIGTERM. Defaults to false."
                }
            },
            "required": ["process_id"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(process_id) = arg_str(args, "process_id") else {
            return Ok(ToolResult::fail("missing required argument 'process_id'"));
        };
        if process_id.trim().is_empty() {
            return Ok(ToolResult::fail("argument 'process_id' must not be empty"));
        }
        let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
        let text = self.api.kill_process(&ctx.session_id, process_id, force)?;
        Ok(ToolResult::ok(text))
    }
}

/// `send_input` — write to a running command's stdin (task 087).
pub struct SendInputTool {
    api: Box<dyn OpenTerminalApi>,
}

impl SendInputTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for SendInputTool {
    fn name(&self) -> &str {
        "send_input"
    }
    fn description(&self) -> &str {
        "Send text to the stdin of a command that is already running: answer a \
         prompt (a password, `[y/N]`, a REPL), or interrupt it with `\\u0003` \
         (Ctrl+C). Include the newline the program waits for. The result reports \
         the command's status and new output."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "process_id": {
                    "type": "string",
                    "description": "The process id `run_command` reported."
                },
                "input": {
                    "type": "string",
                    "description": "The text to write to stdin; `\\u0003` is Ctrl+C. Include a trailing newline when the program reads a line."
                }
            },
            "required": ["process_id", "input"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(process_id) = arg_str(args, "process_id") else {
            return Ok(ToolResult::fail("missing required argument 'process_id'"));
        };
        let Some(input) = arg_str(args, "input") else {
            return Ok(ToolResult::fail("missing required argument 'input'"));
        };
        if process_id.trim().is_empty() {
            return Ok(ToolResult::fail("argument 'process_id' must not be empty"));
        }
        let text = self.api.send_input(&ctx.session_id, process_id, input)?;
        Ok(ToolResult::ok(text))
    }
}

/// `list_commands` — what is still running (task 087).
pub struct ListCommandsTool {
    api: Box<dyn OpenTerminalApi>,
}

impl ListCommandsTool {
    #[must_use]
    pub fn new(api: Box<dyn OpenTerminalApi>) -> Self {
        Self { api }
    }
}

impl Tool for ListCommandsTool {
    fn name(&self) -> &str {
        "list_commands"
    }
    fn description(&self) -> &str {
        "List the commands still running in this conversation's session, with \
         their process ids. Pair it with `kill_command` and `send_input`; a \
         command left running by an earlier turn shows up here."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({ "type": "object", "properties": {} })
    }
    fn execute(&mut self, _args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let processes = self.api.running_processes(&ctx.session_id)?;
        Ok(ToolResult::ok(format_process_list(&processes)))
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
        /// The outcome `poll_command` returns (the default is to repeat the
        /// start outcome).
        poll_outcome: Option<ExecuteOutcome>,
        file_content: String,
        listing: Value,
        search_body: Value,
        /// `kill_process` scripted result, plus the calls it received.
        killed: Option<String>,
        kill_calls: std::rc::Rc<std::cell::RefCell<Vec<(String, bool)>>>,
        /// `send_input` scripted result, plus the calls it received.
        sent: Option<String>,
        input_calls: std::rc::Rc<std::cell::RefCell<Vec<(String, String)>>>,
        /// `running_processes` scripted `(id, command)` pairs.
        processes: Vec<(String, String)>,
    }

    impl OpenTerminalApi for MockApi {
        fn start_command(
            &mut self,
            _session_id: &str,
            _command: &str,
            _inline_wait: f64,
        ) -> Result<ExecuteOutcome, AppError> {
            self.outcome
                .clone()
                .ok_or_else(|| AppError::Tool("mock: no execute outcome scripted".to_owned()))
        }
        /// The mock polls never change the outcome (tests script the final
        /// state up front; the cancel tests script a finished `poll_outcome`).
        fn poll_command(
            &self,
            _session_id: &str,
            outcome: &ExecuteOutcome,
            _wait: u32,
        ) -> Result<ExecuteOutcome, AppError> {
            Ok(self.poll_outcome.clone().unwrap_or_else(|| outcome.clone()))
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
        fn kill_process(
            &self,
            _session_id: &str,
            process_id: &str,
            force: bool,
        ) -> Result<String, AppError> {
            self.kill_calls
                .borrow_mut()
                .push((process_id.to_owned(), force));
            self.killed
                .clone()
                .ok_or_else(|| AppError::Tool("mock: no kill scripted".to_owned()))
        }
        fn send_input(
            &self,
            _session_id: &str,
            process_id: &str,
            input: &str,
        ) -> Result<String, AppError> {
            self.input_calls
                .borrow_mut()
                .push((process_id.to_owned(), input.to_owned()));
            self.sent
                .clone()
                .ok_or_else(|| AppError::Tool("mock: no input scripted".to_owned()))
        }
        fn running_processes(&self, _session_id: &str) -> Result<Vec<(String, String)>, AppError> {
            Ok(self.processes.clone())
        }
    }

    fn ctx() -> ToolContext<'static> {
        ToolContext::new("conv-42", Config::default())
    }

    /// A context whose sink lifetime is the caller's (task 111): the cancel
    /// tests attach a local sink and stop flag to it.
    fn ctx_with<'a>() -> ToolContext<'a> {
        ToolContext::new("conv-42", Config::default())
    }

    /// A test sink that captures the events a tool publishes (task 111).
    #[derive(Default)]
    struct CapturingSink {
        events: std::sync::Mutex<Vec<crate::agent::events::AgentEvent>>,
    }

    impl<'a> crate::agent::events::EventSink<'a> for CapturingSink {
        fn emit(&self, event: crate::agent::events::AgentEvent) {
            self.events.lock().unwrap().push(event);
        }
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

    /// An HTTP stub that answers the three terminal-control endpoints the
    /// tasks depend on — `DELETE /execute/{id}`, `POST /execute/{id}/input`
    /// and `GET /execute/{id}/status` / `GET /execute` — and records every
    /// request line, so the client's exact wire shapes are pinned (task 087).
    fn control_endpoint_stub() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 8192];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                recorder.lock().expect("lock").push(request.clone());
                let first = request.lines().next().unwrap_or_default().to_owned();
                let (status_line, body) = if first.starts_with("DELETE /execute/") {
                    ("200 OK", r#"{"status":"killed"}"#.to_owned())
                } else if first.starts_with("POST /execute/") && first.contains("/input") {
                    ("200 OK", r#"{"status":"ok"}"#.to_owned())
                } else if first.contains("/status") {
                    (
                        "200 OK",
                        r#"{"id":"p-1","status":"killed","exit_code":-9,"output":["bye"],
                            "next_offset":5}"#
                            .to_owned(),
                    )
                } else {
                    // `GET /execute`: one running, one finished.
                    (
                        "200 OK",
                        r#"[{"id":"p-1","command":"sleep 45","status":"running"},
                            {"id":"p-0","command":"ls","status":"done","exit_code":0}]"#
                            .to_owned(),
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (port, seen)
    }

    #[test]
    fn terminal_control_hits_the_right_endpoints() {
        let (port, seen) = control_endpoint_stub();
        let client = OpenTerminalClient::new(format!("http://127.0.0.1:{port}"), "key");

        let killed = client.kill_process("conv-1", "p-1", true).expect("kill");
        assert!(killed.contains("killed (exit -9)"), "{killed}");
        assert!(killed.contains("bye"), "{killed}");

        let sent = client
            .send_input("conv-1", "p-1", "hello\n")
            .expect("send_input");
        assert!(sent.starts_with("input sent"), "{sent}");

        let running = client.running_processes("conv-1").expect("list");
        assert_eq!(running, vec![("p-1".to_owned(), "sleep 45".to_owned())]);

        let requests = seen.lock().expect("lock").clone();
        assert!(
            requests
                .iter()
                .any(|r| r.starts_with("DELETE /execute/p-1?force=true ")),
            "{requests:?}"
        );
        let input = requests
            .iter()
            .find(|r| r.starts_with("POST /execute/p-1/input "))
            .expect("input request");
        assert!(input.contains(r#"{"input":"hello\n"}"#), "{input}");
        assert!(
            requests.iter().any(|r| r.starts_with("GET /execute ")),
            "{requests:?}"
        );
        // Every control call is scoped to the conversation (the service keys
        // its processes by this header, so one session cannot touch another's).
        assert!(
            requests
                .iter()
                .all(|r| r.contains("x-session-id: conv-1") || r.contains("X-Session-Id: conv-1")),
            "{requests:?}"
        );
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

    /// Task 111 (DC-094): the moment the process id exists — before any
    /// polling — the tool publishes `CommandStarted`, so the UI can show
    /// the pid and cancel from its own thread.
    #[test]
    fn run_command_publishes_command_started_before_polling() {
        let sink = CapturingSink::default();
        let mut tool = RunCommandTool::new(Box::new(MockApi {
            outcome: Some(ExecuteOutcome {
                process_id: "p-9".to_owned(),
                status: "running".to_owned(),
                exit_code: None,
                output: String::new(),
                next_offset: 0,
                log_path: None,
            }),
            poll_outcome: Some(ExecuteOutcome {
                process_id: "p-9".to_owned(),
                status: "completed".to_owned(),
                exit_code: Some(0),
                output: "done".to_owned(),
                next_offset: 1,
                log_path: None,
            }),
            ..Default::default()
        }));
        let mut c = ctx_with();
        c.on_event = Some(&sink);
        c.call_id = Some("call-1".to_owned());
        let result = tool
            .execute(&serde_json::json!({ "command": "echo hi" }), &c)
            .expect("run");
        assert!(result.ok);
        let events = sink.events.lock().unwrap();
        assert!(
            events.iter().any(|event| {
                matches!(
                    event,
                    crate::agent::events::AgentEvent::CommandStarted {
                        call_id,
                        process_id,
                        command,
                    } if call_id == "call-1"
                        && process_id == "p-9"
                        && command == "echo hi"
                )
            }),
            "no CommandStarted in {events:?}"
        );
    }

    /// Task 111 (DC-094): a stop flag set during the poll makes the tool
    /// return a truthful stopped result — the output so far, the exit code,
    /// and a `do not retry` mark — so the next round does not retry blindly.
    #[test]
    fn run_command_returns_a_truthful_stopped_result_when_cancelled() {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut tool = RunCommandTool::new(Box::new(MockApi {
            outcome: Some(ExecuteOutcome {
                process_id: "p-7".to_owned(),
                status: "running".to_owned(),
                exit_code: None,
                output: "working".to_owned(),
                next_offset: 1,
                log_path: None,
            }),
            poll_outcome: Some(ExecuteOutcome {
                process_id: "p-7".to_owned(),
                status: "running".to_owned(),
                exit_code: None,
                output: "working\nmore".to_owned(),
                next_offset: 2,
                log_path: None,
            }),
            ..Default::default()
        }));
        let mut c = ctx_with();
        c.stop = Some(stop);
        let result = tool
            .execute(&serde_json::json!({ "command": "sleep 45" }), &c)
            .expect("run");
        assert!(!result.ok);
        assert!(
            result.output.contains("stopped by the user: SIGTERM after"),
            "{result:?}"
        );
        assert!(result.output.contains("do not retry it"), "{result:?}");
        assert!(result.output.contains("output so far"), "{result:?}");
        assert!(result.output.contains("working\nmore"), "{result:?}");
    }

    /// Task 110 (DC-095): the step lease. A human shell command holds the
    /// working tree, so `run_command` waits for the flag — and it waits
    /// *bounded*: a flag that is never cleared still lets the command run
    /// (a stuck `sudo` must not wedge the turn). A stop during the wait ends
    /// it at once, and nothing is started.
    #[test]
    fn run_command_waits_for_the_human_lease_and_never_wedges() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        // Clear: no wait at all.
        let mut c = ctx_with();
        c.human_busy = Some(Arc::new(AtomicBool::new(false)));
        assert!(wait_for_human_lease(&c));

        // Held and released by the UI thread: the wait returns true.
        let busy = Arc::new(AtomicBool::new(true));
        let released = Arc::clone(&busy);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            released.store(false, Ordering::Relaxed);
        });
        let mut c = ctx_with();
        c.human_busy = Some(Arc::clone(&busy));
        assert!(wait_for_human_lease(&c));
        releaser.join().expect("releaser");

        // Held forever and the turn stopped: the wait ends immediately.
        let mut c = ctx_with();
        c.human_busy = Some(Arc::new(AtomicBool::new(true)));
        c.stop = Some(Arc::new(AtomicBool::new(true)));
        let started = std::time::Instant::now();
        assert!(
            !wait_for_human_lease(&c),
            "a stop during the lease wait starts nothing"
        );
        assert!(
            started.elapsed() < HUMAN_LEASE_WAIT,
            "the stop did not wait for the bound"
        );

        // No lane at all (a sub-agent, a standalone dispatch): no wait.
        let mut c = ctx_with();
        c.human_busy = None;
        assert!(wait_for_human_lease(&c));
    }

    /// Task 110 (DC-095): the lease's bound is a constant, and the wait
    /// polls — a long bound must not turn into a busy loop.
    #[test]
    fn the_human_lease_is_bounded_and_polled() {
        assert_eq!(
            HUMAN_LEASE_WAIT.as_secs(),
            30,
            "the bound is a constant, and a timeout is traced"
        );
        assert!(
            HUMAN_LEASE_POLL < HUMAN_LEASE_WAIT,
            "the wait polls the flag, and each poll is a fraction of the bound"
        );
    }

    /// Task 111 (DC-094): a late cancel — the settle read finds the command
    /// already finished (the SIGTERM landed) — comes back as a normal
    /// result, not a failure.
    #[test]
    fn run_command_late_cancel_comes_back_as_a_normal_result() {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut tool = RunCommandTool::new(Box::new(MockApi {
            outcome: Some(ExecuteOutcome {
                process_id: "p-8".to_owned(),
                status: "running".to_owned(),
                exit_code: None,
                output: String::new(),
                next_offset: 0,
                log_path: None,
            }),
            poll_outcome: Some(ExecuteOutcome {
                process_id: "p-8".to_owned(),
                status: "completed".to_owned(),
                exit_code: Some(143),
                output: "done".to_owned(),
                next_offset: 1,
                log_path: Some("/logs/p-8.log".to_owned()),
            }),
            ..Default::default()
        }));
        let mut c = ctx_with();
        c.stop = Some(stop);
        let result = tool
            .execute(&serde_json::json!({ "command": "sleep 45" }), &c)
            .expect("run");
        assert!(result.ok, "{result:?}");
        assert!(result.output.contains("process: p-8"), "{result:?}");
        assert!(
            result.output.contains("status: completed (exit 143)"),
            "{result:?}"
        );
        assert!(result.output.contains("done"), "{result:?}");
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
    // --- terminal control (task 087) ---

    #[test]
    fn kill_command_reports_the_outcome_and_forwards_force() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let api = MockApi {
            killed: Some(
                "kill sent (SIGKILL)\nprocess: p-1\nstatus: killed (exit -9)\n".to_owned(),
            ),
            kill_calls: calls.clone(),
            ..Default::default()
        };
        let mut tool = KillCommandTool::new(Box::new(api));
        let result = tool
            .execute(
                &serde_json::json!({ "process_id": "p-1", "force": true }),
                &ctx(),
            )
            .expect("execute");
        assert!(result.ok);
        assert!(
            result.output.contains("killed (exit -9)"),
            "{}",
            result.output
        );
        assert_eq!(calls.borrow().as_slice(), &[("p-1".to_owned(), true)]);
    }

    #[test]
    fn kill_command_requires_an_id() {
        let mut tool = KillCommandTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(&serde_json::json!({}), &ctx())
            .expect("execute");
        assert!(!result.ok);
        assert!(result.output.contains("process_id"), "{}", result.output);
        let result = tool
            .execute(&serde_json::json!({ "process_id": "  " }), &ctx())
            .expect("execute");
        assert!(!result.ok);
    }

    #[test]
    fn send_input_forwards_the_text_verbatim() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let api = MockApi {
            sent: Some("input sent\nprocess: p-2\nstatus: done (exit 0)\nGOT:hello".to_owned()),
            input_calls: calls.clone(),
            ..Default::default()
        };
        let mut tool = SendInputTool::new(Box::new(api));
        let result = tool
            .execute(
                &serde_json::json!({ "process_id": "p-2", "input": "hello\n" }),
                &ctx(),
            )
            .expect("execute");
        assert!(result.ok);
        assert!(result.output.contains("GOT:hello"), "{}", result.output);
        assert_eq!(
            calls.borrow().as_slice(),
            &[("p-2".to_owned(), "hello\n".to_owned())]
        );
        // Ctrl+C reaches the process unchanged (no escaping).
        let result = tool
            .execute(
                &serde_json::json!({ "process_id": "p-2", "input": "\u{3}" }),
                &ctx(),
            )
            .expect("execute");
        assert!(result.ok);
        assert_eq!(calls.borrow()[1].1, "\u{3}");
    }

    #[test]
    fn send_input_requires_both_arguments() {
        let mut tool = SendInputTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(&serde_json::json!({ "process_id": "p" }), &ctx())
            .expect("execute");
        assert!(!result.ok);
        assert!(result.output.contains("input"), "{}", result.output);
        let result = tool
            .execute(&serde_json::json!({ "input": "x" }), &ctx())
            .expect("execute");
        assert!(!result.ok);
    }

    #[test]
    fn list_commands_reports_what_is_running() {
        let api = MockApi {
            processes: vec![
                ("20261114-224933-1c726f".to_owned(), "sleep 45".to_owned()),
                (
                    "20261114-224934-048035".to_owned(),
                    "npm run dev".to_owned(),
                ),
            ],
            ..Default::default()
        };
        let mut tool = ListCommandsTool::new(Box::new(api));
        let result = tool
            .execute(&serde_json::json!({}), &ctx())
            .expect("execute");
        assert!(result.ok);
        assert!(result.output.contains("running: 2"), "{}", result.output);
        assert!(result.output.contains("sleep 45"));
        assert!(result.output.contains("npm run dev"));
    }

    #[test]
    fn list_commands_says_so_when_nothing_runs() {
        let mut tool = ListCommandsTool::new(Box::new(MockApi::default()));
        let result = tool
            .execute(&serde_json::json!({}), &ctx())
            .expect("execute");
        assert_eq!(result.output, "no commands are running");
    }

    #[test]
    fn parse_process_list_keeps_only_running_processes() {
        let body = serde_json::json!([
            { "id": "a", "command": "sleep 1", "status": "running" },
            { "id": "b", "command": "ls", "status": "done", "exit_code": 0 },
            { "id": "c", "command": "cat", "status": "killed", "exit_code": -15 },
            { "id": "d", "command": "tail -f x", "status": "running" }
        ]);
        assert_eq!(
            parse_process_list(&body),
            vec![
                ("a".to_owned(), "sleep 1".to_owned()),
                ("d".to_owned(), "tail -f x".to_owned())
            ]
        );
        assert!(parse_process_list(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn format_process_list_truncates_a_long_command() {
        let long = "x".repeat(400);
        let text = format_process_list(&[("id".to_owned(), long.clone())]);
        assert!(text.contains("running: 1"));
        assert!(text.contains('…'), "the command is shortened: {text}");
        assert!(text.len() < 300, "one line per process: {text}");
    }

    #[test]
    fn resolve_process_prefers_exact_then_a_unique_fragment() {
        let processes = vec![
            ("20261114-224933-1c726f".to_owned(), "sleep 45".to_owned()),
            (
                "20261114-224934-048035".to_owned(),
                "npm run dev".to_owned(),
            ),
        ];
        assert_eq!(
            resolve_process(&processes, "20261114-224934-048035"),
            Ok("20261114-224934-048035")
        );
        assert_eq!(
            resolve_process(&processes, "048035"),
            Ok("20261114-224934-048035")
        );
        // `2249` appears in both ids: never a guess.
        let err = resolve_process(&processes, "2249").expect_err("ambiguous");
        assert!(err.contains("matches 2"), "{err}");
        let err = resolve_process(&processes, "nope").expect_err("unknown");
        assert!(err.contains("no running command matches"), "{err}");
    }

    #[test]
    fn terminal_control_parameters_are_declared() {
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(KillCommandTool::new(Box::new(MockApi::default()))),
            Box::new(SendInputTool::new(Box::new(MockApi::default()))),
            Box::new(ListCommandsTool::new(Box::new(MockApi::default()))),
        ];
        let required: Vec<Vec<String>> = tools
            .iter()
            .map(|tool| {
                tool.parameters()
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(required[0], vec!["process_id"]);
        assert_eq!(required[1], vec!["process_id", "input"]);
        assert!(required[2].is_empty(), "list_commands takes no arguments");
        assert!(tools.iter().all(|t| !t.description().is_empty()));
    }
}
