//! NL→command memory (task 023): the local, instant recall layer for the
//! ghost-text pipeline.
//!
//! An accepted ghost suggestion is stored as a
//! `{normalized phrase, command, cwd, ts, last_used}` pair in
//! `<config>/journal/memory.jsonl` — the journal's directory, a
//! **separate** file from `commands.jsonl`: a different record shape and a
//! different retention story (memory entries are kept until deleted with
//! `:memory rm`, with no time-based pruning). Deletions are journaled as
//! `delete` tombstone records in the same file (DC-027).
//!
//! The in-memory index is loaded once at startup (the file is small — one
//! line per accepted suggestion) and updated synchronously after every
//! write, so a lookup on the typing path is a hash-map hit: no perceptible
//! latency. File appends ride a background thread (the journal's async
//! pattern), so a store never blocks the keystroke path.
//!
//! Lookup order: (1) a **normalized** exact match (lowercase,
//! whitespace-collapsed); (2) a conservative **fuzzy** match with the
//! task-019 subsequence scorer, cwd-weighted — the threshold is
//! deliberately high so a miss never fires falsely.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The memory file, next to the journal's command records.
pub const MEMORY_FILE: &str = "memory.jsonl";

/// A fuzzy hit must score **more than** this many points per query
/// character (whitespace stripped). The task-019 scorer pays ~3 points per
/// character in a perfect consecutive run (plus the prefix bonus), so this
/// admits near-duplicates of the stored phrase and rejects partial-prefix
/// matches like "what is up" vs "what is my current folder".
const FUZZY_POINTS_PER_CHAR: f64 = 3.5;

/// A cwd match adds this many points: same-directory entries rank above
/// others, but the bonus alone can never carry a weak score across the
/// threshold.
const CWD_BONUS: u32 = 5;

/// The fuzzy tier only runs on queries of at least this many characters
/// (whitespace stripped); shorter ones are served by the normalized tier
/// alone (a 4-character subsequence match is far too weak a signal).
const FUZZY_MIN_QUERY_CHARS: usize = 8;

/// One stored pair (the in-memory index value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    /// The normalized phrase (lowercase, whitespace collapsed).
    pub phrase: String,
    /// The command the phrase was accepted as.
    pub command: String,
    /// The working directory the pair was accepted in (if known).
    pub cwd: Option<String>,
    /// When the pair was first stored (unix milliseconds).
    pub ts: i64,
    /// When the pair was last used (unix milliseconds) — the ranking key:
    /// fresh entries first, stale ones sink (no auto-expiry).
    pub last_used: i64,
    /// Insertion order (later = newer); the deterministic tie-break when
    /// two entries share a timestamp. Not persisted.
    seq: u64,
}

/// One line of `memory.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum MemoryRecord {
    /// A stored pair (a re-store of the same phrase replaces the earlier
    /// record — the index keeps the last one).
    #[serde(rename = "remember")]
    Remember {
        phrase: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        ts: i64,
        last_used: i64,
    },
    /// A `:memory rm` deletion — the tombstone the index applies on load.
    #[serde(rename = "delete")]
    Delete { phrase: String, ts: i64 },
}

/// The memory store: the file path plus the in-memory index. Cloned
/// cheaply; all state is shared.
#[derive(Debug, Clone)]
pub struct Memory {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    /// The `memory.jsonl` path; `None` = disabled (journaling off) — every
    /// operation is a no-op.
    path: Option<PathBuf>,
    /// Normalized phrase → entry.
    entries: Mutex<HashMap<String, MemoryEntry>>,
    /// Monotonic insertion counter (the `seq` tie-break).
    next_seq: AtomicU64,
}

impl Memory {
    /// A disabled store (journaling is off or uninitialized): empty, and
    /// every mutation is a no-op.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            inner: Arc::new(Inner {
                path: None,
                entries: Mutex::new(HashMap::new()),
                next_seq: AtomicU64::new(0),
            }),
        }
    }

    /// Load the index from `journal_dir`'s `memory.jsonl` (a missing file
    /// is an empty memory; blank, corrupt, and torn lines are skipped —
    /// the journal's torn-line tolerance).
    #[must_use]
    pub fn load(journal_dir: &Path) -> Self {
        let path = journal_dir.join(MEMORY_FILE);
        let mut map: HashMap<String, MemoryEntry> = HashMap::new();
        let mut seq: u64 = 0;
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(record) = serde_json::from_str::<MemoryRecord>(line) else {
                    continue; // torn/corrupt line: skip, never fatal
                };
                apply(&mut map, record, seq);
                seq += 1;
            }
        }
        Self {
            inner: Arc::new(Inner {
                path: Some(path),
                entries: Mutex::new(map),
                next_seq: AtomicU64::new(seq),
            }),
        }
    }

    /// Append one record to the memory file (synchronous half; used by the
    /// background thread and by the tests).
    pub fn append_record(path: &Path, record: &MemoryRecord) -> std::io::Result<()> {
        let json = serde_json::to_string(record)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        Ok(())
    }

    /// Store the pair behind an accepted ghost suggestion (task 023, req 1):
    /// a **new** pair (or a same-phrase command change) is appended to the
    /// file on a background thread; an **identical** pair only refreshes
    /// `last_used` in memory — no duplicate record. Never blocks.
    pub fn remember(&self, phrase: &str, command: &str, cwd: Option<PathBuf>) {
        let Some(path) = &self.inner.path else {
            return;
        };
        let normalized = normalize(phrase);
        let command = command.trim();
        if normalized.is_empty() || command.is_empty() {
            return;
        }
        let cwd = cwd.map(|p| p.display().to_string());
        let record = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = now_millis();
            let seq = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
            match map.get_mut(&normalized) {
                Some(entry) if entry.command == command => {
                    // Identical pair: refresh last_used, no duplicate.
                    entry.last_used = now;
                    None
                }
                Some(entry) => {
                    // Same phrase, new command: the new command wins.
                    let ts = entry.ts;
                    let record = MemoryRecord::Remember {
                        phrase: normalized.clone(),
                        command: command.to_owned(),
                        cwd: cwd.clone(),
                        ts,
                        last_used: now,
                    };
                    map.insert(
                        normalized.clone(),
                        MemoryEntry {
                            phrase: normalized,
                            command: command.to_owned(),
                            cwd,
                            ts,
                            last_used: now,
                            seq,
                        },
                    );
                    Some(record)
                }
                None => {
                    let record = MemoryRecord::Remember {
                        phrase: normalized.clone(),
                        command: command.to_owned(),
                        cwd: cwd.clone(),
                        ts: now,
                        last_used: now,
                    };
                    map.insert(
                        normalized.clone(),
                        MemoryEntry {
                            phrase: normalized,
                            command: command.to_owned(),
                            cwd,
                            ts: now,
                            last_used: now,
                            seq,
                        },
                    );
                    Some(record)
                }
            }
        };
        if let Some(record) = record {
            spawn_append(path.clone(), record);
        }
    }

    /// Delete an entry (task 023, req 3): `target` is the 1-based position
    /// in the fresh-first listing, or a phrase (normalized match). Returns
    /// the removed entry; the deletion is journaled as a `delete` tombstone
    /// on a background thread.
    pub fn remove(&self, target: &str) -> Option<MemoryEntry> {
        let Some(path) = &self.inner.path else {
            return None;
        };
        let phrase = if let Ok(index) = target.parse::<usize>() {
            // 1-based position in the fresh-first listing.
            self.entries_sorted().get(index - 1)?.phrase.clone()
        } else {
            normalize(target)
        };
        let entry = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.remove(&phrase)
        }?;
        spawn_append(
            path.clone(),
            MemoryRecord::Delete {
                phrase: entry.phrase.clone(),
                ts: now_millis(),
            },
        );
        Some(entry)
    }

    /// Look up the remembered command for `phrase` (task 023, req 2): a
    /// normalized exact match first, then the conservative cwd-weighted
    /// fuzzy tier. `None` = no memory hit (the model is consulted).
    #[must_use]
    pub fn lookup(&self, phrase: &str, cwd: Option<&str>) -> Option<MemoryEntry> {
        let map = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let normalized = normalize(phrase);
        if normalized.is_empty() {
            return None;
        }
        // Tier 1: normalized exact match.
        if let Some(entry) = map.get(&normalized) {
            return Some(entry.clone());
        }
        // Tier 2: conservative fuzzy match, cwd-weighted.
        let chars: usize = normalized.chars().filter(|c| !c.is_whitespace()).count();
        if chars < FUZZY_MIN_QUERY_CHARS {
            return None;
        }
        let threshold = FUZZY_POINTS_PER_CHAR * chars as f64;
        let mut best: Option<(f64, &MemoryEntry)> = None;
        for entry in map.values() {
            let Some(base) = crate::history::score(&normalized, &entry.phrase) else {
                continue;
            };
            let same_cwd = match (cwd, entry.cwd.as_deref()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            let points = base as f64 + if same_cwd { CWD_BONUS as f64 } else { 0.0 };
            if points > threshold && best.as_ref().is_none_or(|(b, _)| points > *b) {
                best = Some((points, entry));
            }
        }
        best.map(|(_, entry)| entry.clone())
    }

    /// All entries, fresh first (last_used desc; ties: newer ts first, then
    /// phrase asc for a stable listing).
    #[must_use]
    pub fn entries_sorted(&self) -> Vec<MemoryEntry> {
        let map = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut entries: Vec<MemoryEntry> = map.values().cloned().collect();
        entries.sort_by(|a, b| {
            b.last_used
                .cmp(&a.last_used)
                .then(b.ts.cmp(&a.ts))
                .then(b.seq.cmp(&a.seq))
                .then_with(|| a.phrase.cmp(&b.phrase))
        });
        entries
    }

    /// The `:memory` listing: one line, fresh first, with age and a delete
    /// hint (task 023, req 3/4). Capped at the first five entries.
    #[must_use]
    pub fn render_listing(&self) -> String {
        let entries = self.entries_sorted();
        if entries.is_empty() {
            return "memory: empty — accept a ghost suggestion and it is remembered here"
                .to_owned();
        }
        let now = now_millis();
        let items: Vec<String> = entries
            .iter()
            .take(5)
            .enumerate()
            .map(|(i, e)| {
                format!(
                    "{}) {} → {} ({})",
                    i + 1,
                    e.phrase,
                    e.command,
                    age_label((now / 1000).saturating_sub(e.last_used / 1000))
                )
            })
            .collect();
        let mut line = format!("memory: {} — {}", entries.len(), items.join(" · "));
        if entries.len() > 5 {
            line.push_str(&format!(" · … +{} more", entries.len() - 5));
        }
        line.push_str("  (:memory rm <n> to delete)");
        line
    }
}

/// Apply one record to the index (the read half of the append-only file:
/// last record wins per phrase, tombstones remove).
fn apply(map: &mut HashMap<String, MemoryEntry>, record: MemoryRecord, seq: u64) {
    match record {
        MemoryRecord::Remember {
            phrase,
            command,
            cwd,
            ts,
            last_used,
        } => {
            map.insert(
                phrase.clone(),
                MemoryEntry {
                    phrase,
                    command,
                    cwd,
                    ts,
                    last_used,
                    seq,
                },
            );
        }
        MemoryRecord::Delete { phrase, .. } => {
            map.remove(&phrase);
        }
    }
}

/// The background-thread append (the journal's async pattern: the store
/// updates the index synchronously, the file write is off the keystroke
/// path). A spawn failure only means this one record is not persisted.
fn spawn_append(path: PathBuf, record: MemoryRecord) {
    let _ = std::thread::Builder::new()
        .name("basher-memory".to_owned())
        .spawn(move || {
            let _ = Memory::append_record(&path, &record);
        });
}

/// Normalize a phrase: lowercase, whitespace collapsed to single spaces,
/// trimmed.
#[must_use]
pub fn normalize(phrase: &str) -> String {
    phrase
        .split_whitespace()
        .map(|word| word.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A short age label for listings: `now` / `3m` / `2h` / `5d` / `3w`.
#[must_use]
pub fn age_label(secs: i64) -> String {
    if secs < 60 {
        return "now".to_owned();
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 7 {
        return format!("{days}d");
    }
    format!("{}w", days / 7)
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "basher-memory-{}-{nanos}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Poll the file until a line containing `needle` appears (the append
    /// rides a background thread).
    fn wait_for_file_line(path: &Path, needle: &str) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if raw.lines().any(|l| l.contains(needle)) {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn line_count(path: &Path) -> usize {
        std::fs::read_to_string(path)
            .map(|raw| raw.lines().count())
            .unwrap_or(0)
    }

    // --- normalization ----------------------------------------------------

    #[test]
    fn normalize_lowercases_and_collapses_whitespace() {
        assert_eq!(normalize("  What   Is   MY  Folder "), "what is my folder");
        assert_eq!(normalize("Tab\tand\nnewline"), "tab and newline");
        assert_eq!(normalize("   "), "");
        assert_eq!(normalize(""), "");
    }

    // --- lookup: normalized tier -------------------------------------------

    #[test]
    fn lookup_hits_a_normalized_match_ignoring_case_and_whitespace() {
        let dir = temp_dir("norm");
        let memory = Memory::load(&dir);
        memory.remember("What is my   current folder", "pwd", None);
        // Index updates are synchronous: a fresh lookup hits immediately.
        let hit = memory.lookup("WHAT   IS MY CURRENT folder", None).unwrap();
        assert_eq!(hit.command, "pwd");
        assert_eq!(hit.phrase, "what is my current folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_misses_when_nothing_is_stored() {
        let dir = temp_dir("empty");
        let memory = Memory::load(&dir);
        assert!(memory.lookup("what is my current folder", None).is_none());
        assert!(memory.lookup("", None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- lookup: fuzzy tier --------------------------------------------------

    #[test]
    fn lookup_fuzzy_hits_a_near_duplicate() {
        let dir = temp_dir("fuzzy-hit");
        let memory = Memory::load(&dir);
        memory.remember(
            "show me the recent logs",
            "ls -lt",
            Some(PathBuf::from("/a")),
        );
        // One character short: the normalized tier misses, the fuzzy tier
        // (same cwd) hits.
        let hit = memory.lookup("show me the recent log", Some("/a")).unwrap();
        assert_eq!(hit.command, "ls -lt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_fuzzy_weights_the_same_cwd() {
        let dir = temp_dir("fuzzy-cwd");
        let memory = Memory::load(&dir);
        memory.remember(
            "show me the recent logs",
            "ls -lt",
            Some(PathBuf::from("/a")),
        );
        memory.remember(
            "show me the recent logs today",
            "ls -lt --today",
            Some(PathBuf::from("/b")),
        );
        // The query scores the two candidates nearly equally; the cwd bonus
        // decides which one wins.
        let in_a = memory.lookup("show me the recent log", Some("/a")).unwrap();
        assert_eq!(in_a.command, "ls -lt");
        let in_b = memory.lookup("show me the recent log", Some("/b")).unwrap();
        assert_eq!(in_b.command, "ls -lt --today");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_fuzzy_never_fires_on_a_partial_prefix() {
        let dir = temp_dir("fuzzy-miss");
        let memory = Memory::load(&dir);
        memory.remember(
            "what is my current folder",
            "pwd",
            Some(PathBuf::from("/a")),
        );
        // Shares "what is" — a subsequence match, but far below the
        // threshold: no false ghost.
        assert!(memory.lookup("what is up", Some("/a")).is_none());
        assert!(memory.lookup("what is up", None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_fuzzy_is_skipped_below_the_length_floor() {
        let dir = temp_dir("fuzzy-short");
        let memory = Memory::load(&dir);
        memory.remember("list files", "ls -la", None);
        // 7 characters (whitespace stripped): the fuzzy tier does not run.
        assert!(memory.lookup("list fil", None).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- remember ------------------------------------------------------------

    #[test]
    fn remember_writes_a_file_line() {
        let dir = temp_dir("write");
        let memory = Memory::load(&dir);
        memory.remember(
            "what is my current folder",
            "pwd",
            Some(PathBuf::from("/a")),
        );
        let path = dir.join(MEMORY_FILE);
        assert!(
            wait_for_file_line(&path, "what is my current folder"),
            "the remembered pair must land in memory.jsonl"
        );
        let raw = std::fs::read_to_string(&path).unwrap();
        let record: MemoryRecord = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        match record {
            MemoryRecord::Remember {
                phrase,
                command,
                cwd,
                ..
            } => {
                assert_eq!(phrase, "what is my current folder");
                assert_eq!(command, "pwd");
                assert_eq!(cwd, Some("/a".to_owned()));
            }
            other => panic!("expected a remember record, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_of_an_identical_pair_refreshes_last_used_without_a_duplicate() {
        let dir = temp_dir("no-dup");
        let memory = Memory::load(&dir);
        memory.remember("what is my current folder", "pwd", None);
        let first = memory.lookup("what is my current folder", None).unwrap();
        memory.remember("what is my current folder", "pwd", None);
        let entries = memory.entries_sorted();
        assert_eq!(entries.len(), 1, "no duplicate entry");
        assert!(entries[0].last_used >= first.last_used);
        // The file carries exactly one record (the refresh writes nothing).
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
            if line_count(&dir.join(MEMORY_FILE)) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(line_count(&dir.join(MEMORY_FILE)), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_replaces_a_same_phrase_command() {
        let dir = temp_dir("replace");
        let memory = Memory::load(&dir);
        memory.remember("what is my current folder", "pwd", None);
        memory.remember("what is my current folder", "pwd -P", None);
        let entries = memory.entries_sorted();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, "pwd -P");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_is_a_noop_when_disabled() {
        let memory = Memory::disabled();
        memory.remember("what is my current folder", "pwd", None);
        assert!(memory.entries_sorted().is_empty());
        assert!(memory.lookup("what is my current folder", None).is_none());
        assert!(memory.remove("1").is_none());
    }

    // --- remove ---------------------------------------------------------------

    #[test]
    fn remove_by_index_deletes_the_freshest() {
        let dir = temp_dir("rm-index");
        let memory = Memory::load(&dir);
        memory.remember("first phrase here", "ls", None);
        memory.remember("second phrase here", "pwd", None);
        let removed = memory.remove("1").unwrap();
        assert_eq!(removed.phrase, "second phrase here"); // freshest first
        assert_eq!(memory.entries_sorted().len(), 1);
        assert!(
            wait_for_file_line(&dir.join(MEMORY_FILE), r#""kind":"delete""#),
            "the deletion must be journaled as a tombstone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_by_phrase_deletes_that_entry() {
        let dir = temp_dir("rm-phrase");
        let memory = Memory::load(&dir);
        memory.remember("what is my current folder", "pwd", None);
        let removed = memory.remove("WHAT   IS MY CURRENT FOLDER").unwrap();
        assert_eq!(removed.command, "pwd");
        assert!(memory.entries_sorted().is_empty());
        assert!(memory.remove("nope missing phrase").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- index rebuild from disk ------------------------------------------------

    #[test]
    fn load_rebuilds_the_index_and_skips_torn_lines() {
        let dir = temp_dir("torn");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            "{\"kind\":\"remember\",\"phrase\":\"a phrase to keep\",\"command\":\"ls\",\"cwd\":\"/a\",\"ts\":100,\"last_used\":200}\n\
             \n\
             {\"kind\":\"remember\",\"phrase\":\"torn before this\",\"command\":\"rm x\",\"ts\":50,\"last_used\":50}\n\
             {\"kind\":\"remember\",\"phrase\":\"torn phrase\",\"command\":\"tor",
        )
        .unwrap();
        let memory = Memory::load(&dir);
        let entries = memory.entries_sorted();
        let phrases: Vec<&str> = entries.iter().map(|e| e.phrase.as_str()).collect();
        assert_eq!(phrases, vec!["a phrase to keep", "torn before this"]);
        let kept = memory.lookup("a phrase to keep", None).unwrap();
        assert_eq!(kept.ts, 100);
        assert_eq!(kept.last_used, 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_applies_delete_tombstones_and_last_record_wins() {
        let dir = temp_dir("tombstone");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            "{\"kind\":\"remember\",\"phrase\":\"to delete\",\"command\":\"rm x\",\"ts\":1,\"last_used\":1}\n\
             {\"kind\":\"delete\",\"phrase\":\"to delete\",\"ts\":2}\n\
             {\"kind\":\"remember\",\"phrase\":\"kept\",\"command\":\"old\",\"ts\":3,\"last_used\":3}\n\
             {\"kind\":\"remember\",\"phrase\":\"kept\",\"command\":\"new\",\"ts\":4,\"last_used\":4}\n",
        )
        .unwrap();
        let memory = Memory::load(&dir);
        let entries = memory.entries_sorted();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].phrase, "kept");
        assert_eq!(entries[0].command, "new"); // last record wins
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- ranking + listing --------------------------------------------------------

    #[test]
    fn entries_are_ranked_fresh_first() {
        let dir = temp_dir("rank");
        let memory = Memory::load(&dir);
        memory.remember("older phrase here", "ls", None);
        // Force the first entry stale relative to the second.
        {
            let mut map = memory
                .inner
                .entries
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let entry = map.get_mut("older phrase here").unwrap();
            entry.last_used = now_millis() - 86_400_000 * 3;
        }
        memory.remember("fresher phrase here", "pwd", None);
        let entries = memory.entries_sorted();
        assert_eq!(entries[0].phrase, "fresher phrase here");
        assert_eq!(entries[1].phrase, "older phrase here");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_listing_shows_fresh_first_with_age_and_hint() {
        let dir = temp_dir("listing");
        let memory = Memory::load(&dir);
        memory.remember("first phrase here", "ls", None);
        memory.remember("second phrase here", "pwd", None);
        let line = memory.render_listing();
        assert!(line.starts_with("memory: 2 — "), "{line}");
        let first_pos = line.find("1) second phrase here → pwd").unwrap();
        let second_pos = line.find("2) first phrase here → ls").unwrap();
        assert!(first_pos < second_pos, "freshest first: {line}");
        assert!(line.contains("to delete"), "{line}");
        assert!(!memory.render_listing().contains("empty"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_listing_empty() {
        let dir = temp_dir("listing-empty");
        let memory = Memory::load(&dir);
        assert!(memory.render_listing().starts_with("memory: empty"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn age_label_formats() {
        assert_eq!(age_label(0), "now");
        assert_eq!(age_label(59), "now");
        assert_eq!(age_label(1800), "30m");
        assert_eq!(age_label(3600 * 5), "5h");
        assert_eq!(age_label(86_400 * 5), "5d");
        assert_eq!(age_label(86_400 * 14), "2w");
    }

    // --- record shape --------------------------------------------------------------

    #[test]
    fn record_shape_round_trips() {
        let remember = MemoryRecord::Remember {
            phrase: "p".to_owned(),
            command: "c".to_owned(),
            cwd: Some("/a".to_owned()),
            ts: 1,
            last_used: 2,
        };
        let json = serde_json::to_string(&remember).unwrap();
        assert!(json.starts_with(r#"{"kind":"remember""#));
        let back: MemoryRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, remember);

        // A record written before the cwd field existed still loads.
        let legacy: MemoryRecord = serde_json::from_str(
            r#"{"kind":"remember","phrase":"p","command":"c","ts":1,"last_used":2}"#,
        )
        .unwrap();
        assert_eq!(
            legacy,
            MemoryRecord::Remember {
                phrase: "p".to_owned(),
                command: "c".to_owned(),
                cwd: None,
                ts: 1,
                last_used: 2,
            }
        );
    }
}
