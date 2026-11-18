//! Fuzzy history picker data (task 019): journal reading, subsequence
//! scoring, scopes, and the PTY insertion bytes.
//!
//! The picker (the `Ctrl+R` overlay in `app.rs`) re-reads the journal file
//! when it opens — a small, bounded read (the journal is pruned at startup,
//! DC-024). Everything here is pure and unit-testable; the only I/O is the
//! file read in [`load`].
//!
//! Exit-code marks: journal records carry **no** exit code (human exit codes
//! land with the future shell-integration card — the card forbids faking
//! them). The one known source today is the persisted AI conversations
//! (`ai::persistence`): the `run_command` tool's `ok` flag, matched by the
//! exact command line. Only AI-authored entries are ever marked.

use std::collections::HashMap;
use std::path::Path;

use crate::ai::persistence::SessionRecord;
use crate::journal::restore::load_records;
use crate::journal::Author;

/// One history entry: a journal record plus its display data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The RFC 3339 timestamp (record order).
    pub ts: String,
    /// Short local time for display (`14:02` today, `MM-DD HH:MM` older,
    /// empty when unparseable — the `:undo` list's format).
    pub time: String,
    /// The per-launch session id the record was written under.
    pub session: String,
    /// The working directory the line ran in (if known).
    pub cwd: Option<String>,
    /// The exact line that reached the shell.
    pub line: String,
    /// Who sent the line to the shell (AI-authored rows are marked `⚙`).
    pub author: Author,
    /// The known exit status (AI-run commands only, from the persisted
    /// conversation's `run_command` `ok` flag); `None` = unknown (the row
    /// carries no mark — never faked).
    pub exit: Option<bool>,
}

/// The picker's scope (task 019): `Tab` cycles global → this-directory →
/// this-session. The monorepo killer feature: the same command in three
/// contexts, one keystroke apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every journaled line.
    Global,
    /// Lines journaled in the shell's current working directory.
    ThisDirectory,
    /// Lines journaled in this launch's session.
    ThisSession,
}

impl Scope {
    /// The next scope in the `Tab` cycle (wraps).
    #[must_use]
    pub fn next(self) -> Scope {
        match self {
            Scope::Global => Scope::ThisDirectory,
            Scope::ThisDirectory => Scope::ThisSession,
            Scope::ThisSession => Scope::Global,
        }
    }

    /// The scope's header label.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Scope::Global => "global".to_owned(),
            Scope::ThisDirectory => crate::i18n::t("mod-this-directory"),
            Scope::ThisSession => crate::i18n::t("mod-this-session"),
        }
    }
}

/// Read the history from `journal_dir`: every record (all sessions),
/// **newest first**, blank lines skipped, torn/corrupt lines skipped (the
/// journal reader's tolerance), with exit marks attached to AI-authored
/// entries from the persisted conversations in `sessions_dir` (when given
/// and present).
#[must_use]
pub fn load(journal_dir: &Path, sessions_dir: Option<&Path>) -> Vec<HistoryEntry> {
    let marks = sessions_dir.map(ai_exit_marks).unwrap_or_default();
    load_records(journal_dir)
        .into_iter()
        .rev()
        .filter(|r| !r.line.trim().is_empty())
        .map(|r| HistoryEntry {
            ts: r.ts.clone(),
            time: display_time(&r.ts),
            session: r.session.clone(),
            cwd: r.cwd.clone(),
            line: r.line.clone(),
            author: r.author,
            exit: (r.author.is_agent())
                .then(|| marks.get(&r.line).copied().flatten())
                .flatten(),
        })
        .collect()
}

/// The known exit statuses of AI-run commands, by exact command line: every
/// persisted conversation's `run_command` record, newest file winning
/// (conversations are re-saved; the latest state is the truth).
fn ai_exit_marks(sessions_dir: &Path) -> HashMap<String, Option<bool>> {
    let mut marks: HashMap<String, Option<bool>> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(sessions_dir) else {
        return marks;
    };
    let mut records: Vec<SessionRecord> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(record) = serde_json::from_str::<SessionRecord>(&raw) {
            records.push(record);
        }
    }
    // Oldest first: later (newer) files overwrite earlier marks.
    records.sort_by(|a, b| a.updated_at.cmp(&b.updated_at));
    for record in records {
        for command in &record.commands {
            if command.name != "run_command" {
                continue;
            }
            if let Some(line) = command_from_args(&command.args) {
                marks.insert(line, command.ok);
            }
        }
    }
    marks
}

/// The `command` field of a `run_command` call's raw JSON arguments.
fn command_from_args(args: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(args).ok()?;
    value.get("command")?.as_str().map(str::to_owned)
}

/// Fuzzy-score `query` against `line` (case-insensitive subsequence).
///
/// The score rewards matches that look *intended*: +1 per matched
/// character, +4 when a character matches at a word boundary (start of the
/// line or after a space / `-` / `/` / `.` / `_` / `:`), +4 when the
/// query's first character matches the line's first character (prefix),
/// and +2 per character that continues a consecutive run. Whitespace in
/// the query is ignored (querying `docker compose` matches `docker
/// compose up -d`). `None` when the query is not a subsequence at all.
#[must_use]
pub fn score(query: &str, line: &str) -> Option<u32> {
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if query.is_empty() {
        return Some(0);
    }
    let line: Vec<char> = line.to_lowercase().chars().collect();
    let mut qi = 0usize;
    let mut total = 0u32;
    let mut prev_matched = false;
    for (i, ch) in line.iter().enumerate() {
        if qi >= query.len() {
            break;
        }
        if *ch == query[qi] {
            total += 1;
            if i == 0 || is_boundary(line[i - 1]) {
                total += 4;
            }
            if qi == 0 && i == 0 {
                total += 4;
            }
            if prev_matched {
                total += 2;
            }
            prev_matched = true;
            qi += 1;
        } else {
            prev_matched = false;
        }
    }
    (qi == query.len()).then_some(total)
}

/// A word-boundary character (the character *before* a match site).
fn is_boundary(ch: char) -> bool {
    matches!(ch, ' ' | '-' | '/' | '.' | '_' | ':')
}

/// Filter and rank entries: scope first, then the fuzzy query (an empty
/// query keeps the scoped order, newest first). Ties on the score keep the
/// most-recent-first order (stable sort on the newest-first input).
#[must_use]
pub fn filter(
    entries: &[HistoryEntry],
    query: &str,
    scope: Scope,
    cwd: Option<&str>,
    session: &str,
) -> Vec<HistoryEntry> {
    let scoped: Vec<&HistoryEntry> = entries
        .iter()
        .filter(|e| match scope {
            Scope::Global => true,
            Scope::ThisDirectory => cwd.is_some_and(|c| e.cwd.as_deref() == Some(c)),
            Scope::ThisSession => e.session == session,
        })
        .collect();
    let query = query.trim();
    if query.is_empty() {
        return scoped.into_iter().cloned().collect();
    }
    let mut scored: Vec<(u32, &HistoryEntry)> = scoped
        .iter()
        .filter_map(|e| score(query, &e.line).map(|s| (s, *e)))
        .collect();
    // Stable: equal scores keep the input (newest-first) order.
    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    scored.into_iter().map(|(_, e)| e.clone()).collect()
}

/// The bytes to write to the PTY to insert a history line at the prompt:
/// readline's kill-line (Ctrl+U) wipes whatever is there, then the line's
/// own bytes; with `run` a trailing CR submits it (the task 018 ghost
/// acceptance pattern).
#[must_use]
pub fn insert_bytes(line: &str, run: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(crate::input::ghost::KILL_LINE.len() + line.len() + 1);
    out.extend_from_slice(crate::input::ghost::KILL_LINE);
    out.extend_from_slice(line.as_bytes());
    if run {
        out.push(b'\r');
    }
    out
}

/// Shorten a cwd for display: under the home directory it shows as
/// `~/…` (home itself as `~`), and a result longer than `max` characters
/// keeps its **tail** (the interesting part of a path) behind an ellipsis.
///
/// The home prefix is matched through path components
/// ([`Path::strip_prefix`]), so the platform's own separator is accepted:
/// `C:\Users\me\dev` shortens to `~/dev` on Windows exactly as
/// `/home/me/dev` does on unix. The remainder is joined with `/`, so the
/// rendered form is identical on every platform, and a path that is not
/// under home is returned unchanged.
#[must_use]
pub fn shorten_cwd(cwd: &str, home: &str, max: usize) -> String {
    let text = if home.is_empty() {
        cwd.to_owned()
    } else {
        match Path::new(cwd).strip_prefix(Path::new(home)) {
            Ok(rest) => {
                let mut tail = String::new();
                for component in rest.components() {
                    if !tail.is_empty() {
                        tail.push('/');
                    }
                    tail.push_str(&component.as_os_str().to_string_lossy());
                }
                if tail.is_empty() {
                    "~".to_owned()
                } else {
                    format!("~/{tail}")
                }
            }
            Err(_) => cwd.to_owned(),
        }
    };
    if text.chars().count() <= max {
        return text;
    }
    let tail: String = text
        .chars()
        .rev()
        .take(max.saturating_sub(1))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

/// A short local time for a record timestamp: `14:02` when it is from
/// today (local), `MM-DD HH:MM` otherwise, empty when unparseable (the
/// `:undo` list's format).
fn display_time(ts: &str) -> String {
    let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) else {
        return String::new();
    };
    let local = dt.with_timezone(&chrono::Local);
    let today = chrono::Local::now().date_naive();
    if local.naive_local().date() == today {
        local.format("%H:%M").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::ai::persistence;
    use crate::config::JournalConfig;
    use crate::journal::Journal;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "basher-test-history-{}-{nanos}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn entry(line: &str, cwd: Option<&str>, session: &str, ts: &str) -> HistoryEntry {
        HistoryEntry {
            ts: ts.to_owned(),
            time: display_time(ts),
            session: session.to_owned(),
            cwd: cwd.map(str::to_owned),
            line: line.to_owned(),
            author: Author::Human,
            exit: None,
        }
    }

    // ---- scoring ----

    #[test]
    fn score_matches_a_plain_subsequence() {
        let s = score("abc", "xabc y").unwrap();
        assert!(s > 0);
    }

    #[test]
    fn score_is_none_when_not_a_subsequence() {
        assert_eq!(score("xyz", "abc"), None);
    }

    #[test]
    fn score_is_case_insensitive() {
        assert_eq!(score("ECHO", "echo hi"), score("echo", "echo hi"));
    }

    #[test]
    fn score_empty_query_is_zero() {
        assert_eq!(score("", "anything"), Some(0));
        assert_eq!(score("   ", "anything"), Some(0));
    }

    #[test]
    fn score_prefix_beats_mid_match() {
        assert!(score("git", "git status") > score("git", "today is gitless"));
    }

    #[test]
    fn score_word_boundary_beats_middled_char() {
        // `do` at a word boundary beats `do` middled in "doc".
        assert!(score("do", "do things") > score("do", "a doc thing"));
    }

    #[test]
    fn score_consecutive_run_beats_scattered() {
        // A contiguous run beats a scattered one (no boundary bonus to
        // offset it: both lines start with a non-boundary 'x').
        assert!(score("abc", "xabc") > score("abc", "xabyzc"));
    }

    #[test]
    fn score_ignores_whitespace_in_the_query() {
        assert_eq!(
            score("docker compose", "docker-compose up -d"),
            Some(score("dockercompose", "docker-compose up -d").unwrap())
        );
    }

    // ---- scopes ----

    #[test]
    fn scope_cycles_global_directory_session() {
        assert_eq!(Scope::Global.next(), Scope::ThisDirectory);
        assert_eq!(Scope::ThisDirectory.next(), Scope::ThisSession);
        assert_eq!(Scope::ThisSession.next(), Scope::Global);
    }

    #[test]
    fn scope_labels() {
        assert_eq!(Scope::Global.label(), "global");
        assert_eq!(
            Scope::ThisDirectory.label(),
            crate::i18n::t("mod-this-directory")
        );
        assert_eq!(
            Scope::ThisSession.label(),
            crate::i18n::t("mod-this-session")
        );
    }

    // ---- filter ----

    #[test]
    fn filter_empty_query_keeps_scoped_newest_first_order() {
        let entries = vec![
            entry("newest", Some("/a"), "s1", "2026-11-07T10:03:00Z"),
            entry("older", Some("/a"), "s1", "2026-11-07T10:02:00Z"),
        ];
        let out = filter(&entries, "", Scope::Global, Some("/a"), "s1");
        assert_eq!(
            out.iter().map(|e| e.line.as_str()).collect::<Vec<_>>(),
            vec!["newest", "older"]
        );
    }

    #[test]
    fn filter_ranks_by_score_and_ties_keep_recency() {
        // Newest first (the order `load` produces).
        let entries = vec![
            entry("docker stop web", None, "s1", "2026-11-07T10:03:00Z"),
            entry("git push", None, "s1", "2026-11-07T10:02:00Z"),
            entry("docker compose up -d", None, "s1", "2026-11-07T10:01:00Z"),
        ];
        // Query `docker`: the two docker lines score (both word-boundary +
        // prefix), git does not match at all.
        let out = filter(&entries, "docker", Scope::Global, None, "s1");
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|e| e.line.starts_with("docker")));
        // Equal scores → the newer line (`docker stop web`) stays on top.
        assert_eq!(out[0].line, "docker stop web");
    }

    #[test]
    fn filter_directory_scope_matches_the_cwd() {
        let entries = vec![
            entry("ls", Some("/home/u/api"), "s1", "2026-11-07T10:01:00Z"),
            entry("pwd", Some("/home/u/web"), "s1", "2026-11-07T10:02:00Z"),
            entry("env", None, "s1", "2026-11-07T10:03:00Z"),
        ];
        let out = filter(
            &entries,
            "",
            Scope::ThisDirectory,
            Some("/home/u/api"),
            "s1",
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].line, "ls");
    }

    #[test]
    fn filter_session_scope_matches_the_session() {
        let entries = vec![
            entry("ls", None, "s1", "2026-11-07T10:01:00Z"),
            entry("pwd", None, "s2", "2026-11-07T10:02:00Z"),
        ];
        let out = filter(&entries, "", Scope::ThisSession, None, "s2");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].line, "pwd");
    }

    #[test]
    fn filter_empty_scope_is_empty() {
        let entries = vec![entry(
            "ls",
            Some("/elsewhere"),
            "s2",
            "2026-11-07T10:01:00Z",
        )];
        assert!(filter(&entries, "", Scope::ThisDirectory, Some("/here"), "s1").is_empty());
    }

    // ---- load ----

    #[test]
    fn load_reads_newest_first_and_skips_blank_and_torn_lines() {
        let base = temp_dir("load");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        journal.process("echo first", None, Author::Human);
        journal.process("echo second", None, Author::Human);
        let path = base.join("journal/commands.jsonl");
        // A blank line and a torn last line (crash mid-write).
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        let _ = file.write_all(b"\n{\"ts\":\"2026-01-01T00:00:00Z\",\"line\":\"tor");

        let entries = load(&base.join("journal"), None);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].line, "echo second");
        assert_eq!(entries[1].line, "echo first");
        assert!(entries.iter().all(|e| e.exit.is_none()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_marks_ai_exit_codes_from_the_persisted_conversation() {
        let base = temp_dir("marks");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        journal.process("ls -la", None, Author::Ai);
        journal.process("make test", None, Author::Ai);
        journal.process("echo hi", None, Author::Human);

        let sessions = base.join("sessions");
        let record = persistence::SessionRecord {
            id: "conv-1".to_owned(),
            title: "t".to_owned(),
            started_at: "2026-11-07T10:00:00Z".to_owned(),
            updated_at: "2026-11-07T10:05:00Z".to_owned(),
            model: "m".to_owned(),
            read_only: false,
            messages: vec![],
            commands: vec![
                persistence::CommandRecord {
                    name: "run_command".to_owned(),
                    args: r#"{"command":"ls -la"}"#.to_owned(),
                    ok: Some(true),
                },
                persistence::CommandRecord {
                    name: "run_command".to_owned(),
                    args: r#"{"command":"make test"}"#.to_owned(),
                    ok: Some(false),
                },
            ],
            cwd: None,
            summary: None,
            afk_windows: Vec::new(),
        };
        persistence::save(&record, &sessions).unwrap();

        let entries = load(&base.join("journal"), Some(&sessions));
        let by_line = |line: &str| entries.iter().find(|e| e.line == line).unwrap();
        assert_eq!(by_line("ls -la").exit, Some(true));
        assert_eq!(by_line("make test").exit, Some(false));
        // Human lines are never marked.
        assert_eq!(by_line("echo hi").exit, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_newer_conversation_wins_the_mark() {
        let base = temp_dir("marks-newer");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        journal.process("ls", None, Author::Ai);

        let sessions = base.join("sessions");
        let old = persistence::SessionRecord {
            id: "conv-old".to_owned(),
            title: "t".to_owned(),
            started_at: "2026-11-07T09:00:00Z".to_owned(),
            updated_at: "2026-11-07T09:30:00Z".to_owned(),
            model: "m".to_owned(),
            read_only: false,
            messages: vec![],
            commands: vec![persistence::CommandRecord {
                name: "run_command".to_owned(),
                args: r#"{"command":"ls"}"#.to_owned(),
                ok: Some(true),
            }],
            cwd: None,
            summary: None,
            afk_windows: Vec::new(),
        };
        let newer = persistence::SessionRecord {
            id: "conv-new".to_owned(),
            title: "t".to_owned(),
            started_at: "2026-11-07T10:00:00Z".to_owned(),
            updated_at: "2026-11-07T10:30:00Z".to_owned(),
            model: "m".to_owned(),
            read_only: false,
            messages: vec![],
            commands: vec![persistence::CommandRecord {
                name: "run_command".to_owned(),
                args: r#"{"command":"ls"}"#.to_owned(),
                ok: Some(false),
            }],
            cwd: None,
            summary: None,
            afk_windows: Vec::new(),
        };
        persistence::save(&newer, &sessions).unwrap();
        persistence::save(&old, &sessions).unwrap();

        let entries = load(&base.join("journal"), Some(&sessions));
        assert_eq!(entries[0].exit, Some(false));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_missing_journal_dir_is_empty() {
        assert!(load(&temp_dir("missing").join("nope"), None).is_empty());
    }

    // ---- insertion bytes ----

    #[test]
    fn insert_bytes_is_kill_line_plus_the_line() {
        assert_eq!(
            insert_bytes("echo hi", false),
            vec![0x15, b'e', b'c', b'h', b'o', b' ', b'h', b'i']
        );
    }

    #[test]
    fn insert_bytes_run_appends_a_cr() {
        assert_eq!(
            insert_bytes("echo hi", true),
            vec![0x15, b'e', b'c', b'h', b'o', b' ', b'h', b'i', b'\r']
        );
    }

    // ---- cwd shortening ----

    #[test]
    fn shorten_cwd_uses_the_home_prefix() {
        assert_eq!(shorten_cwd("/home/u/dev/api", "/home/u", 30), "~/dev/api");
        assert_eq!(shorten_cwd("/home/u", "/home/u", 30), "~");
        // A sibling of the home dir must NOT get the prefix.
        assert_eq!(shorten_cwd("/home/user2", "/home/u", 30), "/home/user2");
    }

    /// Task 122: the same shortening, but built from the *real* home so the
    /// assertion holds on every platform (a literal path would encode one
    /// OS's separator). Under home → `~/…`, home itself → `~`, a sibling of
    /// home → unchanged.
    #[test]
    fn shorten_cwd_uses_the_home_prefix_from_the_real_home() {
        let Some(home_path) = dirs::home_dir() else {
            // No home on this machine: nothing to assert.
            return;
        };
        let home = home_path.display().to_string();
        // `join` uses the platform's own separator, so this covers `\` too.
        let under = home_path.join("dev").join("api").display().to_string();
        assert_eq!(shorten_cwd(&under, &home, 60), "~/dev/api");
        assert_eq!(shorten_cwd(&home, &home, 60), "~");
        // A sibling of home (same parent, a different name) is not under
        // home and must render exactly as given.
        let outside = format!("{home}-outside");
        assert_eq!(shorten_cwd(&outside, &home, 60), outside);
    }

    #[test]
    fn shorten_cwd_keeps_the_tail_with_an_ellipsis() {
        let short = shorten_cwd("/a/very/long/path/here", "", 12);
        assert_eq!(short.chars().count(), 12);
        assert!(short.starts_with('…'));
        assert!(short.ends_with("here"));
    }

    #[test]
    fn shorten_cwd_leaves_short_paths_alone() {
        assert_eq!(shorten_cwd("/tmp", "", 12), "/tmp");
    }
}
