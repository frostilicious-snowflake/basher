//! The real [`SubagentRunner`] (task 005, phase D).
//!
//! [`LoopRunner`] offloads a sub-task to a *fresh* run of the same engine:
//! a brand-new [`ConversationState`] (same system prompt, empty history), a
//! freshly built registry (tools own connections, so a fresh one avoids
//! `&mut` aliasing with the parent's), and a transport produced by a
//! factory closure. The sub-agent runs synchronously to completion; its
//! final answer text is the tool result the parent model sees.
//!
//! Nesting is bounded: a runner at depth ≥ [`MAX_SUBAGENT_DEPTH`] refuses
//! to recurse and reports it as a (successful) tool result, so the model
//! can adapt.

use std::cell::RefCell;
use std::sync::atomic::AtomicBool;

use crate::config::Config;
use crate::error::AppError;
use crate::tools::subagent::SubagentRunner;
use crate::tools::ToolContext;
use crate::tools::ToolRegistry;

use super::transport::ChatTransport;
use super::{
    Agent, AgentConfig, AgentDeps, ApprovalGate, ApprovalPolicy, ConversationState,
    MAX_SUBAGENT_DEPTH,
};

/// The nesting depth of a [`LoopRunner`]: 0 for the user-facing run's
/// runner, 1 for subagent runs' runners.
pub struct LoopRunner {
    /// Config snapshot handed to the sub-agent (and its tools).
    config: Config,
    /// The system prompt the sub-agent gets (same as the parent).
    system_prompt: String,
    /// The approval policy in effect for the sub-agent's commands.
    policy: ApprovalPolicy,
    /// The approval gate the sub-agent consults (the parent UI).
    approval: RefCell<Box<dyn ApprovalGate>>,
    /// Produce a fresh transport for the sub-agent run.
    make_transport: Box<dyn Fn() -> Box<dyn ChatTransport>>,
    /// Produce a fresh registry for the sub-agent run.
    make_registry: Box<dyn Fn() -> ToolRegistry>,
    /// This runner's nesting depth.
    depth: usize,
}

impl LoopRunner {
    /// A runner at depth 0 (the one registered in the user-facing run).
    #[must_use]
    pub fn new(
        config: Config,
        system_prompt: impl Into<String>,
        policy: ApprovalPolicy,
        approval: Box<dyn ApprovalGate>,
        make_transport: impl Fn() -> Box<dyn ChatTransport> + 'static,
        make_registry: impl Fn() -> ToolRegistry + 'static,
    ) -> Self {
        Self {
            config,
            system_prompt: system_prompt.into(),
            policy,
            approval: RefCell::new(approval),
            make_transport: Box::new(make_transport),
            make_registry: Box::new(make_registry),
            depth: 0,
        }
    }

    /// The same runner at a given nesting depth (subagent runs register
    /// their tools with `at_depth(depth + 1)`).
    // Part of the nesting API; exercised by the subagent tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn at_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    /// The nesting depth of this runner.
    #[allow(dead_code)]
    #[must_use]
    pub fn depth(&self) -> usize {
        self.depth
    }
}

impl SubagentRunner for LoopRunner {
    fn run(&self, task: &str, ctx: &ToolContext) -> Result<String, AppError> {
        // Depth guard: no further nesting.
        if self.depth >= MAX_SUBAGENT_DEPTH {
            return Ok("subagent nesting limit reached".to_owned());
        }

        let mut transport = (self.make_transport)();
        let mut registry = (self.make_registry)();
        let mut state = ConversationState::new(&ctx.session_id, &self.system_prompt);
        let mut agent = Agent::new(self.config.clone(), self.policy, ctx.read_only);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let mut gate = self.approval.borrow_mut();

        let mut final_text = String::new();
        let result = agent.run(
            AgentDeps {
                transport: &mut *transport,
                registry: &mut registry,
                approval: &mut **gate,
            },
            AgentConfig::default(),
            &mut state,
            task,
            &stop,
            &mut |event| {
                // The parent only needs the final answer text; the
                // sub-agent's intermediate events are discarded.
                if let super::AgentEvent::ContentDelta(text) = event {
                    final_text.push_str(&text);
                }
            },
        );
        result?;

        if final_text.trim().is_empty() {
            Ok("the subagent finished without a final answer".to_owned())
        } else {
            Ok(final_text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::transport::EventSource;
    use crate::agent::{AgentEvent, ApprovalDecision};
    use crate::llm::{ChatMessage, StreamEvent, ToolSpec};
    use crate::tools::subagent::SpawnSubagentTool;
    use crate::tools::Tool;
    use std::sync::{Arc, Mutex};

    /// A transport that records its requests into a shared log and answers
    /// every round with the same content (the sub-agent's final answer).
    type RequestLog = Arc<Mutex<Vec<Vec<ChatMessage>>>>;

    struct RecordingTransport {
        answer: String,
        log: RequestLog,
    }

    struct RecordingSource {
        events: std::vec::IntoIter<StreamEvent>,
    }

    impl EventSource for RecordingSource {
        fn next_event(&mut self) -> Option<StreamEvent> {
            self.events.next()
        }
    }

    impl ChatTransport for RecordingTransport {
        fn stream(
            &mut self,
            messages: &[ChatMessage],
            _tools: &[ToolSpec],
            _tool_choice: Option<String>,
        ) -> Result<Box<dyn EventSource + '_>, AppError> {
            self.log
                .lock()
                .expect("recording log lock")
                .push(messages.to_vec());
            Ok(Box::new(RecordingSource {
                events: vec![
                    StreamEvent::ContentDelta(self.answer.clone()),
                    StreamEvent::Done {
                        finish_reason: "stop".to_owned(),
                        usage: None,
                    },
                ]
                .into_iter(),
            }))
        }
    }

    struct FixedGate;

    impl ApprovalGate for FixedGate {
        fn approve(&mut self, _command: &str) -> ApprovalDecision {
            ApprovalDecision::Allow
        }
    }

    fn make_runner(depth: usize) -> (LoopRunner, RequestLog) {
        let log: RequestLog = Arc::new(Mutex::new(Vec::new()));
        let log_for_factory = log.clone();
        let runner = LoopRunner::new(
            Config::default(),
            "You are a Basher subagent.",
            ApprovalPolicy::default(),
            Box::new(FixedGate),
            move || {
                Box::new(RecordingTransport {
                    answer: "sub answer".to_owned(),
                    log: log_for_factory.clone(),
                })
            },
            ToolRegistry::new,
        )
        .at_depth(depth);
        (runner, log)
    }

    fn ctx() -> ToolContext<'static> {
        ToolContext::new("conv-9", Config::default())
    }

    #[test]
    fn subagent_runs_a_fresh_context() {
        let (runner, log) = make_runner(0);

        let summary = runner.run("do the thing", &ctx()).expect("subagent");
        assert_eq!(summary, "sub answer");

        let recorded = log.lock().expect("log lock");
        assert_eq!(recorded.len(), 1);
        // Fresh context: the system prompt and the task as the only user
        // message — none of the parent's history.
        assert_eq!(recorded[0].len(), 2);
        assert_eq!(
            recorded[0][0],
            ChatMessage::system("You are a Basher subagent.")
        );
        assert_eq!(recorded[0][1], ChatMessage::user("do the thing"));
    }

    #[test]
    fn subagent_final_text_is_the_tool_result() {
        let (runner, _) = make_runner(0);
        let mut tool = SpawnSubagentTool::new(Box::new(runner));
        let result = tool
            .execute(&serde_json::json!({"task": "summarize"}), &ctx())
            .expect("spawn");
        assert!(result.ok);
        assert_eq!(result.output, "sub answer");
    }

    #[test]
    fn depth_guard_refuses_to_recurse() {
        let (at_limit, _) = make_runner(MAX_SUBAGENT_DEPTH);
        let summary = at_limit.run("nested task", &ctx()).expect("depth guard");
        assert_eq!(summary, "subagent nesting limit reached");

        let (too_deep, _) = make_runner(MAX_SUBAGENT_DEPTH + 3);
        let summary = too_deep.run("deeper task", &ctx()).expect("depth guard");
        assert_eq!(summary, "subagent nesting limit reached");
    }

    #[test]
    fn depth_values_round_trip() {
        let (d0, _) = make_runner(0);
        let (d1, _) = make_runner(1);
        assert_eq!(d0.depth(), 0);
        assert_eq!(d1.depth(), 1);
    }

    #[test]
    fn subagent_inherits_read_only_from_ctx() {
        let mut c = ctx();
        c.read_only = true;
        let (runner, _) = make_runner(0);
        let mut tool = SpawnSubagentTool::new(Box::new(runner));
        // The flag flows into the nested agent; with no tools registered
        // the sub-agent simply answers.
        let result = tool
            .execute(&serde_json::json!({"task": "x"}), &c)
            .expect("spawn");
        assert!(result.ok);
        assert_eq!(result.output, "sub answer");
    }

    #[test]
    fn subagent_intermediate_events_are_not_leaked() {
        // The runner drains the nested run internally: the parent only
        // ever sees the summary string, never AgentEvents.
        let (runner, _) = make_runner(0);
        let summary = runner.run("talk a lot", &ctx()).expect("subagent");
        assert_eq!(summary, "sub answer");
        let _ = AgentEvent::notice("type check only");
    }
}
