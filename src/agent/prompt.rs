//! The agent system prompt (task 005, phase F).
//!
//! [`system_prompt`] is pure and static with respect to its input: it
//! describes the tools and the working agreement to the model. What is
//! actually *enforced* (read-only mode, approval of risky commands) is
//! decided at runtime by the agent loop and the tools — the prompt only
//! tells the model to expect it.

use crate::config::Config;

/// The system prompt injected as the first message of every round.
#[must_use]
pub fn system_prompt(cfg: &Config) -> String {
    format!(
        r#"You are Basher's AI, living inside a terminal. You can inspect and act on the
user's real machine through tools.

Tools:
- run_command: run shell commands. Prefer it for shell work.
- read_file / write_file / list_dir / search: inspect and edit files.
- web_search: search the web (when configured).
- spawn_subagent: offload a self-contained sub-task.

How to work:
- Read a file before editing it.
- Be concise: short answers, a few sentences.
- Show the command you ran; explain failures in one line.
- Prefer small, checkable steps over big blind ones.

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

    #[test]
    fn prompt_is_non_empty() {
        assert!(!system_prompt(&config()).trim().is_empty());
    }

    #[test]
    fn prompt_mentions_the_tools() {
        let prompt = system_prompt(&config());
        assert!(prompt.contains("run_command"));
        assert!(prompt.contains("read_file"));
        assert!(prompt.contains("spawn_subagent"));
    }

    #[test]
    fn prompt_mentions_read_only_mode() {
        assert!(system_prompt(&config()).contains("read-only"));
    }

    #[test]
    fn prompt_is_pure_and_stable() {
        let a = system_prompt(&config());
        let b = system_prompt(&config());
        assert_eq!(a, b);
        // The prompt is static apart from the model name: a different model
        // changes only that.
        let mut other = config();
        other.llm.model = "other-model".to_owned();
        other.llm.mode = LlmMode::Disabled;
        assert!(system_prompt(&other).contains("other-model"));
        assert!(!system_prompt(&other).contains("test-model"));
    }
}
