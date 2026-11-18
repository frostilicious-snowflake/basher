//! Events the agent loop emits while it runs (task 005, phase D).
//!
//! These are the units the UI layer (phase H) renders: a tool starting, a
//! tool finishing, an approval prompt, reasoning and answer text, and a
//! single terminal `Finished` event per run. Every variant is `Send +
//! 'static` because the next chunk ships them across an `mpsc` channel from
//! the agent thread.

use serde_json::Value;

/// A request from the assistant's `basher` tool to the app itself (task 084):
/// the model's only lever on Basher's own surface. The tool sends it to the UI
/// as [`AgentEvent::AppActionRequested`]; the UI applies it when the turn that
/// asked for it has finished (`App::end_turn`) — never mid-turn, where the
/// settings pane and the command list would fight the running overlay for the
/// screen, and where a quit would be decided by a model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    /// Quit Basher. The app still asks (`quit Basher? [y/N]`) before it tears
    /// anything down: the tool's request is a request, not a decision.
    Quit,
    /// Open the settings panel (the `:settings` surface).
    Settings,
    /// Open the command list (the palette `F1` / `:help` opens).
    Commands,
}

/// Why an agent run ended. Always exactly one `Finished` event per run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// The model produced a final answer.
    FinalAnswer,
    /// `max_rounds` was exhausted (a controlled stop, not a failure).
    MaxRounds,
    /// The caller set the stop flag.
    Stopped,
    /// A model/transport failure or an unproductive round; the message is
    /// human-readable.
    Error(String),
}

/// One observable step of an agent run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A fragment of the model's reasoning (rendered collapsible).
    ReasoningDelta(String),
    /// A tool call is about to be executed. `display` is a short human
    /// summary derived from the tool name and args (see
    /// [`display_for_tool`]).
    ToolStarted {
        call_id: String,
        name: String,
        display: String,
    },
    /// A command the tool started is running in the sidecar (task 111,
    /// DC-094). Emitted as soon as the process id exists — *before* any
    /// polling — so the UI can show it (`> ran: … (pid …, …s)`) and cancel
    /// it (`kill_process`) without waiting for the tool to return.
    CommandStarted {
        call_id: String,
        process_id: String,
        command: String,
    },
    /// A tool call finished. `output` is the text the model received
    /// (the same text fed back as a tool-result message).
    ToolFinished {
        call_id: String,
        name: String,
        ok: bool,
        output: String,
        duration_ms: u64,
    },
    /// The UI should ask the user whether `command` may run (DC-017). `id`
    /// is a run-unique counter so the UI can pair answers with prompts.
    ApprovalRequested { id: u64, command: String },
    /// A short, non-answer line (e.g. "(compressing: …)", loop notices).
    Notice(String),
    /// The assistant's `basher` tool asked for a UI action (task 084). The UI
    /// applies it once the turn has finished.
    AppActionRequested { action: AppAction },
    /// The conversation was compacted before this run started (task
    /// 022, DC-029): the oldest turns were folded into `summary`
    /// (`before` → `after` estimated tokens). The UI renders the
    /// collapsible `┆ context compacted …` line.
    Compacted {
        before: usize,
        after: usize,
        summary: String,
    },
    /// A fragment of the model's visible answer, in stream order.
    ContentDelta(String),
    /// The run is over. The last event of every run.
    Finished { reason: FinishReason },
}

/// A sink for agent events that can be shared with a tool while it runs
/// (task 111, DC-094).
///
/// The agent loop owns one `FnMut` (the channel sender the UI sees); a tool
/// executing inside `dispatch` needs to emit an event too — a
/// [`AgentEvent::CommandStarted`] the moment the process id exists. The
/// loop hands tools an `Arc<dyn EventSink<'a>>` wrapping that same `FnMut`
/// (behind a mutex), so events from inside a tool and events from the loop
/// arrive in order through one sender. The lifetime is the sink's — the
/// loop's `emit` borrow, for the duration of one dispatch.
pub trait EventSink<'a>: Send + Sync {
    /// Deliver one event to the sink.
    fn emit(&self, event: AgentEvent);
}

impl AgentEvent {
    /// Convenience constructors for the most-used variants.
    #[must_use]
    pub fn notice(text: impl Into<String>) -> Self {
        Self::Notice(text.into())
    }

    #[must_use]
    pub fn finished(reason: FinishReason) -> Self {
        Self::Finished { reason }
    }
}

/// A short human summary of a tool call for the UI, derived from the tool
/// name and its args. Missing args fall back to the bare tool name.
#[must_use]
pub fn display_for_tool(name: &str, args: &Value) -> String {
    match name {
        "run_command" => arg_str(args, "command")
            .map(|command| {
                crate::i18n::ta("events-ran-command", &[("command", format!("{command}"))])
            })
            .unwrap_or_else(|| name.to_owned()),
        "read_file" => arg_str(args, "path")
            .map(|path| crate::i18n::ta("events-reading-path", &[("path", format!("{path}"))]))
            .unwrap_or_else(|| name.to_owned()),
        "write_file" => arg_str(args, "path")
            .map(|path| crate::i18n::ta("events-wrote-path", &[("path", format!("{path}"))]))
            .unwrap_or_else(|| name.to_owned()),
        "list_dir" => arg_str(args, "path")
            .map(|path| crate::i18n::ta("events-listing-path", &[("path", format!("{path}"))]))
            .unwrap_or_else(|| name.to_owned()),
        "search" => arg_str(args, "query")
            .map(|query| {
                crate::i18n::ta("events-searching-query", &[("query", format!("{query}"))])
            })
            .unwrap_or_else(|| name.to_owned()),
        "web_search" => arg_str(args, "query")
            .map(|query| {
                crate::i18n::ta(
                    "events-searching-the-web-query",
                    &[("query", format!("{query}"))],
                )
            })
            .unwrap_or_else(|| name.to_owned()),
        "undo" => match arg_str(args, "op") {
            Some("restore") => {
                let target = args
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|i| format!("#{i}"))
                    .or_else(|| arg_str(args, "id").map(str::to_owned))
                    .unwrap_or_default();
                crate::i18n::ta(
                    "events-undo-restore-target",
                    &[("target", format!("{target}"))],
                )
            }
            Some(_) => crate::i18n::t("events-undo-list").to_owned(),
            None => name.to_owned(),
        },
        "spawn_subagent" => arg_str(args, "task")
            .map(|task| format!("subagent: {}", truncate_chars(task, 80)))
            .unwrap_or_else(|| name.to_owned()),
        // Basher's own surface (task 084): `basher: quit`, `basher: settings`,
        // `basher: commands`.
        "basher" => arg_str(args, "action")
            .map(|action| {
                crate::i18n::ta("events-basher-action", &[("action", format!("{action}"))])
            })
            .unwrap_or_else(|| name.to_owned()),
        // AI notes (task 054, DC-049): the one-line transcript step that makes
        // a silent note save visible.
        "remember" => arg_str(args, "text")
            .map(|text| {
                crate::i18n::ta(
                    "events-remember",
                    &[("arg1", format!("{}", truncate_chars(text, 70)))],
                )
            })
            .unwrap_or_else(|| name.to_owned()),
        "recall" => arg_str(args, "query")
            .map(|query| {
                crate::i18n::ta(
                    "events-recall",
                    &[("arg1", format!("{}", truncate_chars(query, 70)))],
                )
            })
            .unwrap_or_else(|| crate::i18n::t("events-recall-recent-notes").to_owned()),
        "forget" => match args.get("id") {
            Some(Value::Number(number)) => {
                crate::i18n::ta("events-forget-number", &[("number", format!("{number}"))])
            }
            Some(Value::String(id)) => {
                crate::i18n::ta("events-forget-id", &[("id", format!("{id}"))])
            }
            None => name.to_owned(),
            _ => name.to_owned(),
        },
        other => other.to_owned(),
    }
}

/// Pull a string argument out of a tool-args object.
fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// Keep at most `max` characters, appending an ellipsis when truncated.
fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn agent_event_is_send_and_static() {
        fn assert_send_static<T: Send + 'static>() {}
        assert_send_static::<AgentEvent>();
        assert_send_static::<FinishReason>();
    }

    #[test]
    fn display_run_command() {
        assert_eq!(
            display_for_tool("run_command", &json!({"command": "ls -la"})),
            "ran: ls -la"
        );
    }

    #[test]
    fn display_file_tools() {
        assert_eq!(
            display_for_tool("read_file", &json!({"path": "src/main.rs"})),
            "reading src/main.rs"
        );
        assert_eq!(
            display_for_tool("write_file", &json!({"path": "a.txt", "content": "x"})),
            "wrote a.txt"
        );
        assert_eq!(
            display_for_tool("list_dir", &json!({"path": "/tmp"})),
            "listing /tmp"
        );
    }

    #[test]
    fn display_search_tools() {
        assert_eq!(
            display_for_tool("search", &json!({"query": "fn main"})),
            "searching fn main"
        );
        assert_eq!(
            display_for_tool("web_search", &json!({"query": "rust async"})),
            "searching the web: rust async"
        );
    }

    #[test]
    fn display_spawn_subagent_truncates_long_tasks() {
        let long = "x".repeat(200);
        let display = display_for_tool("spawn_subagent", &json!({"task": long}));
        assert!(display.starts_with("subagent: "));
        // 80 chars of task + the ellipsis.
        assert_eq!(display.len(), "subagent: ".len() + 80 + "…".len());
        assert!(display.ends_with('…'));
    }

    #[test]
    fn display_spawn_subagent_short_task_untouched() {
        assert_eq!(
            display_for_tool("spawn_subagent", &json!({"task": "count files"})),
            "subagent: count files"
        );
    }

    #[test]
    fn display_notes_tools() {
        assert_eq!(
            display_for_tool("remember", &json!({"text": "debian uses apt"})),
            "remember: debian uses apt"
        );
        let long = "x".repeat(200);
        let display = display_for_tool("remember", &json!({"text": long}));
        assert_eq!(display.len(), "remember: ".len() + 70 + "…".len());
        assert_eq!(
            display_for_tool("recall", &json!({"query": "debian"})),
            "recall: debian"
        );
        assert_eq!(
            display_for_tool("recall", &json!({})),
            crate::i18n::t("events-recall-recent-notes")
        );
        assert_eq!(display_for_tool("forget", &json!({"id": 7})), "forget #7");
    }

    #[test]
    fn display_unknown_tool_falls_back_to_name() {
        assert_eq!(display_for_tool("mystery", &json!({})), "mystery");
    }

    #[test]
    fn display_the_basher_tool_names_its_action() {
        // Task 084.
        assert_eq!(
            display_for_tool("basher", &json!({"action": "quit"})),
            "basher: quit"
        );
        assert_eq!(
            display_for_tool("basher", &json!({"action": "commands"})),
            "basher: commands"
        );
        assert_eq!(display_for_tool("basher", &json!({})), "basher");
    }

    #[test]
    fn app_action_is_send_and_static() {
        fn assert_send_static<T: Send + 'static>() {}
        assert_send_static::<AppAction>();
    }

    #[test]
    fn display_missing_args_fall_back_to_name() {
        assert_eq!(display_for_tool("read_file", &json!({})), "read_file");
        assert_eq!(display_for_tool("run_command", &json!(null)), "run_command");
    }
}
