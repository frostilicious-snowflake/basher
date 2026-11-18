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
//! Compaction (task 030): once the file holds more than
//! [`COMPACT_THRESHOLD_RECORDS`] records, it is rewritten atomically
//! (`memory.jsonl.tmp` + fsync + rename) with one `remember` per live entry
//! (plus a `fail` mark for entries carrying one) — tombstones and
//! superseded records vanish, last-record-wins is preserved. The trigger
//! runs at startup ([`Memory::load`]) and on the background append thread
//! ([`Memory::remember`]'s write path), never on the keystroke path.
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
//!
//! Drift guard (task 028): a remembered pair can drift from reality —
//! the files/directories a command depends on may be moved or deleted
//! outside basher. Before a hit is served as a ghost, the pair is
//! validated ([`Memory::validate`]): the record's cwd and every absolute
//! path embedded in the command (the journal tokenizer, task 013) are
//! probed with a cheap `exists()` check, and a recent recorded failure
//! (a known non-zero exit from an AI run) is checked. The verdict is a
//! [`Freshness`]: `Fresh` (plain ghost), `Stale` (`⚠ stale?` tag, ranked
//! below healthy entries), `Gone` (no ghost — the model is consulted or
//! nothing). The probes are I/O: they run on the suggestion thread,
//! post-debounce — **never** on the keystroke path. Entries are never
//! auto-deleted; the human cleans up with `:memory rm`.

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

/// A recorded failure is "recent" (still marking the entry `⚠ stale?`
/// and demoting it) for this long (unix milliseconds). Older failures
/// no longer demote — a command that failed months ago and has not been
/// retried is stale by age, not by a fresh signal. The entry is never
/// auto-deleted; the human decides with `:memory rm`.
const FAIL_STALE_WINDOW_MS: i64 = 7 * 24 * 3_600_000;

/// Compact `memory.jsonl` once it holds **more than this many records**
/// (every `remember`/`delete`/`fail` line counts, torn lines included).
/// Task 030's threshold choice: a record count is the honest measure of
/// append-only growth — the file is one line per acceptance/deletion, so
/// ~10 000 records is roughly 1 MiB of typical pairs. Compaction rewrites
/// only the live entries (last-record-wins), so a file past the threshold
/// because of tombstones/superseded records shrinks back to the living
/// set. Startup and every background append check it; the keystroke path
/// never does.
pub const COMPACT_THRESHOLD_RECORDS: u64 = 10_000;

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
    /// When the command last failed with a known exit code (task 028,
    /// unix milliseconds); `None` = no recorded failure. Derived from
    /// `fail` records on load; not persisted as a field of its own.
    last_failed: Option<i64>,
    /// Insertion order (later = newer); the deterministic tie-break when
    /// two entries share a timestamp. Not persisted.
    seq: u64,
}

/// The drift guard's verdict for one entry (task 028): how far the
/// remembered pair has drifted from reality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// The cwd and every embedded path exist, and there is no recent
    /// failure: render the plain `· remembered` ghost.
    Fresh,
    /// Some paths are missing, or the command failed recently: render
    /// the ghost tagged `⚠ stale?`, ranked below healthy entries.
    Stale,
    /// The record's cwd is unset or gone, or every embedded path is
    /// gone: no ghost at all (the model is consulted, or nothing).
    Gone,
}

impl Freshness {
    /// The sort weight for the demotion: healthy entries first.
    fn rank(self) -> u8 {
        match self {
            Freshness::Fresh => 1,
            Freshness::Stale | Freshness::Gone => 0,
        }
    }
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
    /// A failure mark (task 028): the command ran and exited non-zero
    /// (a known exit code — AI-run commands only; human exit codes are
    /// unknown and never recorded). The entry is kept (never
    /// auto-deleted) and renders `⚠ stale?` while the failure is recent.
    #[serde(rename = "fail")]
    Fail { phrase: String, ts: i64 },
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
    /// Serializes file appends and compaction rewrites (task 030): a
    /// compaction must never interleave with an append, or a record could
    /// land in the renamed-away inode. Never taken on the keystroke path.
    write_lock: Mutex<()>,
    /// Records appended since the last compaction (the task-030 append-side
    /// trigger). Reset by a successful rewrite.
    appended_since_compact: AtomicU64,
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
                write_lock: Mutex::new(()),
                appended_since_compact: AtomicU64::new(0),
                next_seq: AtomicU64::new(0),
            }),
        }
    }

    /// Load the index from `journal_dir`'s `memory.jsonl` (a missing file
    /// is an empty memory; blank, corrupt, and torn lines are skipped —
    /// the journal's torn-line tolerance) and compact it when it has
    /// outgrown [`COMPACT_THRESHOLD_RECORDS`] (task 030: the startup
    /// trigger).
    #[must_use]
    pub fn load(journal_dir: &Path) -> Self {
        let path = journal_dir.join(MEMORY_FILE);
        let mut map: HashMap<String, MemoryEntry> = HashMap::new();
        let mut seq: u64 = 0;
        let mut records: u64 = 0;
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                records += 1;
                let Ok(record) = serde_json::from_str::<MemoryRecord>(line) else {
                    continue; // torn/corrupt line: skip, never fatal
                };
                apply(&mut map, record, seq);
                seq += 1;
            }
        }
        let memory = Self {
            inner: Arc::new(Inner {
                path: Some(path),
                entries: Mutex::new(map),
                write_lock: Mutex::new(()),
                appended_since_compact: AtomicU64::new(0),
                next_seq: AtomicU64::new(seq),
            }),
        };
        // Startup compaction (task 030): a rewrite failure only means the
        // file stays as-is — the index is already correct.
        if records > COMPACT_THRESHOLD_RECORDS {
            let _ = memory.compact();
        }
        memory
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

    /// Rewrite `memory.jsonl` compacted (task 030): one `remember` per live
    /// entry, in insertion order (so the `seq` tie-break survives a
    /// round-trip), plus a `fail` mark for entries carrying a recorded
    /// failure — those records are live state, not history. Tombstones,
    /// superseded remembers, and torn lines are dropped; last-record-wins
    /// semantics are preserved because the index *is* that result.
    ///
    /// Atomic: `memory.jsonl.tmp` (fully written + `sync_all`) is renamed
    /// over the file, so a crash at any point leaves either the old file
    /// or the new one, never a half-written index. Returns the number of
    /// records dropped (`0` when the store is disabled).
    pub fn compact(&self) -> std::io::Result<u64> {
        let Some(path) = &self.inner.path else {
            return Ok(0);
        };
        let _guard = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        compact_locked(&self.inner, path)
    }

    /// Store the pair behind an accepted ghost suggestion (task 023, req 1):
    /// a **new** pair (or a same-phrase command change) is appended to the
    /// file on a background thread; an **identical** pair only refreshes
    /// `last_used` in memory — no duplicate record. Never blocks.
    pub fn remember(&self, phrase: &str, command: &str, cwd: Option<PathBuf>) {
        if self.inner.path.is_none() {
            return;
        }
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
                    // Identical pair: refresh last_used, no duplicate. The
                    // human re-accepted the command: a recorded failure is
                    // cleared (in memory — a restart re-reads the file).
                    entry.last_used = now;
                    entry.last_failed = None;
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
                            last_failed: None,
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
                            last_failed: None,
                            seq,
                        },
                    );
                    Some(record)
                }
            }
        };
        if let Some(record) = record {
            spawn_append(Arc::clone(&self.inner), record);
        }
    }

    /// Delete an entry (task 023, req 3): `target` is the 1-based position
    /// in the fresh-first listing, or a phrase (normalized match). Returns
    /// the removed entry; the deletion is journaled as a `delete` tombstone
    /// on a background thread.
    pub fn remove(&self, target: &str) -> Option<MemoryEntry> {
        self.inner.path.as_ref()?;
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
            Arc::clone(&self.inner),
            MemoryRecord::Delete {
                phrase: entry.phrase.clone(),
                ts: now_millis(),
            },
        );
        Some(entry)
    }

    /// Look up the remembered command for `phrase` (task 023, req 2): a
    /// normalized exact match first, then the conservative cwd-weighted
    /// fuzzy tier. `None` = no memory hit (the model is consulted). No
    /// filesystem access — the drift-guarded variant is
    /// [`Memory::validated_lookup`].
    #[must_use]
    pub fn lookup(&self, phrase: &str, cwd: Option<&str>) -> Option<MemoryEntry> {
        self.scoped_lookup(phrase, cwd, false)
    }

    /// The cheap half of the drift-guarded lookup (task 028, req 3):
    /// `lookup` plus strict cwd scoping — with `same_cwd_only`, only
    /// entries whose cwd exactly matches `cwd` (normalized) can hit. No
    /// filesystem access, so this may run on the render loop; the probes
    /// live in [`Memory::validated_lookup`].
    #[must_use]
    pub fn scoped_lookup(
        &self,
        phrase: &str,
        cwd: Option<&str>,
        same_cwd_only: bool,
    ) -> Option<MemoryEntry> {
        let map = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let normalized = normalize(phrase);
        if normalized.is_empty() {
            return None;
        }
        let scoped = |entry: &MemoryEntry| !same_cwd_only || cwd_matches(entry, cwd);
        // Tier 1: normalized exact match.
        if let Some(entry) = map.get(&normalized).filter(|entry| scoped(entry)) {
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
            if !scoped(entry) {
                continue;
            }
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

    /// The drift guard (task 028, req 1): probe the entry's cwd and every
    /// absolute path embedded in its command (the journal tokenizer,
    /// task 013 — relative paths are not probed), and check for a recent
    /// recorded failure. Cheap `exists()` probes only (portable: std fs
    /// only) — call this on the suggestion thread, never on the
    /// keystroke path.
    #[must_use]
    pub fn validate(&self, entry: &MemoryEntry) -> Freshness {
        // The record's cwd: unset → miss; gone → miss.
        let Some(cwd) = entry.cwd.as_deref() else {
            return Freshness::Gone;
        };
        if !Path::new(cwd).exists() {
            return Freshness::Gone;
        }
        // The embedded absolute paths: all gone → miss; some → stale.
        let paths = crate::journal::parse::embedded_absolute_paths(&entry.command);
        if !paths.is_empty() {
            let missing = paths.iter().filter(|p| !p.exists()).count();
            if missing == paths.len() {
                return Freshness::Gone;
            }
            if missing > 0 {
                return Freshness::Stale;
            }
        }
        // A recent failure (task 028, req 2): stale, never auto-deleted.
        if entry
            .last_failed
            .is_some_and(|ts| now_millis() - ts < FAIL_STALE_WINDOW_MS)
        {
            return Freshness::Stale;
        }
        Freshness::Fresh
    }

    /// The drift-guarded lookup (task 028): `scoped_lookup` plus
    /// validation. A `Gone` candidate is dropped (a miss — the model is
    /// consulted or nothing); when several fuzzy candidates cross the
    /// threshold, a healthy entry beats a stale one (the demotion), then
    /// score decides. The filesystem probes happen here — call this on
    /// the suggestion thread, never on the keystroke path.
    #[must_use]
    pub fn validated_lookup(
        &self,
        phrase: &str,
        cwd: Option<&str>,
        same_cwd_only: bool,
    ) -> Option<(MemoryEntry, Freshness)> {
        let map = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let normalized = normalize(phrase);
        if normalized.is_empty() {
            return None;
        }
        let scoped = |entry: &MemoryEntry| !same_cwd_only || cwd_matches(entry, cwd);
        // Tier 1: normalized exact match (ranked above any fuzzy hit). A
        // `Gone` exact hit still falls through to the fuzzy tier below.
        let mut hits: Vec<(f64, MemoryEntry, Freshness)> = Vec::new();
        if let Some(entry) = map.get(&normalized).filter(|entry| scoped(entry)) {
            hits.push((f64::MAX, entry.clone(), self.validate(entry)));
        }
        // Tier 2: fuzzy — every threshold-crossing candidate is validated.
        if hits.is_empty() {
            let chars: usize = normalized.chars().filter(|c| !c.is_whitespace()).count();
            if chars < FUZZY_MIN_QUERY_CHARS {
                return None;
            }
            let threshold = FUZZY_POINTS_PER_CHAR * chars as f64;
            for entry in map.values() {
                if !scoped(entry) {
                    continue;
                }
                let Some(base) = crate::history::score(&normalized, &entry.phrase) else {
                    continue;
                };
                let same_cwd = match (cwd, entry.cwd.as_deref()) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                };
                let points = base as f64 + if same_cwd { CWD_BONUS as f64 } else { 0.0 };
                if points > threshold {
                    hits.push((points, entry.clone(), self.validate(entry)));
                }
            }
        }
        hits.retain(|(_, _, freshness)| *freshness != Freshness::Gone);
        hits.sort_by(|a, b| {
            b.2.rank()
                .cmp(&a.2.rank())
                .then_with(|| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal))
        });
        hits.into_iter()
            .next()
            .map(|(_, entry, freshness)| (entry, freshness))
    }

    /// Record a failure for the entry whose command is `command` (task
    /// 028, req 2): the AI run of the command exited non-zero (a known
    /// exit code — human exit codes are unknown and are never recorded).
    /// The entry is **kept** (the human deletes with `:memory rm`) and
    /// renders `⚠ stale?` while the failure is recent. Returns whether an
    /// entry matched; the `fail` record rides the background thread.
    pub fn record_failure(&self, command: &str) -> bool {
        if self.inner.path.is_none() {
            return false;
        }
        let command = command.trim();
        if command.is_empty() {
            return false;
        }
        let phrase = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = now_millis();
            map.values_mut()
                .find(|entry| entry.command == command)
                .map(|entry| {
                    entry.last_failed = Some(now);
                    entry.phrase.clone()
                })
        };
        let Some(phrase) = phrase else {
            return false;
        };
        spawn_append(
            Arc::clone(&self.inner),
            MemoryRecord::Fail {
                phrase,
                ts: now_millis(),
            },
        );
        true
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
    /// hint (task 023, req 3/4). Capped at the first five entries. The hint
    /// also points at `:notes` (task 054): two stores, two names — the phrases
    /// live here, the AI's durable facts live there.
    #[must_use]
    pub fn render_listing(&self) -> String {
        let entries = self.entries_sorted();
        if entries.is_empty() {
            return crate::i18n::t("memory-memory-empty-accept-a-ghost-suggestion-and").to_owned();
        }
        let now = now_millis();
        let items: Vec<String> = entries
            .iter()
            .take(5)
            .enumerate()
            .map(|(i, e)| {
                // The drift mark (task 028): the pair has drifted from
                // reality (missing cwd/paths, or a recent failure). The
                // entry stays listed — the human cleans up with `:memory
                // rm`; nothing is auto-deleted.
                let mark = matches!(self.validate(e), Freshness::Fresh)
                    .then(String::new)
                    .unwrap_or_else(|| crate::i18n::t("memory-stale").to_owned());
                format!(
                    "{}) {} → {} ({}){mark}",
                    i + 1,
                    e.phrase,
                    e.command,
                    age_label((now / 1000).saturating_sub(e.last_used / 1000))
                )
            })
            .collect();
        let mut line = crate::i18n::ta(
            "memory-memory",
            &[
                ("arg1", format!("{}", entries.len())),
                ("arg2", format!("{}", items.join(" · "))),
            ],
        );
        if entries.len() > 5 {
            line.push_str(&crate::i18n::ta(
                "memory-more",
                &[("arg1", format!("{}", entries.len() - 5))],
            ));
        }
        line.push_str(&crate::i18n::t("memory-memory-rm-n-ai-facts-notes"));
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
                    last_failed: None,
                    seq,
                },
            );
        }
        MemoryRecord::Delete { phrase, .. } => {
            map.remove(&phrase);
        }
        MemoryRecord::Fail { phrase, ts } => {
            // A failure for an unknown phrase is a no-op (the entry was
            // deleted, or never existed in this file's history).
            if let Some(entry) = map.get_mut(&phrase) {
                entry.last_failed = Some(ts);
            }
        }
    }
}

/// Serialize the live index (the compacted file body). Caller holds the
/// write lock; the entries lock is taken for the copy only.
fn compacted_body(inner: &Inner) -> std::io::Result<String> {
    let map = inner
        .entries
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut entries: Vec<&MemoryEntry> = map.values().collect();
    entries.sort_by_key(|entry| entry.seq);
    let mut body = String::new();
    for entry in entries {
        let remember = MemoryRecord::Remember {
            phrase: entry.phrase.clone(),
            command: entry.command.clone(),
            cwd: entry.cwd.clone(),
            ts: entry.ts,
            last_used: entry.last_used,
        };
        body.push_str(&serde_json::to_string(&remember).map_err(std::io::Error::other)?);
        body.push('\n');
        // A failure mark is live state (task 028), not a tombstone: keep it
        // so the `⚠ stale?` verdict survives the rewrite.
        if let Some(ts) = entry.last_failed {
            let fail = MemoryRecord::Fail {
                phrase: entry.phrase.clone(),
                ts,
            };
            body.push_str(&serde_json::to_string(&fail).map_err(std::io::Error::other)?);
            body.push('\n');
        }
    }
    Ok(body)
}

/// The rewrite itself. Caller holds the write lock.
fn compact_locked(inner: &Inner, path: &Path) -> std::io::Result<u64> {
    let body = compacted_body(inner)?;
    let old_records = std::fs::read_to_string(path)
        .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0) as u64;
    let new_records = body.lines().count() as u64;
    let tmp = path.with_extension("jsonl.tmp");
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    let _ = std::fs::remove_file(&tmp);
    inner.appended_since_compact.store(0, Ordering::Relaxed);
    Ok(old_records.saturating_sub(new_records))
}

/// The append-side trigger (task 030): count records written since the last
/// compaction and rewrite once the threshold is crossed. Runs on the
/// background append thread — never on the keystroke path.
fn compact_after_append(inner: &Arc<Inner>) {
    let appended = inner.appended_since_compact.fetch_add(1, Ordering::Relaxed) + 1;
    if appended <= COMPACT_THRESHOLD_RECORDS {
        return;
    }
    // Reset before trying: a failed rewrite must not make every subsequent
    // append retry it (the next threshold crossing will).
    inner.appended_since_compact.swap(0, Ordering::Relaxed);
    let Some(path) = &inner.path else {
        return;
    };
    let _guard = inner
        .write_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = compact_locked(inner, path);
}

/// The background-thread append (the journal's async pattern: the store
/// updates the index synchronously, the file write is off the keystroke
/// path) followed by the threshold check. A spawn failure only means this
/// one record is not persisted. Appends and compaction are serialized by
/// the write lock: a record can never land in a file inode that a
/// compaction is renaming away.
fn spawn_append(inner: Arc<Inner>, record: MemoryRecord) {
    let _ = std::thread::Builder::new()
        .name("basher-memory".to_owned())
        .spawn(move || {
            let Some(path) = inner.path.clone() else {
                return;
            };
            let appended = {
                let _guard = inner
                    .write_lock
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                Memory::append_record(&path, &record).is_ok()
            };
            if appended {
                compact_after_append(&inner);
            }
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

/// Normalize a cwd for the strict-scoping comparison (task 028, req 3):
/// split on `/`, drop empty and `.` components, resolve `..` lexically,
/// collapse to a single leading slash (root stays `/`). Pure string work
/// — no filesystem access (never `canonicalize`: it would probe the disk
/// and fail on a missing directory, which is exactly what the drift
/// guard must detect).
#[must_use]
pub fn normalize_cwd(cwd: &str) -> String {
    let mut out = String::new();
    for component in cwd.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            match out.rfind('/') {
                Some(pos) => out.truncate(pos),
                None => out.clear(),
            }
            continue;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(component);
    }
    if out.is_empty() {
        out.push('/');
    } else {
        out.insert(0, '/');
    }
    out
}

/// Strict cwd match (task 028, req 3): both sides set and equal after
/// normalization.
fn cwd_matches(entry: &MemoryEntry, cwd: Option<&str>) -> bool {
    match (cwd, entry.cwd.as_deref()) {
        (Some(query), Some(stored)) => normalize_cwd(query) == normalize_cwd(stored),
        _ => false,
    }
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

    /// The forward-slash form of a path: absolute on every platform, and
    /// the journal tokenizer takes backslashes as escape characters, so
    /// command lines always carry this form.
    fn shell_form(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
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
        assert_eq!(memory.compact().unwrap(), 0);
    }

    // --- compaction (task 030) -------------------------------------------

    fn remember_line(phrase: &str, command: &str, ts: i64) -> String {
        format!(
            r#"{{"kind":"remember","phrase":"{phrase}","command":"{command}","ts":{ts},"last_used":{ts}}}"#
        )
    }

    /// The compaction contract: live entries survive a round-trip through
    /// `load`, tombstones and superseded records are gone, and a failure
    /// mark (live state, not history) survives too.
    #[test]
    fn compact_keeps_live_entries_and_drops_tombstones_round_trip() {
        let dir = temp_dir("compact-live");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n",
                remember_line("deleted phrase", "rm x", 1),
                r#"{"kind":"delete","phrase":"deleted phrase","ts":2}"#,
                remember_line("kept phrase", "ls old", 3),
                remember_line("kept phrase", "ls new", 4),
                remember_line("failed phrase", "make clean", 5),
                r#"{"kind":"fail","phrase":"failed phrase","ts":6}"#,
            ),
        )
        .unwrap();

        // Below the threshold: loading does not rewrite.
        let memory = Memory::load(&dir);
        assert_eq!(line_count(&path), 6);
        assert_eq!(memory.entries_sorted().len(), 2);

        let dropped = memory.compact().unwrap();
        assert_eq!(dropped, 3, "six records compact to three");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw.lines().count(), 3);
        assert!(!raw.contains("deleted phrase"), "tombstoned entry is gone");
        assert!(
            !raw.contains(r#""kind":"delete""#),
            "tombstones are dropped"
        );

        let reloaded = Memory::load(&dir);
        let entries = reloaded.entries_sorted();
        assert_eq!(entries.len(), 2);
        let kept = entries
            .iter()
            .find(|e| e.phrase == "kept phrase")
            .expect("live entry survives");
        assert_eq!(kept.command, "ls new", "last record wins");
        let failed = entries
            .iter()
            .find(|e| e.phrase == "failed phrase")
            .expect("failed entry survives");
        assert_eq!(
            failed.last_failed,
            Some(6),
            "the failure mark is live state"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The startup trigger: a file past the record threshold is rewritten
    /// on the `load` path (never on a keystroke), shrinking to the live
    /// set. The seeded file is pure history — 10 000+ re-remembers of one
    /// phrase — so the live set is one record.
    #[test]
    fn load_compacts_a_file_past_the_record_threshold() {
        let dir = temp_dir("compact-threshold");
        let path = dir.join(MEMORY_FILE);
        let total = COMPACT_THRESHOLD_RECORDS as usize + 10;
        let mut body = String::new();
        for i in 0..total {
            body.push_str(&remember_line(
                "the repeating phrase",
                &format!("echo {i}"),
                i as i64,
            ));
            body.push('\n');
        }
        std::fs::write(&path, body).unwrap();
        assert_eq!(line_count(&path), total);

        let memory = Memory::load(&dir);
        assert_eq!(line_count(&path), 1, "compaction fired at startup");
        let entries = memory.entries_sorted();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].command, format!("echo {}", total - 1));
        // A reload of the compacted file is identical (no lost entry).
        let reloaded = Memory::load(&dir);
        assert_eq!(reloaded.entries_sorted().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_leaves_a_file_below_the_threshold_untouched() {
        let dir = temp_dir("compact-below");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n",
                remember_line("kept phrase", "ls", 1),
                r#"{"kind":"delete","phrase":"gone","ts":2}"#,
                remember_line("kept phrase", "pwd", 3),
            ),
        )
        .unwrap();
        let _ = Memory::load(&dir);
        assert_eq!(line_count(&path), 3, "no rewrite below the threshold");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The rewrite is atomic: it goes through `memory.jsonl.tmp` and a
    /// rename, so a stale half-written temp (a crashed earlier attempt)
    /// is replaced, never read, and removed on success.
    #[test]
    fn compact_rewrites_atomically_and_clears_a_stale_tmp() {
        let dir = temp_dir("compact-atomic");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            format!("{}\n", remember_line("kept phrase", "ls", 1)),
        )
        .unwrap();
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, "{\"kind\":\"remember\",\"phr").unwrap();

        let memory = Memory::load(&dir);
        memory.compact().unwrap();

        assert!(!tmp.exists(), "the temp file must not survive the rename");
        let raw = std::fs::read_to_string(&path).unwrap();
        for line in raw.lines() {
            serde_json::from_str::<MemoryRecord>(line).expect("every line is a whole record");
        }
        assert!(raw.contains("kept phrase"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The append trigger (on the `basher-memory` thread): once the count
    /// since the last rewrite crosses the threshold, appending compacts
    /// the file back to the live set. The counter is seeded to the
    /// threshold so the test does not write 10 000 records.
    #[test]
    fn append_path_compacts_after_the_threshold() {
        let dir = temp_dir("compact-append");
        let path = dir.join(MEMORY_FILE);
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n{}\n",
                remember_line("kept one", "ls", 1),
                r#"{"kind":"delete","phrase":"gone one","ts":2}"#,
                remember_line("kept one", "ls -la", 3),
                remember_line("kept two", "pwd", 4),
            ),
        )
        .unwrap();
        let memory = Memory::load(&dir);
        assert_eq!(line_count(&path), 4);
        memory
            .inner
            .appended_since_compact
            .store(COMPACT_THRESHOLD_RECORDS, Ordering::Relaxed);

        memory.remember("brand new phrase", "pwd -P", None);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) && line_count(&path) != 3 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw.lines().count(), 3, "append-side compaction fired");
        assert!(raw.contains("kept one") && raw.contains("kept two"));
        assert!(raw.contains("brand new phrase"));
        assert!(!raw.contains("gone one"), "the tombstoned record is gone");
        let _ = std::fs::remove_dir_all(&dir);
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
        assert!(line.contains("memory rm <n>"), "{line}");
        assert!(line.contains(":notes"), "points at the AI notes: {line}");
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

    // --- drift guard (task 028) --------------------------------------------

    /// A temp dir that exists for the probe (and is removed at the end of
    /// the test by the caller's pattern: `temp_dir` + `remove_dir_all`).
    fn real_dir() -> PathBuf {
        let dir = temp_dir("drift-real");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn validate_an_unset_cwd_is_gone() {
        let dir = temp_dir("unset-cwd");
        let memory = Memory::load(&dir);
        memory.remember("what is my current folder", "pwd", None);
        let entry = memory.lookup("what is my current folder", None).unwrap();
        assert_eq!(memory.validate(&entry), Freshness::Gone);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_a_missing_cwd_is_gone() {
        let dir = temp_dir("cwd-missing");
        let memory = Memory::load(&dir);
        memory.remember(
            "open the afolder report",
            "ls /tmp",
            Some(PathBuf::from("/no/basher-dir")),
        );
        let entry = memory.lookup("open the afolder report", None).unwrap();
        assert_eq!(memory.validate(&entry), Freshness::Gone);
        // The guard turns the whole hit into a miss.
        assert!(memory
            .validated_lookup("open the afolder report", None, true)
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_all_paths_missing_is_gone() {
        let cwd = real_dir();
        let dir = temp_dir("all-missing");
        let memory = Memory::load(&dir);
        memory.remember(
            "open the afolder report",
            &format!(
                "ls {} {}",
                shell_form(&cwd.join("no-such-a")),
                shell_form(&cwd.join("no-such-b"))
            ),
            Some(cwd.clone()),
        );
        let entry = memory
            .lookup("open the afolder report", Some(cwd.to_str().unwrap()))
            .unwrap();
        assert_eq!(memory.validate(&entry), Freshness::Gone);
        assert!(memory
            .validated_lookup("open the afolder report", Some(cwd.to_str().unwrap()), true)
            .is_none());
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_some_paths_missing_is_stale() {
        let cwd = real_dir();
        let dir = temp_dir("some-missing");
        let memory = Memory::load(&dir);
        let command = format!(
            "ls {} {}",
            shell_form(&cwd),
            shell_form(&cwd.join("no-such-a"))
        );
        memory.remember("open the afolder report", &command, Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        let (entry, freshness) = memory
            .validated_lookup("open the afolder report", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Stale);
        assert_eq!(entry.command, command);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_a_healthy_pair_is_fresh() {
        let cwd = real_dir();
        let dir = temp_dir("healthy");
        let memory = Memory::load(&dir);
        memory.remember("list the tmp files", "ls /tmp", Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        let (_, freshness) = memory
            .validated_lookup("list the tmp files", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Fresh);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_relative_paths_are_not_probed() {
        // A command with only relative paths (and a live cwd) is fresh:
        // the relative targets resolve against the cwd the probe already
        // verified.
        let cwd = real_dir();
        let dir = temp_dir("relative");
        let memory = Memory::load(&dir);
        memory.remember("list my files", "ls -la", Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        let (_, freshness) = memory
            .validated_lookup("list my files", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Fresh);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recent_failure_marks_the_entry_stale() {
        let cwd = real_dir();
        let dir = temp_dir("fail-recent");
        let memory = Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        assert!(memory.record_failure("make clean"));
        let (_, freshness) = memory
            .validated_lookup("clean the build dir", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Stale);
        // The entry is kept — never auto-deleted.
        assert!(memory
            .lookup("clean the build dir", Some(cwd_str))
            .is_some());
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_older_than_the_window_no_longer_demotes() {
        let cwd = real_dir();
        let dir = temp_dir("fail-old");
        let memory = Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", Some(cwd.clone()));
        assert!(memory.record_failure("make clean"));
        {
            let mut map = memory
                .inner
                .entries
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let entry = map.get_mut("clean the build dir").unwrap();
            entry.last_failed = Some(now_millis() - FAIL_STALE_WINDOW_MS - 1);
        }
        let cwd_str = cwd.to_str().unwrap();
        let (_, freshness) = memory
            .validated_lookup("clean the build dir", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Fresh);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_failure_matches_by_command_and_journals_the_mark() {
        let dir = temp_dir("fail-record");
        let memory = Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", None);
        memory.remember("list files", "ls -la", None);
        assert!(memory.record_failure("make clean"));
        assert!(!memory.record_failure("never stored command"));
        assert!(
            wait_for_file_line(&dir.join(MEMORY_FILE), r#""kind":"fail""#),
            "the failure must be journaled"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn re_remembering_clears_a_recorded_failure() {
        let cwd = real_dir();
        let dir = temp_dir("fail-clear");
        let memory = Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", Some(cwd.clone()));
        assert!(memory.record_failure("make clean"));
        // The human re-accepts the same pair: the failure is cleared.
        memory.remember("clean the build dir", "make clean", Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        let (_, freshness) = memory
            .validated_lookup("clean the build dir", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Fresh);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_applies_fail_records_and_ignores_unknown_phrases() {
        let dir = temp_dir("fail-load");
        let path = dir.join(MEMORY_FILE);
        let cwd = real_dir();
        // Built with `serde_json` (not `format!`): a Windows cwd carries
        // backslashes that a hand-built JSON string would smuggle in as
        // invalid escapes.
        let remember = serde_json::json!({
            "kind": "remember",
            "phrase": "failed pair",
            "command": "make clean",
            "cwd": cwd.to_string_lossy(),
            "ts": 1,
            "last_used": 2,
        });
        std::fs::write(
            &path,
            format!(
                "{}
{{\"kind\":\"fail\",\"phrase\":\"failed pair\",\"ts\":3}}
{{\"kind\":\"fail\",\"phrase\":\"no such entry\",\"ts\":4}}
",
                serde_json::to_string(&remember).unwrap()
            ),
        )
        .unwrap();
        let memory = Memory::load(&dir);
        let entries = memory.entries_sorted();
        assert_eq!(entries.len(), 1, "the unknown-phrase fail is a no-op");
        assert_eq!(entries[0].last_failed, Some(3));
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- strict cwd scoping (task 028, req 3) ------------------------------

    #[test]
    fn normalize_cwd_collapses_and_resolves() {
        assert_eq!(normalize_cwd("/a/b/"), "/a/b");
        assert_eq!(normalize_cwd("/a//b/./c"), "/a/b/c");
        assert_eq!(normalize_cwd("/a/b/../c"), "/a/c");
        assert_eq!(normalize_cwd("/"), "/");
        assert_eq!(normalize_cwd(""), "/");
        assert_eq!(normalize_cwd("/a/.."), "/");
    }

    #[test]
    fn same_cwd_only_excludes_other_directories() {
        let dir = temp_dir("scope");
        let memory = Memory::load(&dir);
        memory.remember(
            "show me the recent logs",
            "ls -lt",
            Some(PathBuf::from("/a")),
        );
        // Exact tier: a cross-cwd query does not fire …
        assert!(memory
            .scoped_lookup("show me the recent logs", Some("/b"), true)
            .is_none());
        assert!(memory
            .validated_lookup("show me the recent logs", Some("/b"), true)
            .is_none());
        // … and neither does the fuzzy tier.
        assert!(memory
            .validated_lookup("show me the recent log", Some("/b"), true)
            .is_none());
        // The same cwd fires (normalized: a trailing slash matches).
        assert!(memory
            .scoped_lookup("show me the recent logs", Some("/a/"), true)
            .is_some());
        // An unset cwd never matches under strict scoping.
        assert!(memory
            .scoped_lookup("show me the recent logs", None, true)
            .is_none());
        // With the flag off, the cross-cwd entry fires (the old behavior).
        assert!(memory
            .scoped_lookup("show me the recent logs", Some("/b"), false)
            .is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_entries_rank_below_healthy_ones() {
        let cwd = real_dir();
        let dir = temp_dir("demote");
        let memory = Memory::load(&dir);
        // One missing path among two: `Stale` (a single missing path
        // would be `Gone` — all of them missing).
        let stale_command = format!(
            "ls {} {}",
            shell_form(&cwd.join("no-such-dir")),
            shell_form(&cwd)
        );
        memory.remember("show me the recent logs", &stale_command, Some(cwd.clone()));
        memory.remember("show me the recent logs fresh", "ls -lt", Some(cwd.clone()));
        let cwd_str = cwd.to_str().unwrap();
        // Both candidates cross the fuzzy threshold; the healthy one must
        // win the demotion.
        let (entry, freshness) = memory
            .validated_lookup("show me the recent log", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness, Freshness::Fresh);
        assert_eq!(entry.command, "ls -lt");
        // With only the stale entry stored, it is served (tagged). The
        // append rides a background thread — wait for both records to
        // land before the reload sees them.
        assert!(wait_for_file_line(&dir.join(MEMORY_FILE), &stale_command));
        assert!(wait_for_file_line(&dir.join(MEMORY_FILE), "ls -lt"));
        let memory2 = Memory::load(&dir);
        memory2.remove("show me the recent logs fresh");
        let (entry2, freshness2) = memory2
            .validated_lookup("show me the recent log", Some(cwd_str), true)
            .unwrap();
        assert_eq!(freshness2, Freshness::Stale);
        assert_eq!(entry2.command, stale_command);
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_listing_marks_drifted_entries() {
        let cwd = real_dir();
        let dir = temp_dir("listing-stale");
        let memory = Memory::load(&dir);
        memory.remember(
            "drifted phrase here",
            &format!("ls {}", shell_form(&cwd.join("no-such-dir"))),
            Some(cwd.clone()),
        );
        memory.remember("healthy phrase here", "ls -la", Some(cwd.clone()));
        let line = memory.render_listing();
        assert!(line.contains("drifted phrase here"), "{line}");
        assert!(line.contains("healthy phrase here"), "{line}");
        // Exactly one mark, and it sits on the drifted entry's segment
        // (after its phrase, before the trailing delete hint).
        assert_eq!(line.matches("⚠ stale?").count(), 1, "{line}");
        let stale_pos = line.find("⚠ stale?").unwrap();
        let drifted_pos = line.find("drifted phrase here").unwrap();
        let hint_pos = line.find("(:memory rm").unwrap();
        assert!(stale_pos > drifted_pos, "{line}");
        assert!(stale_pos < hint_pos, "{line}");
        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_validation_frees_the_lookup_of_any_fs_probe() {
        // Regression guard (task 028): the plain/scoped lookup performs no
        // probes — an entry whose cwd has vanished still *looks up* (the
        // verdict, not the lookup, is what changes).
        let dir = temp_dir("no-fs-lookup");
        let memory = Memory::load(&dir);
        memory.remember(
            "open the afolder report",
            "ls /tmp",
            Some(PathBuf::from("/no/basher-dir")),
        );
        assert!(memory.lookup("open the afolder report", None).is_some());
        // Under strict scoping the unset query cwd excludes the entry —
        // still with no probe (a strict miss, not a drift miss).
        assert!(memory
            .scoped_lookup("open the afolder report", None, true)
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
