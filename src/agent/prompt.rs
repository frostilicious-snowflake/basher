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
    // Skills are a *mechanism*, not a fixed list (task 092, DC-079): the
    // section is always present, says what a recipe is, where the files live
    // and how to read or write one — and only then names what happens to be
    // installed. `load_skill` is named only when it is actually registered
    // (the honesty rule of task 026), and the seeds are examples, not a
    // built-in roster.
    let load_skill_registered = tools.iter().any(|(name, _)| name == "load_skill");
    // The agent's commands do not run in the user's shell (DC-098): the
    // Open Terminal sidecar executes each one in its own non-interactive
    // shell — a POSIX `/bin/sh` on macOS and Linux, and `cmd.exe` on Windows
    // (upstream's runner reads `COMSPEC`; there is no PowerShell option) — so
    // aliases, functions and rc files are absent and the interactive shell's
    // syntax can fail. Saying so stops the model from blaming the terminal for
    // its own tool's shell and from suggesting alias-only commands. Every
    // platform is named here; which one *this* machine is, is named per
    // request by the sidecar's dialect line (card 114). Named only when the
    // tool exists (the honesty rule of task 026).
    let run_command_registered = tools.iter().any(|(name, _)| name == "run_command");
    let shell_block = if run_command_registered {
        "\n- Commands you run go to a non-interactive shell of the sidecar — a \
         POSIX `/bin/sh` on macOS and Linux, `cmd.exe` on Windows — not the \
         user's interactive shell: aliases, functions and startup files \
         (`.zshrc`, `.bashrc`, …) are not loaded. Use the full command or an \
         absolute path, and only that shell's own syntax — never zsh- or \
         fish-only syntax, and never PowerShell syntax on Windows. That tool \
         shell is not the terminal the user types in: the user's prompt runs \
         their real interactive shell."
    } else {
        ""
    };
    let skills_block = {
        let dir = crate::skills::skills_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "the skills directory".to_owned());
        let read = if load_skill_registered {
            "Read a recipe with `read_file`, or fetch it by name with the \
             `load_skill` tool (it is among your tools this turn)."
        } else {
            "Read a recipe with `read_file`."
        };
        let installed = if skills.is_empty() {
            "Nothing is installed right now — the directory is empty, and that \
             is fine: write a recipe when one is worth keeping."
                .to_owned()
        } else {
            let lines = skills
                .iter()
                .map(|skill| format!(" - {} — {}", skill.name, skill.description))
                .collect::<Vec<_>>()
                .join("\n");
            format!("Installed right now:\n{lines}")
        };
        format!(
            "\n\nSkills (recipes for recurring tasks — a mechanism you own, not a \
             fixed list): one plain TOML file per skill in {dir}, with `name`, \
             `description`, `prompt` and `tools`. The directory is re-read every \
             turn, so anything added there — by the user, or by you with \
             write_file — is picked up on the next turn. {read} {installed}"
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
    let mut prompt = format!(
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
  must be something you checked, not something you assumed.{shell_block}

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
    );
    // The language sentence (DC-100) is the LAST line, and present only when the
    // interface language is not English — so the default prompt is byte-identical
    // to one written before the sentence existed.
    if let Some(line) = crate::i18n::prompt_language_line(&cfg.ui.language) {
        prompt.push_str("\n\n");
        prompt.push_str(&line);
    }
    prompt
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

    /// DC-100: the language sentence is the prompt's LAST line, and only for a
    /// non-English interface language.
    #[test]
    fn the_language_sentence_is_the_last_line_for_swedish() {
        let mut cfg = config();
        cfg.ui.language = "sv".to_owned();
        let prompt = system_prompt(&cfg, &sample_tools());
        assert!(prompt.contains("Answer in Swedish (svenska)."), "{prompt}");
        assert!(prompt.trim_end().ends_with("identifiers."), "{prompt}");
    }

    /// DC-100: English (and an unknown code) carry no sentence at all, so the
    /// default prompt is byte-identical to one written before the feature.
    #[test]
    fn an_english_prompt_carries_no_language_sentence() {
        let mut cfg = config();
        cfg.ui.language = "en".to_owned();
        let english = system_prompt(&cfg, &sample_tools());
        cfg.ui.language = "nonsense".to_owned();
        let unknown = system_prompt(&cfg, &sample_tools());
        assert_eq!(english, unknown);
        assert!(!english.contains("Answer in"), "{english}");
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

    /// Task 092 (DC-079): the *mechanism* is always taught (an empty directory
    /// must not leave the model ignorant of skills); only the roster is state.
    #[test]
    fn the_skill_section_is_always_there_and_the_roster_is_state() {
        let tools = sample_tools();
        let empty = system_prompt(&config(), &tools);
        assert!(
            empty.contains("Skills (recipes for recurring tasks"),
            "the mechanism must be present with no skills at all: {empty}"
        );
        assert!(
            empty.contains("Nothing is installed right now"),
            "the empty state is named: {empty}"
        );
        assert!(
            !empty.contains(" - explain —"),
            "no roster when there is nothing: {empty}"
        );
        let with = system_prompt_with_skills(&config(), &tools, &sample_skills());
        assert!(with.contains("Skills (recipes for recurring tasks"));
        assert!(with.contains("Installed right now:"));
        assert!(with.contains(" - explain — Explain the last output in plain language"));
        assert!(with.contains(" - commit — Write a conventional commit message"));
        // Only the skills section differs between the two: everything before
        // it (the header and the tools) and everything after it (the working
        // agreement) is identical.
        let before =
            |prompt: &str| prompt[..prompt.find("Skills (").expect("skills section")].to_owned();
        let after =
            |prompt: &str| prompt[prompt.find("How to work:").expect("anchor")..].to_owned();
        assert_eq!(
            before(&with),
            before(&empty),
            "the tools section is untouched"
        );
        assert_eq!(after(&with), after(&empty), "the agreement is untouched");
    }

    /// The `load_skill` mention is conditional on the tool being registered
    /// (the honesty rule of task 026) — with the mechanism always described.
    #[test]
    fn the_skill_section_only_names_load_skill_when_it_is_registered() {
        let mut tools = sample_tools();
        let without = system_prompt_with_skills(&config(), &tools, &sample_skills());
        assert!(!without.contains("load_skill"), "{without}");
        tools.push(("load_skill".to_owned(), "load a recipe".to_owned()));
        let with = system_prompt_with_skills(&config(), &tools, &sample_skills());
        assert!(with.contains("load_skill"), "{with}");
        // Even with the tool registered, the *empty* directory still explains
        // the mechanism (it is the "how to save" half, not a roster).
        let empty = system_prompt_with_skills(&config(), &tools, &[]);
        assert!(empty.contains("one plain TOML file per skill"), "{empty}");
        assert!(empty.contains("Nothing is installed right now"), "{empty}");
    }

    /// Task 092 (DC-079): the index must name the *mechanism* (editable TOML
    /// files, where they live, that they are re-read) — the owner's report was
    /// an assistant answering "skills are a fixed list" with high confidence.
    #[test]
    fn the_skill_index_names_the_mechanism_and_its_directory() {
        let prompt = system_prompt_with_skills(&config(), &sample_tools(), &sample_skills());
        for needle in [
            "one plain TOML file per skill",
            "`name`, `description`, `prompt` and `tools`",
            "re-read every turn",
            "picked up on the next turn",
            "write_file",
            "a mechanism you own, not a fixed list",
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

    /// DC-098: the model must know that `run_command` does not run in the
    /// user's shell — its aliases and rc files are not there, and the
    /// interactive shell's syntax can fail. Card 114: the tool shell differs
    /// by platform, so the wording names both and promises neither POSIX nor
    /// PowerShell syntax everywhere.
    #[test]
    fn the_prompt_names_the_shell_its_commands_run_in() {
        let prompt = system_prompt(&config(), &sample_tools());
        for needle in [
            "non-interactive shell of the sidecar",
            "`/bin/sh` on macOS and Linux, `cmd.exe` on Windows",
            "aliases, functions and startup files",
            "not loaded",
            "that shell's own syntax",
            "never zsh- or fish-only syntax",
            "never PowerShell syntax on Windows",
            "their real interactive shell",
        ] {
            assert!(prompt.contains(needle), "missing {needle:?}: {prompt}");
        }
        // The honesty rule of task 026: no shell contract without the tool it
        // describes.
        let without = system_prompt(&config(), &sample_tools()[1..]);
        assert!(!without.contains("/bin/sh"), "{without}");
        assert!(!without.contains("cmd.exe"), "{without}");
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
