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
//!
//! Notes (DC-049, task 054): [`system_prompt_with_skills_and_notes`] adds a
//! second bounded section — the notes index (at most
//! [`crate::notes::PROMPT_INDEX_LIMIT`] `#id [tags] text` lines, filtered to
//! the notes visible from the conversation's cwd) — and only when notes exist.
//! An empty note slice yields a prompt byte-identical to
//! [`system_prompt_with_skills`], which is what keeps every prompt test and
//! every prompt-cost expectation valid for a store nobody has written to.

use std::path::Path;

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
    system_prompt_with_skills_and_notes(cfg, tools, skills, &[], None)
}

/// The system prompt with the skill index **and** the notes index (DC-049,
/// task 054).
///
/// `notes` is the whole live note set (the caller does not pre-filter): the
/// index is filtered to the notes visible from `cwd` (`machine` plus this
/// exact directory) and ranked as `recall` ranks, so the two always agree.
/// An empty `notes` slice — or one with nothing visible from `cwd` — yields a
/// prompt byte-identical to [`system_prompt_with_skills`].
#[must_use]
pub fn system_prompt_with_skills_and_notes(
    cfg: &Config,
    tools: &[(String, String)],
    skills: &[Skill],
    notes: &[crate::notes::Note],
    cwd: Option<&Path>,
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
        // The mechanism is spelled out (task 092, DC-079): the model must know
        // that these are *its own* editable files, where they live and what
        // they look like — otherwise it answers "skills are a fixed list"
        // instead of writing one.
        let dir = crate::skills::skills_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "the skills directory".to_owned());
        format!(
            "\n\nSkills (recipes for recurring tasks — plain TOML files, one per \
             skill, with `name`, `description`, `prompt` and `tools`, in {dir}). \
             These come from the files in that directory, re-read every turn, so \
             the set is not fixed: anything added there (by the user, or by you \
             with write_file) appears in this list on the next turn. Call the \
             `load_skill` tool with one of the names below when the task \
             matches:\n{lines}"
        )
    };
    let notes_block = {
        let cwd = cwd.and_then(Path::to_str);
        let lines = crate::notes::prompt_index_lines(notes, cwd);
        if lines.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nNotes you saved about this machine/project (full text: the \
                 recall tool; add one: remember):\n{}",
                lines.join("\n")
            )
        }
    };
    format!(
        r#"You are Basher's AI, living inside a terminal. You can inspect and act on the
user's real machine through tools.

Tools:
{tool_lines}{skills_block}{notes_block}

How to work:
- Read a file before editing it.
- Be concise: short answers, a few sentences.
- Show the command you ran; explain failures in one line.
- Prefer small, checkable steps over big blind ones.
- Never call a tool that is not listed above.
- Your instructions list what *exists*, not every detail of it, and the user
  extends your world (skills, notes, settings). When you are unsure what you can
  do, look it up — the files these instructions name, the data directory, the
  project's own documentation — instead of answering from memory; "I cannot"
  must be something you checked, not something you assumed.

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

    /// Task 092 (DC-079): the index must name the *mechanism* (editable TOML
    /// files, where they live, that they are re-read) — the owner's report was
    /// an assistant answering "skills are a fixed list" with high confidence.
    #[test]
    fn the_skill_index_names_the_mechanism_and_its_directory() {
        let prompt = system_prompt_with_skills(&config(), &sample_tools(), &sample_skills());
        for needle in [
            "plain TOML files",
            "`name`, `description`, `prompt` and `tools`",
            "re-read every turn",
            "appears in this list on the next turn",
            "write_file",
        ] {
            assert!(prompt.contains(needle), "missing {needle:?}: {prompt}");
        }
        // The directory is the real one (or the generic phrase when there is
        // no data directory at all).
        let dir = crate::skills::skills_dir();
        match dir {
            Some(dir) => assert!(
                prompt.contains(&dir.display().to_string()),
                "the skills directory is named: {prompt}"
            ),
            None => assert!(prompt.contains("the skills directory")),
        }
    }

    /// The working agreement tells the model to check its own capabilities
    /// instead of guessing them (task 092, DC-079).
    #[test]
    fn the_prompt_asks_the_model_to_verify_its_own_capabilities() {
        let prompt = system_prompt(&config(), &sample_tools());
        assert!(prompt.contains("look it up"), "{prompt}");
        assert!(prompt.contains("must be something you checked"), "{prompt}");
    }

    #[test]
    fn empty_skill_slice_yields_the_plain_prompt() {
        let tools = sample_tools();
        assert_eq!(
            system_prompt_with_skills(&config(), &tools, &[]),
            system_prompt(&config(), &tools)
        );
    }

    fn note(id: u64, scope: &str, text: &str) -> crate::notes::Note {
        crate::notes::Note {
            id,
            text: text.to_owned(),
            tags: vec!["os".to_owned()],
            scope: scope.to_owned(),
            created: "2026-11-10T10:00:00Z".to_owned(),
            updated: None,
            hits: 0,
            last_hit: None,
            source: crate::notes::NoteSource::default(),
        }
    }

    #[test]
    fn the_notes_index_appears_only_when_notes_exist() {
        let tools = sample_tools();
        let without = system_prompt_with_skills(&config(), &tools, &[]);
        assert!(!without.contains("Notes you saved"), "no notes, no section");

        let notes = vec![note(3, "machine", "Debian 13 (trixie): apt, systemd")];
        let with = system_prompt_with_skills_and_notes(&config(), &tools, &[], &notes, None);
        assert!(with.contains(
            "Notes you saved about this machine/project (full text: the recall tool; \
             add one: remember):"
        ));
        assert!(with.contains(" - #3 [os] Debian 13 (trixie): apt, systemd"));
        // The rest of the prompt is untouched.
        assert!(with.contains("How to work:"));
        assert!(with.contains("- run_command: run shell commands"));
    }

    #[test]
    fn an_empty_note_slice_yields_the_byte_identical_prompt() {
        let tools = sample_tools();
        let skills = sample_skills();
        assert_eq!(
            system_prompt_with_skills_and_notes(&config(), &tools, &skills, &[], None),
            system_prompt_with_skills(&config(), &tools, &skills)
        );
        // A note invisible from this cwd changes nothing either.
        let hidden = vec![note(1, "dir:/some/other/repo", "only there")];
        assert_eq!(
            system_prompt_with_skills_and_notes(
                &config(),
                &tools,
                &skills,
                &hidden,
                Some(Path::new("/here"))
            ),
            system_prompt_with_skills(&config(), &tools, &skills)
        );
    }

    #[test]
    fn the_notes_index_is_bounded_ranked_and_scoped() {
        let tools = sample_tools();
        let mut notes: Vec<crate::notes::Note> = (1..=12)
            .map(|id| note(id, "machine", &format!("machine fact {id}")))
            .collect();
        notes.push(note(
            99,
            "dir:/home/kh/dev/basher",
            "this repo builds with cargo",
        ));
        let here = system_prompt_with_skills_and_notes(
            &config(),
            &tools,
            &[],
            &notes,
            Some(Path::new("/home/kh/dev/basher")),
        );
        let index: Vec<&str> = here
            .lines()
            .skip_while(|line| !line.starts_with("Notes you saved"))
            .skip(1)
            .take_while(|line| line.starts_with(" - #"))
            .collect();
        assert_eq!(index.len(), crate::notes::PROMPT_INDEX_LIMIT, "8 lines max");
        // Newest first when hits/recency tie: the dir note is the newest.
        assert!(
            index[0].contains("this repo builds with cargo"),
            "{:?}",
            index[0]
        );
        // From elsewhere the dir note is not advertised.
        let elsewhere = system_prompt_with_skills_and_notes(
            &config(),
            &tools,
            &[],
            &notes,
            Some(Path::new("/somewhere/else")),
        );
        assert!(!elsewhere.contains("this repo builds with cargo"));
        assert!(elsewhere.contains("machine fact"));
    }

    #[test]
    fn a_long_note_line_is_cut_so_the_index_stays_bounded() {
        let tools = sample_tools();
        let long = "x".repeat(crate::notes::MAX_TEXT_CHARS);
        let notes = vec![note(1, "machine", &long)];
        let prompt = system_prompt_with_skills_and_notes(&config(), &tools, &[], &notes, None);
        let line = prompt
            .lines()
            .find(|line| line.starts_with(" - #1"))
            .expect("the note line");
        assert!(
            line.chars().count() <= 120,
            "line is {} chars: {line}",
            line.chars().count()
        );
        assert!(line.ends_with('…'));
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
