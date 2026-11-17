//! `basher` (task 084): the model's only lever on Basher's own surface.
//!
//! Every other tool in the registry acts on the machine (the Open Terminal
//! sidecar, SearXNG, the journal, the notes store); this one asks the *app*
//! to do something: quit, open the settings panel, open the command list. The
//! request travels as [`AgentEvent::AppActionRequested`] on the same channel
//! every other agent event uses, and the UI applies it once the turn has
//! finished — see [`crate::agent::AgentEvent::AppActionRequested`] for why
//! it is never applied mid-turn.
//!
//! The tool never quits anything by itself: a `quit` request only raises the
//! app's `quit Basher? [y/N]` gate, so an instruction the model read somewhere
//! (a web page, a file) still cannot close the terminal without the user.

use std::sync::mpsc::Sender;

use serde_json::{json, Value};

use crate::agent::{AgentEvent, AppAction};
use crate::error::AppError;
use crate::tools::{Tool, ToolContext, ToolResult};

/// The one-paragraph description the model sees (and the honest tool list in
/// the system prompt).
pub const DESCRIPTION: &str = "Control Basher itself (not the machine): 'quit' \
     asks the user to confirm and then closes the terminal, 'settings' opens \
     the settings panel, 'commands' opens the command list. Use it when the \
     user asks you to do one of those things; it is applied after your answer \
     is finished.";

/// The tool that asks the app for a UI action.
pub struct BasherTool {
    /// The agent thread's event sender — the app's side hears the request on
    /// the same channel as every other agent event.
    notify: Sender<AgentEvent>,
}

impl BasherTool {
    /// A tool that sends its requests on `notify`.
    #[must_use]
    pub fn new(notify: Sender<AgentEvent>) -> Self {
        Self { notify }
    }
}

/// Map the model's `action` string onto an [`AppAction`].
fn parse_action(action: Option<&str>) -> Option<AppAction> {
    match action.map(str::trim) {
        Some("quit") | Some("exit") => Some(AppAction::Quit),
        Some("settings") => Some(AppAction::Settings),
        Some("commands") | Some("command_list") | Some("palette") => Some(AppAction::Commands),
        _ => None,
    }
}

/// What the model is told after each request. The wording states what has and
/// has not happened yet — the action is applied when the turn ends.
fn outcome(action: AppAction) -> &'static str {
    match action {
        AppAction::Quit => {
            "asked Basher to quit — the confirmation (\"quit Basher? [y/N]\") is shown \
             when this turn ends; quitting happens only if the user answers yes"
        }
        AppAction::Settings => "asked Basher to open the settings panel when this turn ends",
        AppAction::Commands => "asked Basher to open the command list when this turn ends",
    }
}

impl Tool for BasherTool {
    fn name(&self) -> &str {
        "basher"
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["quit", "settings", "commands"],
                    "description": "quit = close Basher (the user confirms), \
                                    settings = open the settings panel, \
                                    commands = open the command list"
                }
            },
            "required": ["action"]
        })
    }

    fn execute(&mut self, args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
        // A missing or unknown action is data for the model, not an error: it
        // gets the same treatment as an unknown tool name and can correct
        // itself within the same turn.
        let Some(action) = parse_action(args.get("action").and_then(Value::as_str)) else {
            return Ok(ToolResult::fail(format!(
                "unknown action {:?} — available actions: quit, settings, commands",
                args.get("action").and_then(Value::as_str).unwrap_or("")
            )));
        };
        // The send can only fail when the UI is gone (the turn is being torn
        // down): then there is no app left to control, and the model is told
        // so instead of pretending it worked.
        if self
            .notify
            .send(AgentEvent::AppActionRequested { action })
            .is_err()
        {
            return Ok(ToolResult::fail(
                "Basher's UI is gone; the request could not be delivered",
            ));
        }
        Ok(ToolResult::ok(outcome(action)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn ctx() -> ToolContext<'static> {
        ToolContext::new("conv-1", Config::default())
    }

    #[test]
    fn the_tool_is_named_and_described() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let tool = BasherTool::new(tx);
        assert_eq!(tool.name(), "basher");
        assert!(tool.description().contains("Control Basher itself"));
        assert!(tool.description().contains("confirm"));
        let params = tool.parameters();
        assert_eq!(params["required"][0], "action");
        assert_eq!(params["properties"]["action"]["enum"][0], "quit");
    }

    #[test]
    fn each_action_sends_its_request() {
        for (arg, expected) in [
            ("quit", AppAction::Quit),
            ("exit", AppAction::Quit),
            ("settings", AppAction::Settings),
            ("commands", AppAction::Commands),
            ("palette", AppAction::Commands),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut tool = BasherTool::new(tx);
            let result = tool
                .execute(&json!({ "action": arg }), &ctx())
                .expect("execute");
            assert!(result.ok, "{arg} must succeed");
            assert_eq!(
                rx.try_recv().expect("one event"),
                AgentEvent::AppActionRequested { action: expected },
            );
            assert_eq!(
                rx.try_recv().is_err(),
                true,
                "{arg} sends exactly one event"
            );
        }
    }

    #[test]
    fn the_quit_result_tells_the_model_it_still_needs_the_user() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut tool = BasherTool::new(tx);
        let result = tool
            .execute(&json!({ "action": "quit" }), &ctx())
            .expect("execute");
        assert!(result.ok);
        assert!(result.output.contains("[y/N]"));
        assert!(result.output.contains("only if the user answers yes"));
    }

    #[test]
    fn an_unknown_action_is_data_and_sends_nothing() {
        for args in [
            json!({}),
            json!({ "action": "" }),
            json!({ "action": "reboot" }),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut tool = BasherTool::new(tx);
            let result = tool.execute(&args, &ctx()).expect("execute");
            assert!(!result.ok, "{args} must fail");
            assert!(result
                .output
                .contains("available actions: quit, settings, commands"));
            assert!(rx.try_recv().is_err(), "{args} must send nothing");
        }
    }

    #[test]
    fn a_dead_ui_is_reported_not_pretended() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);
        let mut tool = BasherTool::new(tx);
        let result = tool
            .execute(&json!({ "action": "quit" }), &ctx())
            .expect("execute");
        assert!(!result.ok);
        assert!(result.output.contains("UI is gone"));
    }
}
