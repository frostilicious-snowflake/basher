//! `spawn_subagent` — offload a self-contained sub-task to a fresh-context
//! run of the same model + tools (DC-005, DC-015).
//!
//! The tool holds a [`SubagentRunner`] trait object. The real runner arrives
//! with the agent loop (a later chunk); [`NoopRunner`] stands in until then,
//! and the registry wiring is left to the caller for the same reason.

use serde_json::Value;

use crate::error::AppError;
use crate::tools::{Tool, ToolContext, ToolResult};

/// The tool's description, as a constant so the system prompt can list the
/// tool without constructing a runner (task 026).
pub const DESCRIPTION: &str = "Offload a self-contained sub-task to a fresh-context run of the \
         same model and tools (it cannot see this conversation). Returns a \
         summary of the result. Use it for work that would flood this \
         conversation's context, e.g. \"summarize this codebase\".";

/// Runs a sub-task in a fresh context and returns its summary.
pub trait SubagentRunner {
    /// Run `task` and return a text summary of the outcome.
    fn run(&self, task: &str, ctx: &ToolContext<'_>) -> Result<String, AppError>;
}

/// Placeholder runner until the agent loop provides the real one.
#[derive(Debug, Default)]
pub struct NoopRunner;

impl SubagentRunner for NoopRunner {
    fn run(&self, _task: &str, _ctx: &ToolContext<'_>) -> Result<String, AppError> {
        Ok("subagent execution is not wired up yet".to_owned())
    }
}

/// The `spawn_subagent` tool.
pub struct SpawnSubagentTool {
    runner: Box<dyn SubagentRunner>,
}

impl SpawnSubagentTool {
    /// Wrap a runner as a tool.
    #[must_use]
    pub fn new(runner: Box<dyn SubagentRunner>) -> Self {
        Self { runner }
    }
}

impl Tool for SpawnSubagentTool {
    fn name(&self) -> &str {
        "spawn_subagent"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "task": {
                    "type": "string",
                    "description": "A complete, self-contained description of the sub-task."
                }
            },
            "required": ["task"]
        })
    }
    fn execute(&mut self, args: &Value, ctx: &ToolContext<'_>) -> Result<ToolResult, AppError> {
        let Some(task) = args.get("task").and_then(Value::as_str) else {
            return Ok(ToolResult::fail("missing required argument 'task'"));
        };
        if task.trim().is_empty() {
            return Ok(ToolResult::fail("argument 'task' must not be empty"));
        }
        match self.runner.run(task, ctx) {
            Ok(summary) => Ok(ToolResult::ok(summary)),
            Err(err) => Ok(ToolResult::fail(format!("subagent run failed: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    struct EchoRunner;

    impl SubagentRunner for EchoRunner {
        fn run(&self, task: &str, _ctx: &ToolContext<'_>) -> Result<String, AppError> {
            Ok(format!("did: {task}"))
        }
    }

    struct FailingRunner;

    impl SubagentRunner for FailingRunner {
        fn run(&self, _task: &str, _ctx: &ToolContext<'_>) -> Result<String, AppError> {
            Err(AppError::Tool("runner exploded".to_owned()))
        }
    }

    fn ctx() -> ToolContext<'static> {
        ToolContext::new("conv-1", Config::default())
    }

    #[test]
    fn spawn_subagent_delegates_to_the_runner() {
        let mut tool = SpawnSubagentTool::new(Box::new(EchoRunner));
        let result = tool
            .execute(&serde_json::json!({ "task": "count the files" }), &ctx())
            .expect("spawn");
        assert!(result.ok);
        assert_eq!(result.output, "did: count the files");
    }

    #[test]
    fn spawn_subagent_requires_task() {
        let mut tool = SpawnSubagentTool::new(Box::new(EchoRunner));
        let result = tool
            .execute(&Value::Object(Default::default()), &ctx())
            .expect("spawn");
        assert!(!result.ok);
        assert!(result.output.contains("task"));
    }

    #[test]
    fn spawn_subagent_surfaces_runner_failures_as_failed_results() {
        let mut tool = SpawnSubagentTool::new(Box::new(FailingRunner));
        let result = tool
            .execute(&serde_json::json!({ "task": "x" }), &ctx())
            .expect("spawn");
        assert!(!result.ok);
        assert!(result.output.contains("runner exploded"));
    }

    #[test]
    fn noop_runner_reports_not_wired() {
        let mut tool = SpawnSubagentTool::new(Box::new(NoopRunner));
        let result = tool
            .execute(&serde_json::json!({ "task": "x" }), &ctx())
            .expect("spawn");
        assert!(result.ok);
        assert!(result.output.contains("not wired up"));
    }
}
