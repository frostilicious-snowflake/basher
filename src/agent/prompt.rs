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
//!
//! Skills (DC-023, task 012): [`system_prompt_with_skills`] adds one
//! bounded section — the compact skill index (`name — description`
//! lines) — and only when skills exist.

use crate::config::Config;
use crate::skills::Skill;

/// The system prompt injected as the first message of every round.
///
/// `tools` is the `(name, description)` of every tool registered for the
/// turn, in registration order (an empty list = a conversation without
/// tools).
#[must_use]
pub fn system_prompt(cfg: &Config, tools: &[(String, String)]) -> String {
    system_prompt_with_skills(cfg, tools, &[])
}

/// The system prompt with the compact skill index (DC-023): one
/// `name — description` line per skill, injected **only when skills
/// exist** — an empty `skills` slice yields a prompt byte-identical to
/// [`system_prompt`].
#[must_use]
pub fn system_prompt_with_skills(
    cfg: &Config,
    tools: &[(String, String)],
    skills: &[Skill],
) -> String {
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
    let skills_block = if skills.is_empty() {
        String::new()
    } else {
        let lines = skills
            .iter()
            .map(|skill| format!(" - {} — {}", skill.name, skill.description))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "\n\nSkills (recipes for recurring tasks — call the `load_skill` tool \
             with one of these names when the task matches):\n{lines}"
        )
    };
    format!(
        r#"You are Basher's AI, living inside a terminal. You can inspect and act on the
user's real machine through tools.

Tools:
{tool_lines}{skills_block}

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

    fn sample_skills() -> Vec<crate::skills::Skill> {
        vec![
            crate::skills::Skill {
                name: "explain".to_owned(),
                description: "Explain the last output in plain language".to_owned(),
                prompt: "Explain it.".to_owned(),
                tools: vec!["read_file".to_owned()],
            },
            crate::skills::Skill {
                name: "commit".to_owned(),
                description: "Write a conventional commit message".to_owned(),
                prompt: "Write it.".to_owned(),
                tools: vec!["read_file".to_owned()],
            },
        ]
    }

    #[test]
    fn skill_index_is_injected_only_when_skills_exist() {
        let tools = sample_tools();
        let without = system_prompt(&config(), &tools);
        assert!(!without.contains("Skills ("), "no skills, no section");
        let with = system_prompt_with_skills(&config(), &tools, &sample_skills());
        assert!(with.contains("Skills (recipes for recurring tasks"));
        assert!(with.contains(" - explain — Explain the last output in plain language"));
        assert!(with.contains(" - commit — Write a conventional commit message"));
        // The rest of the prompt is untouched: the tools section and the
        // working agreement survive the insertion.
        let tool_section = &without[..without.find("How to work:").expect("anchor")];
        assert!(with.starts_with(tool_section.trim_end_matches('\n')));
        assert!(with.contains("How to work:"));
    }

    #[test]
    fn empty_skill_slice_yields_the_plain_prompt() {
        let tools = sample_tools();
        assert_eq!(
            system_prompt_with_skills(&config(), &tools, &[]),
            system_prompt(&config(), &tools)
        );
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
