//! `undo` — the native undo tool (task 014, DC-024).
//!
//! Lists recent destructive ops from the command journal and restores
//! (undoes) one of them. A restore takes a fresh safety snapshot first
//! (the undo is itself undoable) and is journaled with `author: ai`.
//!
//! The tool is a mutating action: the agent loop routes `restore` calls
//! through the normal approval gate (see [`crate::agent`]), and read-only
//! mode refuses them — checked here as the tool-level guard, with the
//! clear message the card requires.

use serde_json::Value;

use crate::error::AppError;
use crate::journal::restore;
use crate::journal::{Author, Journal};
use crate::tools::{Tool, ToolContext, ToolResult};

/// How many ops the `list` op surfaces.
const LIST_LIMIT: usize = 15;

/// The `undo` tool.
#[derive(Debug, Clone, Copy)]
pub struct UndoTool;

impl UndoTool {
    /// The tool body, split from [`Tool::execute`] so tests can drive it
    /// with an explicit journal (the process-wide journal is a `OnceLock`).
    #[must_use]
    pub fn run(journal: Option<&Journal>, args: &Value, ctx: &ToolContext) -> ToolResult {
        let Some(journal) = journal else {
            return ToolResult::fail(
                "the command journal is not available (is journaling enabled?)",
            );
        };
        match args.get("op").and_then(Value::as_str) {
            Some("list") => list(journal),
            Some("restore") => restore_one(journal, args, ctx),
            Some(other) => {
                ToolResult::fail(format!("unknown op '{other}' — use 'list' or 'restore'"))
            }
            None => ToolResult::fail("missing required argument 'op' ('list' or 'restore')"),
        }
    }
}

/// `op: "list"` — the recent destructive ops, newest first, AI-authored
/// marked.
fn list(journal: &Journal) -> ToolResult {
    let records = restore::load_records(journal.journal_dir());
    let ops = restore::build_ops(&records, LIST_LIMIT);
    if ops.is_empty() {
        return ToolResult::ok("no undoable operations in the journal");
    }
    let mut out = String::new();
    for (i, op) in ops.iter().enumerate() {
        let ai = if op.author == Author::Ai { " [AI]" } else { "" };
        let partial = if op.partial { " (partial)" } else { "" };
        let files = if op.count > 1 {
            format!("{} saves", op.count)
        } else {
            format!(
                "{} file{}",
                op.files.len(),
                if op.files.len() == 1 { "" } else { "s" }
            )
        };
        out.push_str(&format!(
            "{}. [{}] {}  {}  ({}){}{}\n",
            i + 1,
            &op.id[..8],
            op.line,
            op.time,
            files,
            ai,
            partial
        ));
        if !op.has_snapshot() {
            out.push_str("   (no snapshot)\n");
        }
    }
    ToolResult::ok(out)
}

/// `op: "restore"` — resolve the op by 1-based `index` (as shown by
/// `list`) or by `id`, then restore (fresh safety snapshot first, then
/// blobs, then the undo is journaled with `author: ai`).
fn restore_one(journal: &Journal, args: &Value, ctx: &ToolContext) -> ToolResult {
    // Read-only mode (DC-017): a restore rewrites files, so it is refused
    // with a clear message — no prompt, the user must turn the mode off.
    if ctx.read_only {
        return ToolResult::fail(
            "read-only mode is on: undo restore was refused. \
             Ask the user to turn read-only mode off to allow it.",
        );
    }
    let records = restore::load_records(journal.journal_dir());
    let ops = restore::build_ops(&records, LIST_LIMIT);
    let op = match (
        args.get("index").and_then(Value::as_u64),
        args.get("id").and_then(Value::as_str),
    ) {
        (Some(index), _) if index >= 1 => match ops.get(index as usize - 1) {
            Some(op) => op.clone(),
            None => {
                return ToolResult::fail(format!(
                    "no operation #{index} in the journal list (run op='list' first)"
                ))
            }
        },
        (_, Some(id)) => match ops.iter().find(|op| op.id == id || op.id.starts_with(id)) {
            Some(op) => op.clone(),
            None => return ToolResult::fail(format!("no operation with id '{id}'")),
        },
        _ => return ToolResult::fail("restore needs 'index' (1-based, as in 'list') or 'id'"),
    };
    // Task 029: never silently clobber an edit made outside basher. The
    // tool cannot offer the UI's second confirmation, so it refuses and
    // points the user at `:undo` (which shows the warning + diff).
    if ctx.config.tools.journal.verify_external {
        if let restore::Gate::Warn(drift) = restore::gate(&op, true) {
            return ToolResult::fail(format!(
                "restore refused: {} (since {}). The current content no longer \
                 matches what basher last observed — ask the user to review the \
                 change with :undo and confirm the restore there.",
                drift.summary(),
                op.time
            ));
        }
    }
    match restore::restore(journal, &op, Author::Ai) {
        Ok(report) => {
            if report.ok() {
                ToolResult::ok(format!("restored: {}", report.summary()))
            } else {
                ToolResult::fail(format!("restore incomplete: {}", report.summary()))
            }
        }
        Err(message) => ToolResult::fail(message),
    }
}

impl Tool for UndoTool {
    fn name(&self) -> &str {
        "undo"
    }

    fn description(&self) -> &str {
        "Undo recent destructive operations. op='list' shows the journal's \
         recent destructive commands (rm/mv/cp/edits/redirects), newest \
         first, AI-authored marked [AI]. op='restore' with 'index' \
         (1-based, as in list) or 'id' restores the pre-change state of \
         that operation: a fresh safety snapshot is taken first (the undo \
         is itself undoable) and the undo is journaled. Refused in \
         read-only mode."
    }

    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["list", "restore"],
                    "description": "'list' or 'restore'."
                },
                "index": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "1-based index from 'list' (restore only)."
                },
                "id": {
                    "type": "string",
                    "description": "Operation id from 'list' (restore only)."
                }
            },
            "required": ["op"]
        })
    }

    fn execute(&mut self, args: &Value, ctx: &ToolContext) -> Result<ToolResult, AppError> {
        Ok(Self::run(crate::journal::get().as_ref(), args, ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, JournalConfig};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "basher-undo-tool-{}-{nanos}-{name}",
            std::process::id()
        ))
    }

    fn ctx(read_only: bool) -> ToolContext<'static> {
        let mut ctx = ToolContext::new("conv-1", Config::default());
        ctx.read_only = read_only;
        ctx
    }

    /// A journal with one restorable op: `rm f.txt` (f.txt existed).
    fn journal_with_op(name: &str) -> (Journal, std::path::PathBuf) {
        let base = temp_dir(name);
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("f.txt");
        std::fs::write(&file, b"keep me").unwrap();
        journal.process("rm f.txt", Some(work), Author::Human);
        (journal, base)
    }

    #[test]
    fn identity_and_schema() {
        let tool = UndoTool;
        assert_eq!(tool.name(), "undo");
        let params = tool.parameters();
        assert_eq!(params["required"], serde_json::json!(["op"]));
        assert_eq!(
            params["properties"]["op"]["enum"],
            serde_json::json!(["list", "restore"])
        );
    }

    #[test]
    fn list_shows_the_ops_newest_first_with_marks() {
        let (journal, base) = journal_with_op("list");
        // An AI-authored op on top.
        journal.process("rm g.txt", None, Author::Ai);
        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "list"}),
            &ctx(false),
        );
        assert!(result.ok);
        assert!(
            result.output.contains("rm g.txt"),
            "output: {}",
            result.output
        );
        assert!(result.output.contains("[AI]"), "output: {}", result.output);
        assert!(
            result.output.contains("rm f.txt"),
            "output: {}",
            result.output
        );
        // The AI op (newest) is listed first.
        assert!(result.output.find("rm g.txt").unwrap() < result.output.find("rm f.txt").unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_by_index_recovers_the_file() {
        let (journal, base) = journal_with_op("restore-idx");
        let work = base.join("work");
        let file = work.join("f.txt");
        std::fs::remove_file(&file).unwrap();

        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "index": 1}),
            &ctx(false),
        );
        assert!(result.ok, "output: {}", result.output);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_by_id_recovers_the_file() {
        let (journal, base) = journal_with_op("restore-id");
        let file = base.join("work/f.txt");
        std::fs::remove_file(&file).unwrap();

        // The id is the first 8 chars shown by 'list'.
        let list = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "list"}),
            &ctx(false),
        );
        let id: String = list
            .output
            .chars()
            .skip_while(|&c| c != '[')
            .skip(1)
            .take(8)
            .collect();
        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "id": id}),
            &ctx(false),
        );
        assert!(result.ok, "output: {}", result.output);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_in_read_only_is_refused_with_a_clear_message() {
        let (journal, _base) = journal_with_op("read-only");
        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "index": 1}),
            &ctx(true),
        );
        assert!(!result.ok);
        assert!(
            result.output.contains("read-only"),
            "output: {}",
            result.output
        );
        assert!(
            result.output.contains("refused"),
            "output: {}",
            result.output
        );
    }

    #[test]
    fn restore_without_a_journal_is_a_failed_result() {
        let result = UndoTool::run(
            None,
            &serde_json::json!({"op": "restore", "index": 1}),
            &ctx(false),
        );
        assert!(!result.ok);
        assert!(
            result.output.contains("journal"),
            "output: {}",
            result.output
        );
    }

    #[test]
    fn bad_ops_are_failed_results() {
        let (journal, _base) = journal_with_op("bad-ops");
        let r = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "nuke"}),
            &ctx(false),
        );
        assert!(!r.ok && r.output.contains("unknown op"));
        let r = UndoTool::run(Some(&journal), &serde_json::json!({}), &ctx(false));
        assert!(!r.ok && r.output.contains("missing required argument 'op'"));
        let r = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore"}),
            &ctx(false),
        );
        assert!(!r.ok && r.output.contains("index"));
        let r = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "index": 99}),
            &ctx(false),
        );
        assert!(!r.ok && r.output.contains("no operation #99"));
    }

    /// Task 029: the AI tool cannot offer the UI's second confirmation, so
    /// a drifted restore is refused and points the user at `:undo`.
    #[test]
    fn restore_refuses_a_file_edited_outside_basher() {
        let base = temp_dir("drift");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("f.txt");
        std::fs::write(&file, b"v1").unwrap();
        journal.process("echo v2 > f.txt", Some(work), Author::Human);
        std::fs::write(&file, b"v2").unwrap();
        journal.fingerprint_previous();
        // An edit outside basher, after the observation.
        std::fs::write(&file, b"v1.5").unwrap();

        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "index": 1}),
            &ctx(false),
        );
        assert!(!result.ok, "output: {}", result.output);
        assert!(
            result.output.contains("refused"),
            "output: {}",
            result.output
        );
        assert!(
            result.output.contains("changed outside basher"),
            "output: {}",
            result.output
        );
        assert!(
            result.output.contains(":undo"),
            "points at the UI: {}",
            result.output
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"v1.5", "nothing written");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: with verification off the tool keeps the old behavior.
    #[test]
    fn restore_with_verify_external_off_ignores_drift() {
        let base = temp_dir("drift-off");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("f.txt");
        std::fs::write(&file, b"v1").unwrap();
        journal.process("echo v2 > f.txt", Some(work), Author::Human);
        std::fs::write(&file, b"v2").unwrap();
        journal.fingerprint_previous();
        std::fs::write(&file, b"v1.5").unwrap();

        let mut config = Config::default();
        config.tools.journal.verify_external = false;
        let mut ctx = ToolContext::new("conv-1", config);
        ctx.read_only = false;
        let result = UndoTool::run(
            Some(&journal),
            &serde_json::json!({"op": "restore", "index": 1}),
            &ctx,
        );
        assert!(result.ok, "output: {}", result.output);
        assert_eq!(std::fs::read(&file).unwrap(), b"v1");
        let _ = std::fs::remove_dir_all(&base);
    }
}
