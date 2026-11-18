//! Conversation persistence (task 005, phase I).
//!
//! One pretty-JSON file per conversation in the sessions directory
//! (`~/.config/basher/sessions/` in production): `<id>.json`, where the id
//! is the conversation id (e.g. `conv-1730730000000`). The record carries
//! the full message history (full fidelity — the stored buffer is never
//! compressed), the commands the agent ran (derived from the tool-call
//! echoes + their results), and metadata for a future `:conversations`
//! list/reopen (id, auto title, timestamps, model, read-only flag).
//!
//! All entry points take an explicit directory so unit tests never touch
//! the real config dir. Persistence is best-effort and never fatal:
//! [`list`] and [`load_latest`] skip corrupt files silently, and the app
//! logs a warning (and continues) when a save fails.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agent::context::ConversationBuffer;
use crate::agent::ConversationState;
use crate::error::AppError;
use crate::llm::{ChatMessage, ChatRole};

/// One command the agent ran, derived from the conversation buffer (the
/// assistant tool-call echoes paired with the tool results answering them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRecord {
    /// The tool name (e.g. `run_command`).
    pub name: String,
    /// The raw JSON arguments the model produced.
    pub args: String,
    /// Whether the tool result looks like a success; `None` when the buffer
    /// carries no (usable) result for the call (e.g. a run that was stopped
    /// before the tool ran, or an empty result).
    pub ok: Option<bool>,
}

/// One persisted conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    /// The conversation id (the file name, without the `.json`).
    pub id: String,
    /// A short auto-generated title (see [`auto_title`]).
    pub title: String,
    /// When the conversation started (UTC, RFC 3339).
    pub started_at: String,
    /// When the conversation was last saved (UTC, RFC 3339).
    pub updated_at: String,
    /// The model the conversation ran with.
    pub model: String,
    /// Whether the conversation was in read-only mode (DC-017).
    pub read_only: bool,
    /// The full message history (full fidelity, uncompressed).
    pub messages: Vec<ChatMessage>,
    /// The commands the agent ran (derived from the history).
    pub commands: Vec<CommandRecord>,
    /// The working directory the conversation ran in (task 020): lets
    /// `:resume` show and re-sync the sidecar's session cwd. Records saved
    /// before task 020 have no such key and load as `None` (backward
    /// compatible).
    #[serde(default)]
    pub cwd: Option<String>,
    /// The rolling summary of the compacted history (task 022, DC-029):
    /// `Some` when the conversation was compacted at least once — the
    /// record's `messages` are then the *kept* (recent) span only, and
    /// the summary stands in for what was folded away. Records saved
    /// before task 022 have no such key and load as `None` (backward
    /// compatible).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The AFK episodes of the conversation (task 025, DC-030): entered/
    /// exited RFC 3339 timestamps. Records saved before task 025 have no
    /// such key and load as empty (backward compatible).
    #[serde(default)]
    pub afk_windows: Vec<crate::ai::session::AfkWindow>,
}

/// One row of the `:resume` picker (task 020): a record plus its file
/// mtime (the picker's sort/display time).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionListItem {
    /// The loaded record.
    pub record: SessionRecord,
    /// The file's modification time (local), when the filesystem reports
    /// one.
    pub mtime: Option<chrono::DateTime<chrono::Local>>,
}

/// The real sessions directory (`~/.config/basher/sessions/`), if a config
/// directory is resolvable.
#[must_use]
pub fn sessions_dir() -> Option<PathBuf> {
    crate::config::config_dir().map(|dir| dir.join("sessions"))
}

/// Save `record` as `<id>.json` (pretty JSON) in `dir`, creating `dir` (and
/// any missing parents) if needed. An existing file for the same
/// conversation id is overwritten.
pub fn save(record: &SessionRecord, dir: &Path) -> Result<(), AppError> {
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_string_pretty(record).map_err(|err| {
        AppError::Config(crate::i18n::ta(
            "persistence-failed-to-serialize-the-conversation-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    std::fs::write(dir.join(format!("{}.json", record.id)), json)?;
    Ok(())
}

/// Read one conversation file; `None` when it is missing or corrupt.
fn read_one(path: &Path) -> Option<SessionRecord> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// The (id, title) pairs of every conversation in `dir`. Corrupt files are
/// skipped (never fatal). The result is available for the future
/// `:conversations` list/reopen built-in.
// Exercised by the tests and reserved for the `:conversations` follow-up
// (not yet wired into the binary).
#[allow(dead_code)]
#[must_use]
pub fn list(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Some(record) = read_one(&path) {
            out.push((record.id.clone(), record.title));
        }
    }
    out
}

/// The most recently updated conversation in `dir`, if any (by
/// `updated_at`; RFC 3339 UTC strings sort lexicographically). Corrupt
/// files are skipped (never fatal). The `:export` file fallback (task
/// 024) uses it when no live conversation exists.
#[must_use]
pub fn load_latest(dir: &Path) -> Option<SessionRecord> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut latest: Option<SessionRecord> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(record) = read_one(&path) else {
            continue;
        };
        let newer = match &latest {
            Some(current) => record.updated_at > current.updated_at,
            None => true,
        };
        if newer {
            latest = Some(record);
        }
    }
    latest
}

/// Every conversation in `dir` as picker rows (task 020), most recently
/// modified file first. Corrupt (and non-JSON) files are skipped (never
/// fatal). A missing directory yields an empty list.
#[must_use]
pub fn list_sessions(dir: &Path) -> Vec<SessionListItem> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<SessionListItem> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(record) = read_one(&path) else {
            continue;
        };
        let mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .map(chrono::DateTime::<chrono::Local>::from);
        out.push(SessionListItem { record, mtime });
    }
    out.sort_by_key(|item| std::cmp::Reverse(item.mtime));
    out
}

/// The maximum title length in characters (before the ellipsis).
const TITLE_MAX_CHARS: usize = 48;

/// The auto title of a conversation: its first user message, cleaned
/// (whitespace collapsed, leading shell-ish noise stripped) and truncated
/// to ~48 characters with an ellipsis. Deterministic — an LLM-generated
/// title is a later refinement. A conversation with no user message gets a
/// fixed fallback title.
#[must_use]
pub fn auto_title(state: &ConversationState) -> String {
    let Some(first) = state
        .buffer()
        .messages()
        .iter()
        .find(|m| m.role == ChatRole::User)
    else {
        return crate::i18n::t("persistence-ai-conversation").to_owned();
    };
    clean_title(&first.content)
}

/// Clean a title candidate: strip a `<shell>: <cmd>: command not found`
/// prefix, a trailing `: command not found`, a leading `$`/`>` prompt
/// character, collapse whitespace, and truncate to ~48 characters with an
/// ellipsis.
fn clean_title(text: &str) -> String {
    let mut s = text.trim().to_owned();
    // Only the `<shell>: <cmd>: command not found` form is shell noise —
    // other `<shell>: …` text (e.g. a zsh error) is kept.
    for shell in ["bash", "zsh", "sh", "dash", "ksh"] {
        if let Some(rest) = s.strip_prefix(&format!("{shell}: ")) {
            if let Some(cmd) = rest.strip_suffix(": command not found") {
                s = cmd.to_owned();
            }
            break;
        }
    }
    if let Some(stripped) = s.strip_suffix(": command not found") {
        s = stripped.to_owned();
    }
    if s.starts_with('$') || s.starts_with('>') {
        s = s.chars().skip(1).collect::<String>();
        s = s.trim_start().to_owned();
    }
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= TITLE_MAX_CHARS {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(TITLE_MAX_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// Derive the command records from a buffer: every assistant tool-call
/// echo becomes a record, paired in order with the tool result answering
/// its call id (when one exists).
#[must_use]
pub fn commands_from_buffer(buffer: &ConversationBuffer) -> Vec<CommandRecord> {
    let mut out: Vec<CommandRecord> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for message in buffer.messages() {
        match message.role {
            ChatRole::Assistant => {
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        index.insert(call.id.clone(), out.len());
                        out.push(CommandRecord {
                            name: call.function.name.clone(),
                            args: call.function.arguments.clone(),
                            ok: None,
                        });
                    }
                }
            }
            ChatRole::Tool => {
                let Some(call_id) = message.tool_call_id.as_deref() else {
                    continue;
                };
                let Some(&pos) = index.get(call_id) else {
                    continue;
                };
                out[pos].ok = if message.content.trim().is_empty() {
                    None
                } else {
                    Some(!result_looks_failed(&message.content))
                };
            }
            ChatRole::System | ChatRole::User => {}
        }
    }
    out
}

/// Heuristic: does a tool result look like a failure? The wire format
/// carries no status flag, so the known failure message prefixes (declined
/// approval, read-only refusal, dispatch failure, stop) are matched.
fn result_looks_failed(output: &str) -> bool {
    let output = output.trim_start();
    output.starts_with("the user declined")
        || output.starts_with("read-only mode is on")
        || output.starts_with("the run was stopped")
        || (output.starts_with("tool '") && output.contains("failed"))
}

/// Now (UTC, RFC 3339, whole seconds) — the `updated_at` stamp.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Build a [`SessionRecord`] from a live conversation: the full buffer as
/// `messages`, the derived command list, the auto title, and the given
/// start/model/read-only/cwd/AFK-window metadata.
#[must_use]
pub fn record_from_state(
    state: &ConversationState,
    started_at: &str,
    model: &str,
    read_only: bool,
    cwd: Option<&str>,
    afk_windows: &[crate::ai::session::AfkWindow],
) -> SessionRecord {
    SessionRecord {
        id: state.session_id.clone(),
        title: auto_title(state),
        started_at: started_at.to_owned(),
        updated_at: now_rfc3339(),
        model: model.to_owned(),
        read_only,
        messages: state.buffer().messages().to_vec(),
        commands: commands_from_buffer(state.buffer()),
        cwd: cwd.map(str::to_owned),
        summary: state.rolling_summary.clone(),
        afk_windows: afk_windows.to_vec(),
    }
}

/// Rebuild a live [`ConversationState`] from a saved record (task 020):
/// the SAME session id (so the journal interleave and the sidecar's
/// per-session state stay continuous) and every stored message pushed
/// through [`ConversationState::push_message`] — user, assistant,
/// tool-call, and tool-output messages all round-trip faithfully (the
/// record's buffer is never compressed, so nothing is lost). The system
/// prompt and context size come from the live configuration, not the
/// record.
#[must_use]
pub fn state_from_record(
    record: &SessionRecord,
    system_prompt: &str,
    context_size: u64,
) -> ConversationState {
    let mut state =
        ConversationState::new(record.id.clone(), system_prompt).with_context_size(context_size);
    for message in &record.messages {
        state.push_message(message.clone());
    }
    // A compacted conversation resumes with its rolling summary intact
    // (task 022): the folded span itself stays on the sidecar.
    state.rolling_summary = record.summary.clone();
    state
}

/// The full-history sidecar of conversation `id` in `dir`:
/// `<id>-full.jsonl` (task 022, DC-029).
///
/// The live record (`<id>.json`) carries the *current* (post-compaction)
/// buffer, so the sidecar accumulates every message ever compacted away:
/// the conversation's full history is the sidecar plus the live record.
/// The `.jsonl` extension keeps the file invisible to [`list`],
/// [`load_latest`] and [`list_sessions`], which only read `*.json`.
#[must_use]
pub fn full_history_path(id: &str, dir: &Path) -> PathBuf {
    dir.join(format!("{id}-full.jsonl"))
}

/// Append `messages` to the conversation's full-history sidecar (one
/// JSON line per message), creating `dir` if needed. A no-op for an
/// empty slice. Callers treat a failure as best-effort (log, continue).
pub fn append_full_history(dir: &Path, id: &str, messages: &[ChatMessage]) -> Result<(), AppError> {
    if messages.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let mut lines = String::new();
    for message in messages {
        lines.push_str(&serde_json::to_string(message).map_err(|err| {
            AppError::Config(crate::i18n::ta(
                "persistence-failed-to-serialize-the-message-err",
                &[("err", format!("{err}"))],
            ))
        })?);
        lines.push('\n');
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(full_history_path(id, dir))?;
    file.write_all(lines.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRecord;

    /// A unique temp dir that never touches the real config dir.
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "basher-test-persist-{}-{nanos}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn record(id: &str, title: &str, updated_at: &str) -> SessionRecord {
        record_with_cwd(id, title, updated_at, None)
    }

    fn record_with_cwd(
        id: &str,
        title: &str,
        updated_at: &str,
        cwd: Option<&str>,
    ) -> SessionRecord {
        SessionRecord {
            id: id.to_owned(),
            title: title.to_owned(),
            started_at: "2026-11-04T10:00:00Z".to_owned(),
            updated_at: updated_at.to_owned(),
            model: "gpt-4o".to_owned(),
            read_only: false,
            messages: vec![
                ChatMessage::user("hello"),
                ChatMessage::assistant("hi there"),
            ],
            commands: vec![CommandRecord {
                name: "run_command".to_owned(),
                args: r#"{"command":"ls"}"#.to_owned(),
                ok: Some(true),
            }],
            cwd: cwd.map(str::to_owned),
            summary: None,
            afk_windows: Vec::new(),
        }
    }

    #[test]
    fn save_load_round_trip() {
        let dir = temp_dir("round-trip");
        let r = record("conv-1", "a title", "2026-11-04T10:00:00Z");
        save(&r, &dir).unwrap();
        let path = dir.join("conv-1.json");
        assert!(path.is_file());
        let loaded: SessionRecord =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded, r);
        // Pretty JSON (indented).
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\n  "));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overwrites_the_same_conversation_id() {
        let dir = temp_dir("overwrite");
        let r1 = record("conv-1", "old title", "2026-11-04T10:00:00Z");
        save(&r1, &dir).unwrap();
        let r2 = record("conv-1", "new title", "2026-11-04T11:00:00Z");
        save(&r2, &dir).unwrap();
        let loaded: SessionRecord =
            serde_json::from_str(&std::fs::read_to_string(dir.join("conv-1.json")).unwrap())
                .unwrap();
        assert_eq!(loaded.title, "new title");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_creates_the_directory() {
        let dir = temp_dir("create").join("nested");
        assert!(!dir.exists());
        save(&record("conv-9", "t", "2026-11-04T10:00:00Z"), &dir).unwrap();
        assert!(dir.join("conv-9.json").is_file());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn list_returns_id_and_title_and_skips_corrupt_files() {
        let dir = temp_dir("list");
        save(&record("conv-1", "first", "2026-11-04T10:00:00Z"), &dir).unwrap();
        save(&record("conv-2", "second", "2026-11-04T11:00:00Z"), &dir).unwrap();
        // A corrupt file and a non-JSON file are both ignored.
        std::fs::write(dir.join("conv-3.json"), "{not json").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();

        let mut listed = list(&dir);
        listed.sort();
        assert_eq!(
            listed,
            vec![
                ("conv-1".to_owned(), "first".to_owned()),
                ("conv-2".to_owned(), "second".to_owned()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_missing_dir_is_empty() {
        assert!(list(&temp_dir("missing-nope")).is_empty());
    }

    #[test]
    fn load_latest_picks_the_newest_and_skips_corrupt_files() {
        let dir = temp_dir("latest");
        save(&record("conv-old", "old", "2026-11-04T09:00:00Z"), &dir).unwrap();
        save(&record("conv-new", "new", "2026-11-04T12:00:00Z"), &dir).unwrap();
        std::fs::write(dir.join("conv-bad.json"), "{corrupt").unwrap();

        let latest = load_latest(&dir).expect("a record");
        assert_eq!(latest.id, "conv-new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_latest_missing_dir_is_none() {
        assert!(load_latest(&temp_dir("missing-latest")).is_none());
    }

    fn state_with_user(text: &str) -> ConversationState {
        let mut state = ConversationState::new("conv-t", "You are Basher.");
        state.push_user(text);
        state
    }

    #[test]
    fn auto_title_is_the_first_user_message() {
        let mut state = state_with_user("what is the load average");
        state.push_user("a second question");
        assert_eq!(auto_title(&state), "what is the load average");
    }

    #[test]
    fn auto_title_collapses_whitespace() {
        let state = state_with_user("  what's   the\t\tweather  in Reykjavik? ");
        assert_eq!(auto_title(&state), "what's the weather in Reykjavik?");
    }

    #[test]
    fn auto_title_strips_shell_noise() {
        let state = state_with_user("bash: frobnicate: command not found");
        assert_eq!(auto_title(&state), "frobnicate");
        let state = state_with_user("zsh: no such file: thing");
        assert_eq!(auto_title(&state), "zsh: no such file: thing");
        let state = state_with_user("$ what is the weather");
        assert_eq!(auto_title(&state), "what is the weather");
        let state = state_with_user("frobnicate: command not found");
        assert_eq!(auto_title(&state), "frobnicate");
    }

    #[test]
    fn auto_title_truncates_long_input() {
        let long = format!("a {}", "b".repeat(120));
        let title = auto_title(&state_with_user(&long));
        assert!(title.ends_with('…'));
        // 48 chars + the ellipsis.
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS + 1);
        assert!(title.starts_with("a bbbb"));
    }

    #[test]
    fn auto_title_truncation_does_not_leave_a_trailing_space() {
        // 49 words of "a": the 48-char cut lands mid-word on "a a a…".
        let long = "a ".repeat(49);
        let title = auto_title(&state_with_user(long.trim_end()));
        assert!(title.ends_with('…'));
        assert!(!title.ends_with(" …"));
    }

    #[test]
    fn auto_title_fallback_without_a_user_message() {
        let state = ConversationState::new("conv-x", "You are Basher.");
        assert_eq!(
            auto_title(&state),
            crate::i18n::t("persistence-ai-conversation")
        );
    }

    #[test]
    fn commands_are_derived_from_the_buffer() {
        let mut state = state_with_user("list the files");
        state.push_assistant_with_tool_calls(
            "",
            vec![
                ToolCallRecord::function("c1", "run_command", r#"{"command":"ls -la"}"#),
                ToolCallRecord::function("c2", "read_file", r#"{"path":"a.txt"}"#),
            ],
        );
        state.push_tool("c1", "total 3\nfiles");
        state.push_tool("c2", "the user declined to run this command");

        let commands = commands_from_buffer(state.buffer());
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].name, "run_command");
        assert_eq!(commands[0].args, r#"{"command":"ls -la"}"#);
        assert_eq!(commands[0].ok, Some(true));
        assert_eq!(commands[1].name, "read_file");
        assert_eq!(commands[1].ok, Some(false));
    }

    #[test]
    fn commands_without_results_stay_none() {
        let mut state = state_with_user("go");
        state.push_assistant_with_tool_calls(
            "",
            vec![ToolCallRecord::function(
                "c1",
                "run_command",
                r#"{"command":"sleep 1"}"#,
            )],
        );
        let commands = commands_from_buffer(state.buffer());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].ok, None);
    }

    #[test]
    fn record_from_state_carries_the_full_history_and_metadata() {
        let mut state = state_with_user("hello agent");
        state.push_assistant("hi");
        let r = record_from_state(
            &state,
            "2026-11-04T10:00:00Z",
            "gpt-4o",
            true,
            Some("/dev/api"),
            &[],
        );
        assert_eq!(r.id, "conv-t");
        assert_eq!(r.title, "hello agent");
        assert_eq!(r.model, "gpt-4o");
        assert!(r.read_only);
        assert_eq!(r.started_at, "2026-11-04T10:00:00Z");
        assert_eq!(r.cwd, Some("/dev/api".to_owned()));
        assert!(!r.updated_at.is_empty());
        assert_eq!(
            r.messages,
            vec![
                ChatMessage::user("hello agent"),
                ChatMessage::assistant("hi"),
            ]
        );
        assert!(r.commands.is_empty());
    }

    #[test]
    fn record_without_a_cwd_key_loads_as_none() {
        // A record saved before task 020 has no `cwd` key at all.
        let dir = temp_dir("no-cwd");
        let json = r#"{
            "id": "conv-old",
            "title": "old style",
            "started_at": "2026-11-01T08:00:00Z",
            "updated_at": "2026-11-01T08:05:00Z",
            "model": "gpt-4o",
            "read_only": false,
            "messages": [],
            "commands": []
        }"#;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("conv-old.json"), json).unwrap();
        let loaded = read_one(&dir.join("conv-old.json")).expect("it loads");
        assert_eq!(loaded.id, "conv-old");
        assert_eq!(loaded.cwd, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cwd_round_trips_through_save() {
        let dir = temp_dir("cwd-round-trip");
        let r = record_with_cwd(
            "conv-1",
            "a title",
            "2026-11-04T10:00:00Z",
            Some("/dev/api"),
        );
        save(&r, &dir).unwrap();
        let loaded = read_one(&dir.join("conv-1.json")).expect("it loads");
        assert_eq!(loaded, r);
        assert_eq!(loaded.cwd.as_deref(), Some("/dev/api"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn afk_windows_round_trip_through_the_record() {
        use crate::ai::session::AfkWindow;
        let windows = vec![
            AfkWindow {
                entered: "2026-11-07T09:00:00Z".to_owned(),
                exited: Some("2026-11-07T09:05:00Z".to_owned()),
            },
            AfkWindow {
                entered: "2026-11-07T09:10:00Z".to_owned(),
                exited: None, // an episode cut off mid-turn
            },
        ];
        let state = state_with_user("hello");
        let r = record_from_state(&state, "2026-11-07T08:00:00Z", "m", false, None, &windows);
        let dir = temp_dir("afk-windows");
        save(&r, &dir).unwrap();
        let loaded = read_one(&dir.join(format!("{}.json", r.id))).expect("it loads");
        assert_eq!(loaded.afk_windows, windows);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_without_afk_windows_key_loads_as_empty() {
        // A record saved before task 025 has no `afk_windows` key at all.
        let dir = temp_dir("no-afk-windows");
        let json = r#"{
            "id": "conv-old-afk",
            "title": "old style",
            "started_at": "2026-11-01T08:00:00Z",
            "updated_at": "2026-11-01T08:05:00Z",
            "model": "gpt-4o",
            "read_only": false,
            "messages": [],
            "commands": []
        }"#;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("conv-old-afk.json"), json).unwrap();
        let loaded = read_one(&dir.join("conv-old-afk.json")).expect("it loads");
        assert!(loaded.afk_windows.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn set_mtime(path: &Path, secs: i64) {
        let time = filetime::FileTime::from_unix_time(secs, 0);
        filetime::set_file_mtime(path, time).unwrap();
    }

    #[test]
    fn list_sessions_orders_by_mtime_newest_first_and_skips_corrupt() {
        let dir = temp_dir("list-sessions");
        save(&record("conv-a", "alpha", "2026-11-04T10:00:00Z"), &dir).unwrap();
        save(&record("conv-b", "beta", "2026-11-04T11:00:00Z"), &dir).unwrap();
        save(
            &record_with_cwd("conv-c", "gamma", "2026-11-04T12:00:00Z", Some("/dev/c")),
            &dir,
        )
        .unwrap();
        // File mtime, NOT `updated_at`, drives the picker order.
        set_mtime(&dir.join("conv-a.json"), 1_000);
        set_mtime(&dir.join("conv-b.json"), 3_000);
        set_mtime(&dir.join("conv-c.json"), 2_000);
        std::fs::write(dir.join("conv-bad.json"), "{corrupt").unwrap();

        let items = list_sessions(&dir);
        assert_eq!(
            items
                .iter()
                .map(|i| i.record.id.as_str())
                .collect::<Vec<_>>(),
            vec!["conv-b", "conv-c", "conv-a"]
        );
        assert!(items[0].mtime.is_some());
        assert_eq!(items[0].record.cwd.as_deref(), None);
        assert_eq!(items[1].record.cwd.as_deref(), Some("/dev/c"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_sessions_missing_dir_is_empty() {
        assert!(list_sessions(&temp_dir("missing-list")).is_empty());
    }

    #[test]
    fn state_from_record_round_trips_every_message_kind() {
        let mut state = ConversationState::new("conv-resume", "You are Basher.");
        state.push_user("fix the flaky auth test");
        state.push_assistant("On it — running the suite.");
        state.push_assistant_with_tool_calls(
            "",
            vec![ToolCallRecord::function(
                "c1",
                "run_command",
                r#"{"command":"cargo test"}"#,
            )],
        );
        state.push_tool("c1", "test result: ok. 38 passed; 0 failed");

        let record = record_from_state(
            &state,
            "2026-11-04T10:00:00Z",
            "gpt-4o",
            true,
            Some("/dev/api"),
            &[],
        );
        let restored = state_from_record(&record, "a fresh system prompt", 128_000);
        assert_eq!(restored.session_id, "conv-resume");
        assert_eq!(restored.system_prompt, "a fresh system prompt");
        assert_eq!(restored.context_size, 128_000);
        assert_eq!(restored.messages().len(), 4);
        assert_eq!(
            restored.messages()[0],
            ChatMessage::user("fix the flaky auth test")
        );
        assert_eq!(
            restored.messages()[1],
            ChatMessage::assistant("On it — running the suite.")
        );
        assert_eq!(restored.messages()[2].tool_calls.as_ref().unwrap().len(), 1);
        assert_eq!(restored.messages()[3].role, ChatRole::Tool);
        assert_eq!(restored.messages()[3].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(
            restored.messages()[3].content,
            "test result: ok. 38 passed; 0 failed"
        );
    }

    #[test]
    fn the_rolling_summary_round_trips_through_the_record() {
        use crate::agent::ConversationState;
        let mut state = ConversationState::new("conv-s", "sp").with_context_size(64);
        state.push_message(ChatMessage::user("old question"));
        state.push_message(ChatMessage::assistant("old answer"));
        state.rolling_summary = Some("the folded history".to_owned());
        let saved = record_from_state(&state, "2026-11-07T10:00:00Z", "m", false, None, &[]);
        assert_eq!(saved.summary.as_deref(), Some("the folded history"));
        let restored = state_from_record(&saved, "sp", 64);
        assert_eq!(
            restored.rolling_summary.as_deref(),
            Some("the folded history")
        );
        // A pre-compaction record (no summary key) loads as None.
        let plain = record("conv-p", "t", "2026-11-07T10:00:00Z");
        let restored_plain = state_from_record(&plain, "sp", 64);
        assert!(restored_plain.rolling_summary.is_none());
    }

    #[test]
    fn state_from_record_with_an_empty_history() {
        let record = record("conv-empty", "AI conversation", "2026-11-04T10:00:00Z");
        let record = SessionRecord {
            messages: Vec::new(),
            ..record
        };
        let restored = state_from_record(&record, "sp", 64);
        assert_eq!(restored.session_id, "conv-empty");
        assert!(restored.messages().is_empty());
    }

    #[test]
    fn full_history_sidecar_round_trips() {
        let dir = temp_dir("sidecar");
        let span = vec![
            ChatMessage::user("old question"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"ls"}"#,
                )],
            ),
            ChatMessage::tool("c1", "total 0"),
        ];
        append_full_history(&dir, "conv-1", &span).unwrap();
        // A second compaction appends to the same file.
        append_full_history(&dir, "conv-1", &[ChatMessage::user("older question")]).unwrap();
        // Read the sidecar back line by line, in append order.
        let raw = std::fs::read_to_string(full_history_path("conv-1", &dir)).unwrap();
        let back: Vec<ChatMessage> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            back,
            vec![
                ChatMessage::user("old question"),
                span[1].clone(),
                span[2].clone(),
                ChatMessage::user("older question"),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_history_is_invisible_to_the_session_lists() {
        let dir = temp_dir("sidecar-invisible");
        save(&record("conv-1", "t", "2026-11-04T10:00:00Z"), &dir).unwrap();
        append_full_history(&dir, "conv-1", &[ChatMessage::user("x")]).unwrap();
        let mut listed = list(&dir);
        listed.sort();
        assert_eq!(listed, vec![("conv-1".to_owned(), "t".to_owned())]);
        let items = list_sessions(&dir);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].record.id, "conv-1");
        let latest = load_latest(&dir).expect("the record");
        assert_eq!(latest.id, "conv-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_full_history_writes_one_json_line_per_message() {
        let dir = temp_dir("sidecar-lines");
        append_full_history(
            &dir,
            "conv-1",
            &[ChatMessage::user("first"), ChatMessage::assistant("second")],
        )
        .unwrap();
        let raw = std::fs::read_to_string(full_history_path("conv-1", &dir)).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: ChatMessage = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first, ChatMessage::user("first"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_full_history_empty_slice_is_a_noop() {
        let dir = temp_dir("sidecar-noop");
        append_full_history(&dir, "conv-1", &[]).unwrap();
        assert!(!full_history_path("conv-1", &dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sessions_dir_is_under_the_config_dir() {
        let Some(dir) = sessions_dir() else {
            return; // no config dir in this environment
        };
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        assert_eq!(name, "sessions");
        assert_eq!(
            dir.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("basher")
        );
    }
}
