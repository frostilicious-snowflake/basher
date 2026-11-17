//! `load_skill` — fetch a skill recipe by name (DC-023, task 012).
//!
//! A skill is an AI-available recipe: the compact index (name +
//! description) lives in the system prompt, and this tool returns the
//! recipe's full prompt text plus its expected tool allowlist when the
//! model decides one applies.
//!
//! v1 semantics — the allowlist is **advisory, not enforced**: the
//! conversation's tool set is fixed at registry build, so a skill can
//! never grant new tools mid-turn. The tool surfaces the allowlist as
//! information and tells the model to say so when a recipe expects a
//! tool that is missing.

use serde_json::Value;

use crate::error::AppError;
use crate::skills::Skill;
use crate::tools::{Tool, ToolContext, ToolResult};

/// The `load_skill` tool over a snapshot of the loaded skills.
#[derive(Debug, Clone)]
pub struct LoadSkillTool {
    skills: Vec<Skill>,
}

impl LoadSkillTool {
    /// A tool over the given skill snapshot (re-read every turn — see
    /// `crate::skills::load_current`).
    #[must_use]
    pub fn new(skills: Vec<Skill>) -> Self {
        Self { skills }
    }
}

impl Tool for LoadSkillTool {
    fn name(&self) -> &str {
        "load_skill"
    }
    fn description(&self) -> &str {
        "Load a skill recipe by name. The names are listed in the Skills \
         section of your instructions, together with the directory those \
         recipes live in — they are plain TOML files (`name`, `description`, \
         `prompt`, `tools`), re-read every turn, so a new file written there \
         (by the user, or by you with write_file) shows up in the list on the \
         next turn. This tool returns the recipe's full prompt text and the \
         tool allowlist it expects. The allowlist is advisory: your tool set is \
         fixed for this conversation, so if the recipe expects tools you do not \
         have, say so instead of guessing."
    }
    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The skill name from the Skills index."
                }
            },
            "required": ["name"]
        })
    }
    fn execute(&mut self, args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
        let Some(name) = args.get("name").and_then(Value::as_str) else {
            return Ok(ToolResult::fail("missing required argument 'name'"));
        };
        let name = name.trim();
        if name.is_empty() {
            return Ok(ToolResult::fail("argument 'name' must not be empty"));
        }
        match self.skills.iter().find(|skill| skill.name == name) {
            Some(skill) => Ok(ToolResult::ok(format!(
                "Skill '{}'\nExpected tools (advisory — say so if any are \
                 missing): {}\n\n{}",
                skill.name,
                skill.tools.join(", "),
                skill.prompt
            ))),
            None => Ok(ToolResult::fail(format!(
                "unknown skill '{}' — available skills: {}",
                name,
                self.skills
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, prompt: &str) -> Skill {
        Skill {
            name: name.to_owned(),
            description: format!("the {name} skill"),
            prompt: prompt.to_owned(),
            tools: vec!["read_file".to_owned(), "list_dir".to_owned()],
        }
    }

    fn ctx() -> ToolContext<'static> {
        ToolContext::new("conv-test", crate::config::Config::default())
    }

    /// Task 092 (DC-079): the description must say the recipes are editable
    /// files in a directory — the report was an assistant answering "skills
    /// are a fixed built-in list".
    #[test]
    fn the_description_names_the_editable_file_mechanism() {
        let tool = LoadSkillTool::new(vec![skill("commit", "x")]);
        let description = tool.description();
        for needle in [
            "plain TOML files",
            "directory",
            "write_file",
            "re-read every turn",
        ] {
            assert!(
                description.contains(needle),
                "missing {needle:?}: {description}"
            );
        }
    }

    #[test]
    fn returns_the_prompt_text_and_the_allowlist() {
        let mut tool = LoadSkillTool::new(vec![skill("commit", "Write the message.")]);
        let result = tool
            .execute(&serde_json::json!({"name": "commit"}), &ctx())
            .expect("no I/O failure");
        assert!(result.ok);
        assert!(result.output.contains("Write the message."));
        assert!(result.output.contains("read_file, list_dir"));
        assert!(result.output.contains("advisory"));
    }

    #[test]
    fn unknown_name_is_a_failed_result_naming_the_available_skills() {
        let mut tool = LoadSkillTool::new(vec![skill("commit", "one"), skill("explain", "two")]);
        let result = tool
            .execute(&serde_json::json!({"name": "nope"}), &ctx())
            .expect("no I/O failure");
        assert!(!result.ok);
        assert!(result.output.contains("unknown skill 'nope'"));
        assert!(result.output.contains("commit"));
        assert!(result.output.contains("explain"));
    }

    #[test]
    fn missing_or_empty_name_fails_cleanly() {
        let mut tool = LoadSkillTool::new(vec![skill("commit", "one")]);
        let result = tool.execute(&serde_json::json!({}), &ctx()).expect("ok");
        assert!(!result.ok);
        assert!(result.output.contains("'name'"));
        let result = tool
            .execute(&serde_json::json!({"name": "  "}), &ctx())
            .expect("ok");
        assert!(!result.ok);
    }

    #[test]
    fn empty_skill_set_reports_no_available_skills() {
        let mut tool = LoadSkillTool::new(vec![]);
        let result = tool
            .execute(&serde_json::json!({"name": "commit"}), &ctx())
            .expect("ok");
        assert!(!result.ok);
        assert!(result.output.contains("unknown skill 'commit'"));
    }
}
