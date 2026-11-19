//! Skills: AI-available recipes (DC-023, task 012).
//!
//! A skill is a small TOML file in the Basher config dir's `skills/`
//! folder: a name, a one-line description, a prompt (the recipe text),
//! and an optional tool allowlist. Skills are **not** user-invoked
//! commands — the compact index (name + description) is injected into
//! the system prompt at turn start, and the `load_skill` tool hands the
//! model the full prompt text when it decides a recipe applies. The
//! human can inspect the installed skills via the `:skills` listing,
//! and that is the only human-facing surface.
//!
//! Files are user data, never code: an unreadable or malformed file
//! degrades to a warning string (surfaced as a notice), never a crash.
//! The config dir is resolved through the `crate::config` path seam
//! (DC-025) — no inlined `~/.config` here.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config;

/// The default tool allowlist for a skill that omits `tools`: the
/// read-only set of the Open Terminal tools (no `run_command`, no
/// `write_file`).
pub const DEFAULT_TOOLS: &[&str] = &["read_file", "list_dir", "search"];

/// One parsed skill recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Skill {
    /// The name the model passes to `load_skill` (and that `:skills` shows).
    pub name: String,
    /// The one-line description shown in the system prompt's skill index.
    pub description: String,
    /// The recipe text `load_skill` returns.
    pub prompt: String,
    /// The tool names the recipe expects. **Advisory**: the
    /// conversation's tool set is fixed at registry build, so a skill
    /// can never grant new tools (see the `load_skill` tool and the
    /// CHANGELOG note for task 012).
    pub tools: Vec<String>,
}

impl Default for Skill {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            prompt: String::new(),
            tools: default_tools(),
        }
    }
}

fn default_tools() -> Vec<String> {
    DEFAULT_TOOLS.iter().map(|t| (*t).to_owned()).collect()
}

/// Parse one skill TOML document. `name`, `description` and `prompt`
/// are required and must be non-empty; a missing `tools` field yields
/// the read-only default set, and an explicit empty one does the same
/// (an empty allowlist is not a meaningful v1 state).
pub fn parse_skill(raw: &str) -> Result<Skill, String> {
    let skill: Skill = toml::from_str(raw)
        .map_err(|err| crate::i18n::ta("skills-invalid-toml-err", &[("err", format!("{err}"))]))?;
    if skill.name.trim().is_empty() {
        return Err(crate::i18n::t("skills-missing-required-field-name").to_owned());
    }
    if skill.description.trim().is_empty() {
        return Err(crate::i18n::t("skills-missing-required-field-description").to_owned());
    }
    if skill.prompt.trim().is_empty() {
        return Err(crate::i18n::t("skills-missing-required-field-prompt").to_owned());
    }
    Ok(Skill {
        name: skill.name.trim().to_owned(),
        description: skill.description.trim().to_owned(),
        prompt: skill.prompt.trim().to_owned(),
        tools: if skill.tools.is_empty() {
            default_tools()
        } else {
            skill.tools
        },
    })
}

/// The outcome of scanning a skills folder: the valid skills (sorted by
/// file name for a stable index order) plus one warning per invalid file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillLoad {
    /// The skills that parsed cleanly.
    pub skills: Vec<Skill>,
    /// One human-readable warning per skipped file (e.g. `"skill file
    /// broken.toml: invalid TOML: …"`).
    pub warnings: Vec<String>,
}

/// Scan `dir` for `*.toml` skill files. A missing or unreadable
/// directory yields an empty load without warnings (an absent folder is
/// normal before the first seed). Invalid files yield a warning each
/// and are skipped — a broken file never stops the others.
#[must_use]
pub fn load_skills(dir: &Path) -> SkillLoad {
    let mut load = SkillLoad::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return load,
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    files.sort();
    for path in files {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        match std::fs::read_to_string(&path)
            .map_err(|err| crate::i18n::ta("skills-unreadable-err", &[("err", format!("{err}"))]))
            .and_then(|raw| parse_skill(&raw))
        {
            Ok(skill) => load.skills.push(skill),
            Err(err) => load.warnings.push(crate::i18n::ta(
                "skills-skill-file-file-name-err",
                &[
                    ("file_name", format!("{file_name}")),
                    ("err", format!("{err}")),
                ],
            )),
        }
    }
    load
}

/// The skills folder (`<config dir>/skills/`), if the config dir is
/// resolvable.
#[must_use]
pub fn skills_dir() -> Option<PathBuf> {
    config::config_dir().map(|dir| dir.join("skills"))
}

/// The plugins folder (`<config dir>/plugins/`), if resolvable.
/// Reserved for a future extension; nothing reads it (DC-023).
#[must_use]
pub fn plugins_dir() -> Option<PathBuf> {
    config::config_dir().map(|dir| dir.join("plugins"))
}

/// Load the skills from the real config dir — the per-turn re-check. A
/// missing config dir yields an empty load (no skills, no warnings).
#[must_use]
pub fn load_current() -> SkillLoad {
    match skills_dir() {
        Some(dir) => load_skills(&dir),
        None => SkillLoad::default(),
    }
}

/// The built-in seed skills, written as real, user-editable TOML files.
pub const SEED_SKILLS: &[(&str, &str)] = &[
    (
        "explain",
        r#"# The explain skill. User-editable: basher never overwrites an
# existing file, so edits survive restarts.
name = "explain"
description = "Explain the last output in plain language"
prompt = """
Explain the most recent command output in plain language: what it shows,
what the important parts mean, and anything surprising or worth fixing.
Keep it short.
"""
tools = ["read_file", "list_dir", "search"]
"#,
    ),
    (
        "commit",
        r#"# The commit skill. User-editable: basher never overwrites an
# existing file, so edits survive restarts.
name = "commit"
description = "Write a conventional commit message from the staged diff"
prompt = """
Look at the staged changes (git diff --staged) and write a conventional
commit message: type(scope): summary, with a short body only when the why
is not obvious. Show the message; do not run git commit yourself.
"""
tools = ["read_file", "list_dir", "search"]
"#,
    ),
    (
        "summarize",
        r#"# The summarize skill. User-editable: basher never overwrites an
# existing file, so edits survive restarts.
name = "summarize"
description = "Summarize the current output or file concisely"
prompt = """
Summarize the most recent output (or the file the user points at) as a
few bullet points: key facts first, details second. Stay under ten lines.
"""
tools = ["read_file", "list_dir", "search"]
"#,
    ),
];

/// The placeholder README for the reserved plugins folder.
pub const PLUGINS_README: &str =
    "# plugins/\n\nReserved for future extension; not yet a plugin system.\n\n\
Basher has no plugin runtime today (DC-023): this folder exists so the\n\
config layout is stable, and nothing reads it.\n";

/// Create the `skills/` and `plugins/` folders and, on the *first* run (the
/// skills folder absent), write the built-in example skills; the plugins
/// README is written whenever it is missing.
///
/// Idempotent and deliberately non-invasive (task 092, DC-079): the skills
/// folder is filled **once**, so a user-edited or user-deleted recipe survives
/// every later launch. Best-effort: write failures (e.g. a read-only config
/// dir) are ignored — a startup folder must never block the terminal. Returns
/// the names of the files created (empty when nothing was written or the
/// config dir is unresolvable).
#[must_use]
pub fn seed() -> Vec<String> {
    let mut created = Vec::new();
    if let Some(skills) = skills_dir() {
        created.extend(seed_skills(&skills));
    }
    if let Some(plugins) = plugins_dir() {
        let readme = plugins.join("README.md");
        if std::fs::create_dir_all(&plugins).is_ok()
            && !readme.exists()
            && std::fs::write(&readme, PLUGINS_README).is_ok()
        {
            created.push("plugins/README.md".to_owned());
        }
    }
    created
}

/// The skills half of [`seed`], over an explicit directory (so the rule is
/// testable): the examples are written **once**, when the folder does not
/// exist yet.
///
/// The seeds are first-run examples, not a fixture (task 092, DC-079): the
/// folder is created and filled a single time, and from then on it belongs to
/// the user — a recipe they edit or delete survives every later launch. (The
/// old rule re-created every *missing* seed on every launch, which made the
/// three built-ins permanent: the owner's report, "we don't want basher to be
/// stuck with the three native skills".)
fn seed_skills(skills: &Path) -> Vec<String> {
    let mut created = Vec::new();
    if skills.exists() || std::fs::create_dir_all(skills).is_err() {
        return created;
    }
    for (name, content) in SEED_SKILLS {
        let path = skills.join(format!("{name}.toml"));
        if std::fs::write(&path, content).is_ok() {
            created.push(format!("skills/{name}.toml"));
        }
    }
    created
}

/// The `:skills` listing for the scrollable reply overlay (BR-017): a header
/// and one line per skill. Skills are human-inspectable, never invocable
/// (DC-023).
#[must_use]
pub fn render_lines(skills: &[Skill]) -> Vec<String> {
    if skills.is_empty() {
        return vec![crate::i18n::t("skills-no-skills-installed-skill-recipes-live-in").to_owned()];
    }
    let mut lines = vec![crate::i18n::ta(
        "skills-header",
        &[("n", format!("{}", skills.len()))],
    )];
    for skill in skills {
        lines.push(format!("{} — {}", skill.name, skill.description));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique temp directory that never touches the real home directory.
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "basher-skills-{}-{nanos}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    const VALID: &str = r#"
name = "commit"
description = "Write a commit message"
prompt = "Look at the staged changes and write a message."
tools = ["files/read", "execute"]
"#;

    #[test]
    fn parse_valid_skill_keeps_all_fields() {
        let skill = parse_skill(VALID).expect("valid");
        assert_eq!(skill.name, "commit");
        assert_eq!(skill.description, "Write a commit message");
        assert_eq!(
            skill.prompt,
            "Look at the staged changes and write a message."
        );
        assert_eq!(skill.tools, vec!["files/read", "execute"]);
    }

    #[test]
    fn parse_missing_tools_defaults_to_the_read_only_set() {
        let skill = parse_skill(
            r#"name = "x"
description = "d"
prompt = "p"
"#,
        )
        .expect("valid");
        assert_eq!(skill.tools, DEFAULT_TOOLS);
    }

    #[test]
    fn parse_explicit_empty_tools_defaults_to_the_read_only_set() {
        let skill = parse_skill(
            r#"name = "x"
description = "d"
prompt = "p"
tools = []
"#,
        )
        .expect("valid");
        assert_eq!(skill.tools, DEFAULT_TOOLS);
    }

    #[test]
    fn parse_missing_name_is_an_error() {
        let err = parse_skill(
            r#"description = "d"
prompt = "p"
"#,
        )
        .expect_err("no name");
        assert!(err.contains("'name'"), "err: {err}");
    }

    #[test]
    fn parse_missing_description_is_an_error() {
        let err = parse_skill(
            r#"name = "x"
prompt = "p"
"#,
        )
        .expect_err("no description");
        assert!(err.contains("'description'"), "err: {err}");
    }

    #[test]
    fn parse_missing_prompt_is_an_error() {
        let err = parse_skill(
            r#"name = "x"
description = "d"
"#,
        )
        .expect_err("no prompt");
        assert!(err.contains("'prompt'"), "err: {err}");
    }

    #[test]
    fn parse_invalid_toml_is_an_error_not_a_panic() {
        let err = parse_skill("name = ").expect_err("invalid");
        assert!(err.starts_with("invalid TOML"), "err: {err}");
    }

    #[test]
    fn load_skills_reads_valid_files_and_warns_on_invalid_ones() {
        let dir = temp_dir("mixed");
        std::fs::write(dir.join("good.toml"), VALID).expect("write");
        std::fs::write(dir.join("broken.toml"), "name = ").expect("write");
        std::fs::write(
            dir.join("noname.toml"),
            "description = \"d\"\nprompt = \"p\"\n",
        )
        .expect("write");
        // A non-TOML file is ignored entirely (no warning).
        std::fs::write(dir.join("notes.txt"), "not a skill").expect("write");

        let load = load_skills(&dir);
        assert_eq!(load.skills.len(), 1);
        assert_eq!(load.skills[0].name, "commit");
        assert_eq!(load.warnings.len(), 2);
        assert!(load.warnings[0].starts_with("skill file broken.toml"));
        assert!(load.warnings[1].starts_with("skill file noname.toml"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_skills_missing_dir_is_empty_without_warnings() {
        let dir = temp_dir("missing").join("no-such-folder");
        let load = load_skills(&dir);
        assert!(load.skills.is_empty());
        assert!(load.warnings.is_empty());
        let _ = std::fs::remove_dir_all(dir.parent().expect("parent"));
    }

    #[test]
    fn load_skills_orders_by_file_name() {
        let dir = temp_dir("order");
        std::fs::write(
            dir.join("b.toml"),
            r#"name = "b"
description = "d"
prompt = "p"
"#,
        )
        .expect("write");
        std::fs::write(
            dir.join("a.toml"),
            r#"name = "a"
description = "d"
prompt = "p"
"#,
        )
        .expect("write");
        let load = load_skills(&dir);
        let names: Vec<&str> = load.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_lines_lists_one_skill_per_line() {
        let skills = vec![
            Skill {
                name: "explain".to_owned(),
                description: "Explain the last output".to_owned(),
                prompt: "p".to_owned(),
                tools: default_tools(),
            },
            Skill {
                name: "commit".to_owned(),
                description: "Write a commit message".to_owned(),
                prompt: "p".to_owned(),
                tools: default_tools(),
            },
        ];
        assert_eq!(
            render_lines(&skills),
            vec![
                "skills (2)".to_owned(),
                "explain — Explain the last output".to_owned(),
                "commit — Write a commit message".to_owned(),
            ]
        );
    }

    #[test]
    fn render_lines_empty_says_so() {
        assert!(render_lines(&[])[0].starts_with("no skills installed"));
    }

    #[test]
    fn all_seed_files_parse_as_valid_skills() {
        for (name, content) in SEED_SKILLS {
            let skill = parse_skill(content)
                .unwrap_or_else(|err| panic!("seed '{name}' must parse: {err}"));
            assert_eq!(
                &skill.name, name,
                "seed file name must match its skill name"
            );
            assert!(!skill.prompt.is_empty());
        }
    }

    /// Task 092 (DC-079): the examples are written once; a recipe the user
    /// deletes (or edits) is never resurrected or overwritten again.
    #[test]
    fn the_seeds_are_written_once_and_a_deleted_one_stays_deleted() {
        // The helper creates its temp dir, so the *skills folder* is the
        // subdirectory that does not exist yet — exactly a first run.
        let root = temp_dir("seed-once");
        let dir = root.join("skills");
        let created = seed_skills(&dir);
        assert_eq!(
            created.len(),
            SEED_SKILLS.len(),
            "the first run fills the folder"
        );
        assert!(dir.join("commit.toml").exists());
        // Delete one and seed again: it must NOT come back.
        std::fs::remove_file(dir.join("commit.toml")).expect("delete");
        assert!(
            seed_skills(&dir).is_empty(),
            "an existing folder is never re-seeded"
        );
        assert!(
            !dir.join("commit.toml").exists(),
            "a deleted recipe stays deleted"
        );
        // An edited recipe survives too (nothing is ever overwritten).
        std::fs::write(dir.join("explain.toml"), "edited").expect("write");
        assert!(seed_skills(&dir).is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.join("explain.toml")).expect("read"),
            "edited"
        );
        // An *empty* folder is not re-seeded either: deleting all three and
        // keeping the folder is a deliberate empty state.
        let empty = root.join("empty");
        assert!(std::fs::create_dir_all(&empty).is_ok());
        assert!(seed_skills(&empty).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_files_round_trip_through_a_directory_load() {
        let dir = temp_dir("seeded");
        for (name, content) in SEED_SKILLS {
            std::fs::write(dir.join(format!("{name}.toml")), content).expect("write");
        }
        let load = load_skills(&dir);
        assert_eq!(load.warnings, Vec::<String>::new());
        let names: Vec<&str> = load.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["commit", "explain", "summarize"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
