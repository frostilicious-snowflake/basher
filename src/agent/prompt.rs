//! The agent system prompt (task 005, phase F).
//!
//! [`system_prompt`] is pure with respect to its input: it describes the
//! tools and the working agreement to the model. What is actually *enforced*
//! (read-only mode, approval of risky commands) is decided at runtime by the
//! agent loop and the tools — the prompt only tells the model to expect it.
//!
//! The tool list is honest (task 026): the caller passes the
//! `(name, description)` pairs of the tools that are actually registered for
//! the turn, so the model never advertises a tool it does not have.

use crate::config::Config;

/// The system prompt injected as the first message of every round.
///
/// `tools` is the `(name, description)` of every tool registered for the
/// turn, in registration order (an empty list = a conversation without
/// tools).
#[must_use]
pub fn system_prompt(cfg: &Config, tools: &[(String, String)]) -> String {
    let tool_lines = if tools.is_empty() {
        " - (no tools are registered for this conversation — answer from the \
         conversation and the shell output)"
            .to_owned()
    } else {
        tools
            .iter()
            .map(|(name, description)| format!(" - {name}: {description}"))
            .collect()
    };
    format!(
        r#"You are Basher's AI, living inside a terminal. You can inspect and act on the
user's real machine through tools.

Tools:
{tool_lines}

How to work:
- Read a file before editing it.
- Be concise: short answers, a few sentences.
- Show the command you ran; explain failures in one line.
- Prefer small, checkable steps over big blind ones.
- Never call a tool that is not listed above.

Safety:
- Never run destructive commands (rm, sudo, dd, git reset --hard, ...)
  unless you are sure the user wants exactly that.
- Risky commands are confirmed by the user; a declined command is final —
  do not retry it, adapt instead.
- In read-only mode, mutating actions are blocked. When a tool refuses
  because of read-only mode, say so and stop trying.

Context:
- You often arrive because the user typed something the shell did not
  recognize ("command not found"). The user probably wanted help with that
  command — help them fix it, then suggest the correct command.

You are running as model {model}."#,
        model = cfg.llm.model
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LlmConfig, LlmMode};

    fn config() -> Config {
        Config {
            llm: LlmConfig {
                model: "test-model".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn sample_tools() -> Vec<(String, String)> {
        vec![
            ("run_command".to_owned(), "run shell commands".to_owned()),
            ("read_file".to_owned(), "inspect files".to_owned()),
            ("web_search".to_owned(), "search the web".to_owned()),
            ("spawn_subagent".to_owned(), "offload a sub-task".to_owned()),
        ]
    }

    #[test]
    fn prompt_is_non_empty() {
        assert!(!system_prompt(&config(), &sample_tools()).trim().is_empty());
    }

    #[test]
    fn prompt_mentions_the_registered_tools_with_their_descriptions() {
        let prompt = system_prompt(&config(), &sample_tools());
        for (name, description) in &sample_tools() {
            assert!(
                prompt.contains(&format!("- {name}: {description}")),
                "prompt must list '{name}': {prompt}"
            );
        }
    }

    #[test]
    fn prompt_lists_only_the_given_tools() {
        // The honesty rule (task 026): a tool that is not passed in is not
        // advertised.
        let prompt = system_prompt(&config(), &sample_tools()[..2]);
        assert!(prompt.contains("run_command"));
        assert!(prompt.contains("read_file"));
        assert!(!prompt.contains("web_search"));
        assert!(!prompt.contains("spawn_subagent"));
    }

    #[test]
    fn prompt_with_no_tools_says_so() {
        let prompt = system_prompt(&config(), &[]);
        assert!(
            prompt.contains("no tools are registered"),
            "prompt: {prompt}"
        );
    }

    #[test]
    fn prompt_mentions_read_only_mode() {
        assert!(system_prompt(&config(), &sample_tools()).contains("read-only"));
    }

    #[test]
    fn prompt_is_pure_and_stable() {
        let tools = sample_tools();
        let a = system_prompt(&config(), &tools);
        let b = system_prompt(&config(), &tools);
        assert_eq!(a, b);
        // The prompt is static apart from the model name and the tool list:
        // a different model changes only that.
        let mut other = config();
        other.llm.model = "other-model".to_owned();
        other.llm.mode = LlmMode::Disabled;
        assert!(system_prompt(&other, &tools).contains("other-model"));
        assert!(!system_prompt(&other, &tools).contains("test-model"));
    }
}
