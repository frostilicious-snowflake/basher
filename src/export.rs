//! Transcript export (task 024): render the current session as a shareable
//! Markdown artifact.
//!
//! `:export` writes `~/basher-session-<yyyymmdd-hhmmss>.md` (home via the
//! `dirs` seam, never an inline `~`); `:export clip` copies the same content
//! to the clipboard through [`crate::clipboard::copy`] — the OSC 52 escape on
//! the app's own stdout, plus the platform pasteboard where one exists
//! (DC-075, DC-109).
//!
//! The builders are pure and unit-testable; the only I/O seams are
//! [`write_file`] and the clipboard payload construction. Privacy (DC-024):
//! the export never includes privacy-redacted snapshot contents — tool
//! outputs whose command touches a journal-redacted path are replaced with
//! `(redacted)`, and journal lines that carried redacted files are noted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::agent::ConversationState;
use crate::ai::persistence::SessionRecord;
use crate::journal::Record;
use crate::llm::{ChatMessage, ChatRole, ToolCallRecord};

/// The maximum number of output lines shown in the export (longer outputs
/// are trimmed with a `… N more lines` note).
pub const OUTPUT_MAX_LINES: usize = 20;

/// The OSC 52 clipboard payload cap, in bytes. Terminals reliably handle a
/// few KiB; above the cap the user is pointed at `:export file`.
pub const CLIPBOARD_MAX_BYTES: usize = 100 * 1024;

/// Everything needed to render one transcript: the conversation's metadata
/// and full message history (a live state or a persisted record).
#[derive(Debug, Clone)]
pub struct ExportSource {
    /// A short title (the first user message, cleaned).
    pub title: String,
    /// When the conversation started (UTC, RFC 3339). The single time
    /// anchor of the transcript: messages carry no per-turn timestamps, so
    /// every turn heading uses this moment.
    pub started_at: String,
    /// The model the conversation ran with.
    pub model: String,
    /// Whether the conversation was in read-only mode.
    pub read_only: bool,
    /// The full message history (render source).
    pub messages: Vec<ChatMessage>,
}

impl ExportSource {
    /// Build a source from a live conversation.
    #[must_use]
    pub fn from_state(
        state: &ConversationState,
        started_at: &str,
        model: &str,
        read_only: bool,
    ) -> Self {
        Self {
            title: crate::ai::persistence::auto_title(state),
            started_at: started_at.to_owned(),
            model: model.to_owned(),
            read_only,
            messages: state.buffer().messages().to_vec(),
        }
    }

    /// Build a source from a persisted record (the file fallback when no
    /// live conversation exists).
    #[must_use]
    pub fn from_record(record: &SessionRecord) -> Self {
        Self {
            title: record.title.clone(),
            started_at: record.started_at.clone(),
            model: record.model.clone(),
            read_only: record.read_only,
            messages: record.messages.clone(),
        }
    }
}

/// The first 19 characters of an RFC 3339 timestamp (second precision).
/// RFC 3339 strings with the same UTC offset sort lexicographically at this
/// precision even when one carries fractional seconds and the other does
/// not (a `.` sorts before a `Z`).
fn second_prefix(ts: &str) -> &str {
    &ts[..ts.len().min(19)]
}

/// One `HH:MM` time-of-day from an RFC 3339 timestamp; the raw string when
/// it does not parse (never fatal).
#[must_use]
pub fn human_time(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|_| rfc3339.to_owned())
}

/// Collapse whitespace to single spaces and truncate to `max` characters
/// with an ellipsis (headings and one-line summaries stay on one line).
fn one_line(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

/// The first non-empty line of a tool output, collapsed to one line.
fn first_line(text: &str) -> String {
    one_line(
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim(),
        120,
    )
}

/// The `command` argument of a `run_command` tool call, when the arguments
/// parse as JSON carrying a string `command` field.
fn command_from_args(name: &str, arguments: &str) -> Option<String> {
    if name != "run_command" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    value.get("command")?.as_str().map(str::to_owned)
}

/// Heuristic: does a tool result look like a failure? Mirrors the
/// persistence layer (the wire format carries no status flag): the known
/// failure message prefixes (declined approval, read-only refusal,
/// dispatch failure, stop) are matched — plus a non-zero exit code in a
/// `run_command` outcome (`status: … (exit N)`).
fn looks_failed(output: &str) -> bool {
    let output = output.trim_start();
    if output.starts_with("the user declined")
        || output.starts_with("read-only mode is on")
        || output.starts_with("the run was stopped")
        || (output.starts_with("tool '") && output.contains("failed"))
    {
        return true;
    }
    if let Some(rest) = output.strip_prefix("process:") {
        for line in rest.lines() {
            if line.starts_with("status:") {
                let Some(exit) = line
                    .split("(exit ")
                    .nth(1)
                    .and_then(|s| s.split(')').next())
                else {
                    return false;
                };
                if let Ok(code) = exit.parse::<i64>() {
                    return code != 0;
                }
                return false;
            }
        }
    }
    false
}

/// The command's own output within a `run_command` outcome: the
/// `process: …` / `status: …` header lines are noise in the artifact and
/// are dropped. Non-outcome results are returned unchanged.
fn command_output(result: &str) -> &str {
    let mut lines = result.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return result;
    };
    if !first.starts_with("process:") {
        return result;
    }
    let mut offset = first.len();
    for line in lines {
        offset += line.len();
        if line.starts_with("status:") {
            break;
        }
    }
    &result[offset.min(result.len())..]
}

/// The approval/status line for a tool call that has a result: `approved`
/// for anything that ran, the specific refusal words otherwise.
fn approval_status(result: Option<&str>) -> Option<String> {
    let output = result?.trim_start();
    if output.starts_with("the user declined") {
        Some(crate::i18n::t("export-declined"))
    } else if output.starts_with("read-only mode is on") {
        Some(crate::i18n::t("export-read-only"))
    } else if output.starts_with("the run was stopped") {
        Some(crate::i18n::t("export-stopped"))
    } else {
        Some(crate::i18n::t("export-approved"))
    }
}

/// Render one journal record as a transcript line. Lines that carried
/// privacy-redacted files get a `(redacted)` note (DC-024).
fn push_journal_line(out: &mut String, rec: &Record) {
    let note = if rec.redacted.is_empty() {
        String::new()
    } else {
        crate::i18n::t("export-redacted")
    };
    out.push_str(&format!("- $ {}{}\n", one_line(&rec.line, 120), note));
}

/// Render one tool step: the command line, its approval status, its
/// one-line result marker, and (for long `run_command` outputs) a fenced
/// block trimmed to [`OUTPUT_MAX_LINES`] lines. Tool outputs whose command
/// touches a privacy-redacted path are replaced with `(redacted)` (DC-024).
fn push_tool_step(
    out: &mut String,
    call: &ToolCallRecord,
    result: Option<&str>,
    redacted: &[&str],
) {
    let Some(command) = command_from_args(&call.function.name, &call.function.arguments) else {
        // A non-shell tool: name + raw arguments, plus a result marker.
        out.push_str(&format!(
            "- ⚙ {}({})\n",
            call.function.name, call.function.arguments
        ));
        if let Some(output) = result {
            let marker = if looks_failed(output) { "✗" } else { "✓" };
            out.push_str(&format!("  - {marker} {}\n", first_line(output)));
        }
        return;
    };

    out.push_str(&format!("- $ {command}\n"));
    if let Some(status) = approval_status(result) {
        out.push_str(&format!("  - ⚙ {status}\n"));
    }
    let Some(output) = result.filter(|o| !o.trim().is_empty()) else {
        return;
    };
    if redacted.iter().any(|path| command.contains(path)) {
        // The command touched a privacy-redacted file: its output must not
        // leak the file's contents into the artifact.
        out.push_str("  - (redacted)\n");
        return;
    }
    // The command's own output (the process/status header is noise).
    let body = command_output(output).trim_start();
    if looks_failed(output) {
        out.push_str(&format!("  - ✗ {}\n", first_line(body)));
    } else {
        out.push_str(&format!("  - ✓ {}\n", first_line(body)));
    }
    let lines: Vec<&str> = body.lines().collect();
    if lines.len() > OUTPUT_MAX_LINES {
        let more = lines.len() - OUTPUT_MAX_LINES;
        out.push_str("\n```\n");
        for line in &lines[..OUTPUT_MAX_LINES] {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n```\n",
            crate::i18n::ta("export-more-more-lines", &[("more", format!("{more}"))])
        ));
    }
}

/// Render the conversation turns: a `## HH:MM ask: "…"` heading per user
/// message, the tool steps of each assistant turn, and the AI answer
/// paragraphs (emitted as-is — the model's markdown stays readable).
fn push_turns(out: &mut String, source: &ExportSource, redacted: &[&str]) {
    // Pair tool results with the calls they answer.
    let mut results: HashMap<&str, &str> = HashMap::new();
    for message in &source.messages {
        if message.role == ChatRole::Tool {
            if let Some(call_id) = &message.tool_call_id {
                results.insert(call_id, &message.content);
            }
        }
    }

    let time = human_time(&source.started_at);
    for message in &source.messages {
        match message.role {
            ChatRole::User => {
                out.push_str(&format!(
                    "\n{}\n",
                    crate::i18n::ta(
                        "export-time-ask",
                        &[
                            ("time", format!("{time}")),
                            ("arg1", one_line(&message.content, 80))
                        ]
                    )
                ));
            }
            ChatRole::Assistant => {
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        push_tool_step(out, call, results.get(call.id.as_str()).copied(), redacted);
                    }
                }
                if !message.content.trim().is_empty() {
                    out.push('\n');
                    out.push_str(message.content.trim());
                    out.push('\n');
                }
            }
            ChatRole::System | ChatRole::Tool => {}
        }
    }
}

/// Render the full transcript as Markdown: the session header, the
/// journal lines that predate the conversation, the conversation turns,
/// and the journal lines after it. `journal` may be empty (journal off —
/// the transcript is then the AI turns only).
#[must_use]
pub fn transcript_markdown(source: &ExportSource, journal: &[Record]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Basher session: {}\n\n", source.title));
    out.push_str(&format!(
        "{}\n",
        crate::i18n::ta("export-model", &[("arg1", format!("{}", source.model))])
    ));
    out.push_str(&format!(
        "{}\n",
        crate::i18n::ta(
            "export-started",
            &[("arg1", format!("{}", source.started_at))]
        )
    ));
    if source.read_only {
        out.push_str(&format!("{}\n", crate::i18n::t("export-mode-read-only")));
    }

    // The privacy-redacted paths across the journal (DC-024): their
    // contents must not appear in the artifact.
    let redacted: Vec<&str> = journal
        .iter()
        .flat_map(|rec| rec.redacted.iter().map(String::as_str))
        .collect();

    // Journal lines that predate the conversation start.
    let pre: Vec<&Record> = journal
        .iter()
        .filter(|rec| second_prefix(&rec.ts) < second_prefix(&source.started_at))
        .collect();
    if !pre.is_empty() {
        out.push_str("\n## Before the conversation\n\n");
        for rec in pre {
            push_journal_line(&mut out, rec);
        }
    }

    push_turns(&mut out, source, &redacted);

    // Journal lines from the conversation start onward.
    let post: Vec<&Record> = journal
        .iter()
        .filter(|rec| second_prefix(&rec.ts) >= second_prefix(&source.started_at))
        .collect();
    if !post.is_empty() {
        out.push_str("\n## After the conversation\n\n");
        for rec in post {
            push_journal_line(&mut out, rec);
        }
    }

    out
}

/// The standard base64 alphabet (RFC 4648).
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode bytes as base64 (RFC 4648, with padding) — a tiny encoder so the
/// OSC 52 path needs no external dependency.
fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_ALPHABET[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// The OSC 52 clipboard payload for `text` (`ESC ] 52 ; c ; <base64> BEL`),
/// or `None` when the text exceeds [`CLIPBOARD_MAX_BYTES`] (terminals
/// silently drop oversized clipboard sets — the caller then points the
/// user at the file export).
#[must_use]
pub fn osc52_clipboard(text: &str) -> Option<String> {
    if text.len() > CLIPBOARD_MAX_BYTES {
        return None;
    }
    Some(format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes())))
}

/// The export file path for `now`: `~/basher-session-<yyyymmdd-hhmmss>.md`
/// (home via the `dirs` seam). `None` when no home directory is
/// resolvable.
#[must_use]
pub fn export_path(now: chrono::DateTime<chrono::Local>) -> Option<PathBuf> {
    dirs::home_dir()
        .map(|home| home.join(format!("basher-session-{}.md", now.format("%Y%m%d-%H%M%S"))))
}

/// Write the transcript to `path`.
pub fn write_file(path: &Path, markdown: &str) -> std::io::Result<()> {
    std::fs::write(path, markdown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Author;
    use crate::llm::ChatMessage;

    fn source(messages: Vec<ChatMessage>) -> ExportSource {
        ExportSource {
            title: "fix flaky test".to_owned(),
            started_at: "2026-11-07T14:02:00Z".to_owned(),
            model: "gpt-4o".to_owned(),
            read_only: false,
            messages,
        }
    }

    fn record(ts: &str, line: &str, redacted: Vec<&str>) -> Record {
        Record {
            ts: ts.to_owned(),
            session: "basher-1".to_owned(),
            cwd: None,
            line: line.to_owned(),
            author: Author::Human,
            tracked: Vec::new(),
            partial: false,
            redacted: redacted.into_iter().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn markdown_shape_from_a_fixture_session() {
        let source = source(vec![
            ChatMessage::user("fix the flaky test"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"pytest tests/auth -x"}"#,
                )],
            ),
            ChatMessage::tool(
                "c1",
                "process: 7\nstatus: completed (exit 1)\n\n3 failed\n1 passed",
            ),
            ChatMessage::assistant("The flaky test was a race condition."),
        ]);

        let md = transcript_markdown(&source, &[]);
        assert!(md.starts_with("# Basher session: fix flaky test\n\n"));
        assert!(md.contains("- **Model**: `gpt-4o`"));
        assert!(md.contains("- **Started**: 2026-11-07T14:02:00Z"));
        assert!(md.contains("## 14:02 ask: \"fix the flaky test\""));
        assert!(md.contains("- $ pytest tests/auth -x"));
        assert!(md.contains("  - ⚙ approved"));
        assert!(md.contains("  - ✗ 3 failed"));
        // The process/status header stays out of the artifact.
        assert!(!md.contains("process: 7"));
        assert!(!md.contains("status: completed"));
        assert!(md.contains("The flaky test was a race condition."));
        // No journal: no before/after sections.
        assert!(!md.contains(&crate::i18n::t("export-before-the-conversation")));
        assert!(!md.contains(&crate::i18n::t("export-after-the-conversation")));
    }

    #[test]
    fn long_tool_output_is_trimmed_to_20_lines() {
        let output: Vec<String> = (1..=25).map(|i| format!("line-{i}")).collect();
        let source = source(vec![
            ChatMessage::user("run it"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"make test"}"#,
                )],
            ),
            ChatMessage::tool("c1", output.join("\n")),
        ]);

        let md = transcript_markdown(&source, &[]);
        assert!(md.contains("line-1"));
        assert!(md.contains("line-20"));
        assert!(!md.contains("line-25"), "output past the cap leaked: {md}");
        assert!(md.contains("… 5 more lines"));
        // The fenced block carries exactly the capped lines.
        let fence: Vec<&str> = md.lines().filter(|l| l.starts_with("line-")).collect();
        assert_eq!(fence.len(), OUTPUT_MAX_LINES);
    }

    #[test]
    fn short_tool_output_has_no_fenced_block() {
        let source = source(vec![
            ChatMessage::user("ls"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"ls"}"#,
                )],
            ),
            ChatMessage::tool("c1", "a.txt\nb.txt"),
        ]);
        let md = transcript_markdown(&source, &[]);
        assert!(md.contains("  - ✓ a.txt"));
        assert!(!md.contains("```"));
    }

    #[test]
    fn declined_approval_is_rendered() {
        let source = source(vec![
            ChatMessage::user("delete everything"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"rm -rf /"}"#,
                )],
            ),
            ChatMessage::tool("c1", "the user declined to run this command"),
        ]);
        let md = transcript_markdown(&source, &[]);
        assert!(md.contains("  - ⚙ declined"));
        assert!(!md.contains("✓"));
    }

    #[test]
    fn exit_code_drives_the_result_marker() {
        let make = |exit: i64| {
            source(vec![
                ChatMessage::user("run it"),
                ChatMessage::assistant_with_tool_calls(
                    "",
                    vec![ToolCallRecord::function(
                        "c1",
                        "run_command",
                        r#"{"command":"make"}"#,
                    )],
                ),
                ChatMessage::tool(
                    "c1",
                    format!("process: 3\nstatus: completed (exit {exit})\n\nbody-line"),
                ),
            ])
        };
        let ok = transcript_markdown(&make(0), &[]);
        assert!(ok.contains("  - ✓ body-line"));
        let failed = transcript_markdown(&make(2), &[]);
        assert!(failed.contains("  - ✗ body-line"));
    }

    #[test]
    fn non_run_command_tools_render_as_gear_lines() {
        let source = source(vec![
            ChatMessage::user("search"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "web_search",
                    r#"{"query":"rust async"}"#,
                )],
            ),
            ChatMessage::tool("c1", "10 results found"),
        ]);
        let md = transcript_markdown(&source, &[]);
        assert!(md.contains("- ⚙ web_search({\"query\":\"rust async\"})"));
        assert!(md.contains("  - ✓ 10 results found"));
    }

    #[test]
    fn journal_lines_interleave_chronologically() {
        let source = source(vec![
            ChatMessage::user("hello"),
            ChatMessage::assistant("hi"),
        ]);
        let journal = [
            record("2026-11-07T14:00:00Z", "cd src", Vec::new()),
            record("2026-11-07T14:01:30Z", "git status", Vec::new()),
            record("2026-11-07T14:05:00Z", "make test", Vec::new()),
            record("2026-11-07T14:06:00Z", "rm .env", vec!["/work/.env"]),
        ];

        let md = transcript_markdown(&source, &journal);
        let before = md
            .find(&crate::i18n::t("export-before-the-conversation"))
            .expect("before section");
        let ask = md.find("## 14:02 ask:").expect("turn heading");
        let after = md
            .find(&crate::i18n::t("export-after-the-conversation"))
            .expect("after section");
        assert!(before < ask && ask < after);
        assert!(md[before..ask].contains("- $ cd src"));
        assert!(md[before..ask].contains("- $ git status"));
        assert!(!md[before..ask].contains("make test"));
        assert!(md[after..].contains("- $ make test"));
        // A line that carried a privacy-redacted file is noted.
        assert!(md[after..].contains("- $ rm .env (redacted)"));
    }

    #[test]
    fn fractional_second_journal_ts_sorts_at_the_right_boundary() {
        // A journal ts in the *same second* as the start (with fractional
        // seconds) belongs to the post section, not pre.
        let source = source(vec![ChatMessage::user("hi")]);
        let journal = [record(
            "2026-11-07T14:02:00.500Z",
            "echo same-second",
            Vec::new(),
        )];
        let md = transcript_markdown(&source, &journal);
        assert!(!md.contains("## Before the conversation"));
        assert!(md.contains("## After the conversation"));
        assert!(md.contains("- $ echo same-second"));
    }

    #[test]
    fn redacted_tool_output_is_hidden() {
        let source = source(vec![
            ChatMessage::user("show me the env"),
            ChatMessage::assistant_with_tool_calls(
                "",
                vec![ToolCallRecord::function(
                    "c1",
                    "run_command",
                    r#"{"command":"cat /work/.env"}"#,
                )],
            ),
            ChatMessage::tool("c1", "SECRET=topsecret"),
        ]);
        let journal = [record(
            "2026-11-07T14:03:00Z",
            "cat /work/.env",
            vec!["/work/.env"],
        )];

        let md = transcript_markdown(&source, &journal);
        assert!(!md.contains("topsecret"), "redacted content leaked: {md}");
        assert!(md.contains(&crate::i18n::t("export-redacted-2")));
    }

    #[test]
    fn osc52_payload_is_the_escape_plus_base64() {
        assert_eq!(
            osc52_clipboard("hello").as_deref(),
            Some("\x1b]52;c;aGVsbG8=\x07")
        );
        assert_eq!(osc52_clipboard("").as_deref(), Some("\x1b]52;c;\x07"));
    }

    #[test]
    fn osc52_refuses_payloads_over_the_cap() {
        let big = "a".repeat(CLIPBOARD_MAX_BYTES + 1);
        assert!(osc52_clipboard(&big).is_none());
        // Exactly the cap is allowed.
        let exact = "a".repeat(CLIPBOARD_MAX_BYTES);
        assert!(osc52_clipboard(&exact).is_some());
    }

    #[test]
    fn base64_matches_the_rfc_4648_test_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn export_path_is_in_the_home_dir_with_a_timestamped_name() {
        let Some(path) = export_path(chrono::Local::now()) else {
            return; // no home directory in this environment
        };
        let Some(home) = dirs::home_dir() else {
            panic!("home dir present for the path, absent for the check");
        };
        assert_eq!(path.parent(), Some(home.as_path()));
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        assert!(name.starts_with("basher-session-"), "name: {name}");
        assert!(name.ends_with(".md"), "name: {name}");
    }

    #[test]
    fn write_file_round_trips() {
        let dir = std::env::temp_dir().join(format!(
            "basher-test-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.md");
        write_file(&path, "# hi\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# hi\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn human_time_formats_and_falls_back() {
        assert_eq!(human_time("2026-11-07T14:02:05Z"), "14:02");
        assert_eq!(human_time("2026-11-07T09:05:00+01:00"), "09:05");
        assert_eq!(human_time("not a timestamp"), "not a timestamp");
    }

    #[test]
    fn from_state_and_from_record_carry_the_history() {
        let mut state = ConversationState::new("conv-x", "You are Basher.");
        state.push_user("hello");
        state.push_assistant("hi");
        let from_state = ExportSource::from_state(&state, "2026-11-07T14:02:00Z", "m", false);
        assert_eq!(from_state.messages.len(), 2);
        assert_eq!(from_state.title, "hello");

        let rec = crate::ai::persistence::SessionRecord {
            id: "conv-y".to_owned(),
            title: "t".to_owned(),
            started_at: "2026-11-07T10:00:00Z".to_owned(),
            updated_at: "2026-11-07T10:00:00Z".to_owned(),
            model: "m2".to_owned(),
            read_only: true,
            messages: vec![ChatMessage::user("x")],
            commands: Vec::new(),
            cwd: None,
            summary: None,
            afk_windows: Vec::new(),
        };
        let from_record = ExportSource::from_record(&rec);
        assert!(from_record.read_only);
        assert_eq!(from_record.messages.len(), 1);
    }
}
