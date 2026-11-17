//! The MCP-style tool system (DC-005).
//!
//! A [`Tool`] is a named capability the model can invoke: a description, a
//! JSON-schema parameter object, and an executor. A [`ToolRegistry`] holds
//! the enabled tools, builds the `tools[]` array for the LLM request, and
//! dispatches calls by name. Unknown tools are not errors — they come back
//! as a failed [`ToolResult`] the agent loop can feed straight back to the
//! model.
//!
//! Tool implementations live in sibling modules: `open_terminal` (shell +
//! filesystem via the sidecar), `web_search` (SearXNG), `subagent`
//! (offloading a sub-task; the real runner arrives with the agent loop),
//! `load_skill` (skill recipes, DC-023; registered only when skills
//! exist), `notes` (the model-written fact store, DC-049), `basher` (the
//! app's own surface: quit, settings, the command list — task 084; registered
//! on the agent thread, which owns the event sender it needs).

pub mod basher;
pub mod fetch_url;
pub mod load_skill;
pub mod notes;
pub mod open_terminal;
pub mod subagent;
pub mod undo;
pub mod web_search;

use std::collections::HashMap;

use serde_json::Value;

use crate::config::Config;
use crate::error::AppError;
use crate::llm::ToolSpec;
use crate::sidecar::SidecarInfo;

use open_terminal::OpenTerminalClient;
use web_search::WebSearchTool;

/// A capability the model can invoke.
pub trait Tool {
    /// The name the model uses to call this tool.
    fn name(&self) -> &str;

    /// A one-paragraph description shown to the model.
    fn description(&self) -> &str;

    /// JSON schema object describing the parameters.
    fn parameters(&self) -> Value;

    /// Execute the tool with the model-provided `args`.
    fn execute(&mut self, args: &Value, ctx: &ToolContext<'_>) -> Result<ToolResult, AppError>;
}

/// Everything a tool needs to know about the conversation it is acting in.
///
/// Designed for extension: later phases (approval, budgets, sub-agent
/// context) add fields here. The lifetime is the event sink's (task 111,
/// DC-094): the agent loop's `emit` borrow, alive for one dispatch.
pub struct ToolContext<'a> {
    /// The conversation/session id; sent as `X-Session-Id` to Open Terminal
    /// so it can keep a per-session working directory.
    pub session_id: String,
    /// A snapshot of the config at the start of the conversation.
    pub config: Config,
    /// Read-only mode (DC-017): when set, mutating tools must refuse.
    pub read_only: bool,
    /// The working directory the conversation's commands run in (the PTY
    /// shell's cwd at turn start). Used by the journal (DC-024) to resolve
    /// relative paths; `None` when unknown (e.g. sub-agents).
    pub cwd: Option<std::path::PathBuf>,
    /// Extension bag for later phases (opaque to tools that do not need it).
    pub extra: HashMap<String, Value>,
    /// The agent loop's event sink (task 111, DC-094): a tool that starts
    /// long-running work can publish [`crate::agent::events::AgentEvent`]s
    /// (a `CommandStarted`) as soon as the work exists, before it returns.
    /// A plain reference — the sink is the loop's own `emit`, borrowed for
    /// the one dispatch that owns this context. `None` outside the agent
    /// loop (standalone dispatches, tests).
    pub on_event: Option<&'a dyn crate::agent::events::EventSink<'a>>,
    /// The turn's stop flag (task 111, DC-094): set by `Esc`/`Ctrl+C` while
    /// the turn runs. Tools that poll for long work check it between polls
    /// and return a truthful stopped result instead of running to the end.
    /// `None` outside the agent loop.
    pub stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The id of the tool call this context serves (task 111), so events
    /// the tool emits can be paired with the `ToolStarted`/`ToolFinished`
    /// the loop emits around it. `None` outside the agent loop.
    pub call_id: Option<String>,
    /// The human lane's lease (task 110, DC-095): set while a shell command
    /// the *user* typed in the lane is running. `run_command` waits while it
    /// is set — bounded — so the agent's command cannot race the user's on
    /// the same working tree, index or ports. It never covers the agent's
    /// own commands (card 111's cancel is untouched). `None` outside the
    /// agent loop.
    pub human_busy: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// AUTO (task 109, DC-096): the turn is running under
    /// [`crate::agent::ApprovalPolicy::AutoApprove`], so a command that
    /// reaches a tool went through no gate at all. The journal records such
    /// a line's origin as `go` so the session can be audited afterwards.
    /// `false` everywhere else (the confirm policies, standalone dispatches,
    /// tests).
    pub auto_run: bool,
}

impl<'a> std::fmt::Debug for ToolContext<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolContext")
            .field("session_id", &self.session_id)
            .field("config", &self.config)
            .field("read_only", &self.read_only)
            .field("cwd", &self.cwd)
            .field("extra", &self.extra)
            .field("on_event", &self.on_event.is_some())
            .field("stop", &self.stop.is_some())
            .field("call_id", &self.call_id)
            .field("human_busy", &self.human_busy.is_some())
            .field("auto_run", &self.auto_run)
            .finish()
    }
}

impl<'a> Clone for ToolContext<'a> {
    fn clone(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            config: self.config.clone(),
            read_only: self.read_only,
            cwd: self.cwd.clone(),
            extra: self.extra.clone(),
            on_event: self.on_event,
            stop: self.stop.clone(),
            call_id: self.call_id.clone(),
            human_busy: self.human_busy.clone(),
            auto_run: self.auto_run,
        }
    }
}

impl<'a> ToolContext<'a> {
    /// A context for `session_id` with the given config snapshot and
    /// read-only mode off.
    #[must_use]
    pub fn new(session_id: impl Into<String>, config: Config) -> Self {
        Self {
            session_id: session_id.into(),
            config,
            read_only: false,
            cwd: None,
            extra: HashMap::new(),
            on_event: None,
            stop: None,
            call_id: None,
            human_busy: None,
            auto_run: false,
        }
    }
}

/// The outcome of a tool execution, ready to be fed back to the model as a
/// tool-result message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    /// Whether the tool succeeded. A `false` result is *data* for the model
    /// (it can retry or adapt), not a process failure.
    pub ok: bool,
    /// The text the model sees.
    pub output: String,
}

impl ToolResult {
    /// A successful result.
    #[must_use]
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            ok: true,
            output: output.into(),
        }
    }

    /// A failed result (still fed to the model, which can react to it).
    #[must_use]
    pub fn fail(output: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: output.into(),
        }
    }
}

/// The set of tools available to the agent, in registration order.
#[derive(Default)]
pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
}

impl ToolRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a tool.
    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    /// The number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether no tools are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The `(name, description)` of every registered tool, in registration
    /// order — the honest tool list the system prompt is built from
    /// (task 026).
    #[must_use]
    pub fn list(&self) -> Vec<(String, String)> {
        self.tools
            .iter()
            .map(|tool| (tool.name().to_owned(), tool.description().to_owned()))
            .collect()
    }

    /// Build the `tools[]` array for the LLM request.
    #[must_use]
    pub fn build_tools_spec(&self) -> Vec<ToolSpec> {
        self.tools
            .iter()
            .map(|tool| ToolSpec::function(tool.name(), tool.description(), tool.parameters()))
            .collect()
    }

    /// Dispatch a tool call by name. An unknown name is not an `Err` — it
    /// yields a failed [`ToolResult`] the agent loop can feed back to the
    /// model so it can correct itself.
    pub fn dispatch(
        &mut self,
        name: &str,
        args: &Value,
        ctx: &ToolContext<'_>,
    ) -> Result<ToolResult, AppError> {
        match self.tools.iter_mut().find(|tool| tool.name() == name) {
            Some(tool) => tool.execute(args, ctx),
            None => Ok(ToolResult::fail(format!(
                "unknown tool '{name}' — available tools: {}",
                self.tool_names().join(", ")
            ))),
        }
    }

    fn tool_names(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect()
    }
}

/// Register the default tool set for a config: the Open Terminal tools when
/// the sidecar is available and the tool is enabled, `web_search` when a
/// SearXNG endpoint is configured and enabled. `spawn_subagent` is left to
/// the caller (it needs the agent loop's runner, which arrives in a later
/// chunk).
#[must_use]
pub fn build_default_registry(cfg: &Config, sidecar: Option<&SidecarInfo>) -> ToolRegistry {
    let mut registry = ToolRegistry::new();

    if cfg.tools.open_terminal.enabled {
        if let Some(info) = sidecar {
            let base_url = format!("http://127.0.0.1:{}", info.port);
            let client = || {
                Box::new(OpenTerminalClient::new(
                    base_url.clone(),
                    info.api_key.clone(),
                )) as Box<dyn open_terminal::OpenTerminalApi>
            };
            registry.register(Box::new(open_terminal::RunCommandTool::new(client())));
            registry.register(Box::new(open_terminal::KillCommandTool::new(client())));
            registry.register(Box::new(open_terminal::SendInputTool::new(client())));
            registry.register(Box::new(open_terminal::ListCommandsTool::new(client())));
            registry.register(Box::new(open_terminal::ReadFileTool::new(client())));
            registry.register(Box::new(open_terminal::WriteFileTool::new(client())));
            registry.register(Box::new(open_terminal::ListDirTool::new(client())));
            registry.register(Box::new(open_terminal::SearchTool::new(client())));
        }
    }

    // Page fetching (task 050): the managed trafilatura environment, or an
    // external crawl4ai server when one is configured (which also renders
    // JavaScript).
    if cfg.tools.fetch.enabled {
        let fetch_cfg = &cfg.tools.fetch;
        let external = fetch_cfg
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty());
        match (external, fetch_cfg.managed) {
            (Some(base_url), _) => registry.register(Box::new(fetch_url::FetchUrlTool::new(
                fetch_url::Backend::Crawl4ai {
                    base_url: base_url.trim_end_matches('/').to_owned(),
                    api_key: fetch_cfg.api_key.clone(),
                },
            ))),
            (None, true) => {
                if let Some(paths) = crate::sidecar::fetch::FetchPaths::default_dirs() {
                    registry.register(Box::new(fetch_url::FetchUrlTool::new(
                        fetch_url::Backend::Managed(paths),
                    )));
                }
            }
            // Enabled with neither backend: nothing to register. The setup
            // screens never write that combination.
            (None, false) => {}
        }
    }

    if cfg.tools.searxng.enabled {
        if let Some(base_url) = &cfg.tools.searxng.base_url {
            registry.register(Box::new(WebSearchTool::new(base_url)));
        }
    }

    // The undo tool works on the process-wide journal (DC-024): it is
    // registered whenever journaling is enabled — it is a no-op data
    // source when the journal is empty, and its `restore` op is a
    // mutating action the agent loop gates with the approval prompt.
    if cfg.tools.journal.enabled {
        registry.register(Box::new(undo::UndoTool));
    }

    // AI notes (task 054, DC-049): durable facts the model writes and reads
    // back. Local state in `<config>/notes.jsonl`, no sidecar — the store is
    // loaded per call, so building the registry does no I/O.
    if cfg.tools.notes.enabled {
        registry.register(Box::new(notes::RememberTool));
        registry.register(Box::new(notes::RecallTool));
        registry.register(Box::new(notes::ForgetTool));
    }

    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::OPEN_TERMINAL_PIN;

    /// A fake tool for registry tests.
    struct FakeTool {
        name: String,
        result: ToolResult,
    }

    impl Tool for FakeTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "a fake tool"
        }
        fn parameters(&self) -> Value {
            serde_json::json!({"type": "object", "properties": {}})
        }
        fn execute(&mut self, _args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
            Ok(self.result.clone())
        }
    }

    fn fake(name: &str) -> Box<dyn Tool> {
        Box::new(FakeTool {
            name: name.to_owned(),
            result: ToolResult::ok(format!("{name} ran")),
        })
    }

    #[test]
    fn tool_result_constructors() {
        assert_eq!(
            ToolResult::ok("good"),
            ToolResult {
                ok: true,
                output: "good".to_owned()
            }
        );
        assert_eq!(
            ToolResult::fail("bad"),
            ToolResult {
                ok: false,
                output: "bad".to_owned()
            }
        );
    }

    #[test]
    fn registry_builds_tools_spec_in_order() {
        let mut registry = ToolRegistry::new();
        registry.register(fake("alpha"));
        registry.register(fake("beta"));

        let specs = registry.build_tools_spec();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].function.name, "alpha");
        assert_eq!(specs[1].function.name, "beta");
        assert_eq!(specs[0].kind, "function");
        assert_eq!(specs[0].function.description, "a fake tool");
    }

    #[test]
    fn registry_dispatches_known_tool() {
        let mut registry = ToolRegistry::new();
        registry.register(fake("alpha"));
        let ctx = ToolContext::new("conv-1", Config::default());

        let result = registry
            .dispatch("alpha", &serde_json::json!({}), &ctx)
            .expect("dispatch");
        assert!(result.ok);
        assert_eq!(result.output, "alpha ran");
    }

    #[test]
    fn registry_dispatch_unknown_tool_yields_failed_result() {
        let mut registry = ToolRegistry::new();
        registry.register(fake("alpha"));
        let ctx = ToolContext::new("conv-1", Config::default());

        let result = registry
            .dispatch("nope", &serde_json::json!({}), &ctx)
            .expect("unknown tool is data, not an error");
        assert!(!result.ok);
        assert!(result.output.contains("unknown tool 'nope'"));
        assert!(result.output.contains("alpha"));
    }

    #[test]
    fn empty_registry_dispatch_yields_failed_result() {
        let mut registry = ToolRegistry::new();
        let ctx = ToolContext::new("conv-1", Config::default());
        let result = registry
            .dispatch("anything", &serde_json::json!({}), &ctx)
            .expect("no tools");
        assert!(!result.ok);
    }

    #[test]
    fn build_default_registry_without_sidecar_registers_only_local_tools() {
        let cfg = Config::default();
        let registry = build_default_registry(&cfg, None);
        // The undo tool is local (journal-based) and the notes tools are local
        // (notes.jsonl): both register without a sidecar on the defaults.
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(names, vec!["undo", "remember", "recall", "forget"]);
    }

    #[test]
    fn build_default_registry_registers_undo_only_when_journaling_is_enabled() {
        let mut cfg = Config::default();
        cfg.tools.journal.enabled = false;
        cfg.tools.notes.enabled = false;
        let registry = build_default_registry(&cfg, None);
        assert!(registry.is_empty());
    }

    #[test]
    fn build_default_registry_registers_the_notes_tools_by_default() {
        let cfg = Config::default();
        let registry = build_default_registry(&cfg, None);
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert!(names.contains(&"remember".to_owned()));
        assert!(names.contains(&"recall".to_owned()));
        assert!(names.contains(&"forget".to_owned()));
    }

    #[test]
    fn build_default_registry_respects_the_notes_toggle() {
        let mut cfg = Config::default();
        cfg.tools.notes.enabled = false;
        let registry = build_default_registry(&cfg, None);
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(names, vec!["undo"]);
    }

    #[test]
    fn build_default_registry_with_sidecar_registers_ot_tools() {
        let cfg = Config::default();
        let info = SidecarInfo {
            pid: 1,
            port: 8123,
            api_key: "key".to_owned(),
            version: OPEN_TERMINAL_PIN.to_owned(),
        };
        let registry = build_default_registry(&cfg, Some(&info));
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(
            names,
            vec![
                "run_command",
                "kill_command",
                "send_input",
                "list_commands",
                "read_file",
                "write_file",
                "list_dir",
                "search",
                "undo",
                "remember",
                "recall",
                "forget"
            ]
        );
    }

    #[test]
    fn build_default_registry_respects_ot_toggle() {
        let mut cfg = Config::default();
        cfg.tools.open_terminal.enabled = false;
        let info = SidecarInfo {
            pid: 1,
            port: 8123,
            api_key: "key".to_owned(),
            version: OPEN_TERMINAL_PIN.to_owned(),
        };
        let registry = build_default_registry(&cfg, Some(&info));
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(names, vec!["undo", "remember", "recall", "forget"]);
    }

    #[test]
    fn build_default_registry_registers_web_search_when_enabled() {
        let mut cfg = Config::default();
        cfg.tools.searxng.enabled = true;
        let registry = build_default_registry(&cfg, None);
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(
            names,
            vec!["web_search", "undo", "remember", "recall", "forget"]
        );
    }

    #[test]
    fn build_default_registry_web_search_needs_a_base_url() {
        let mut cfg = Config::default();
        cfg.tools.searxng.enabled = true;
        cfg.tools.searxng.base_url = None;
        let registry = build_default_registry(&cfg, None);
        let names: Vec<String> = registry
            .build_tools_spec()
            .iter()
            .map(|s| s.function.name.clone())
            .collect();
        assert_eq!(names, vec!["undo", "remember", "recall", "forget"]);
    }
}
