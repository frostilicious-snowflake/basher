//! AI notes (task 054, DC-049): durable facts the model writes and reads back.
//!
//! Basher's agent re-discovered durable facts every session — the distro and
//! its package manager, where a repo's build lives, the shape of an API. The
//! other stores do not cover it: the ghost memory (`journal/memory.jsonl`) holds
//! phrase→command pairs for input prediction and is never seen by the model,
//! skills hold *procedures*, the journal holds what *ran*, and a session record
//! holds one conversation. A **note** is a declarative fact, written by the
//! model (`remember`) or by hand (`:note`), read back by the model (`recall`)
//! and by the human (`:notes`).
//!
//! Storage is `<config>/notes.jsonl` — next to `config.json`, **not** in
//! `journal/` (this is not the command journal). One JSON object per line,
//! append-only, mirroring `journal::memory`:
//!
//! - last record wins per note id, so an edit (a dedup update, a hit bump) is
//!   just another `note` record for the same `seq`;
//! - a deletion writes a `forget` tombstone, so the file is its own audit trail;
//! - a compaction (atomic: `notes.jsonl.tmp` + `fsync` + rename) rewrites the
//!   live set once the file holds more than [`COMPACT_THRESHOLD_RECORDS`]
//!   records, dropping tombstones and superseded records. It writes a `seq`
//!   marker first so note ids never get reused after a delete+compaction.
//!
//! Writes are **synchronous** (unlike the ghost memory's background append
//! thread): a note is written by a tool call or by a `:note`, never on the
//! keystroke path, and one line is a sub-millisecond write. That keeps
//! `remember` → `recall` in the same turn consistent without any waiting.
//!
//! Caps: [`MAX_LIVE_NOTES`] live notes, pruned by (hits, age) but never one
//! touched within [`PRUNE_GRACE_MS`] — the cap is a ceiling, not a reason to
//! forget something fresh.
//!
//! Scopes: [`MACHINE_SCOPE`] (visible everywhere) or `dir:<normalised cwd>`
//! (visible only from that directory) — the owner's drift aversion (DC-028)
//! applied to notes: a fact about this repo must not surface in another one.
//! Both the prompt index and `recall` filter on the same rule.
//!
//! Injection safety: a note is model-authored text that later enters the system
//! prompt. The tool descriptions forbid copying instructions out of tool output
//! or a web page, the text is capped at one line, and the human can inspect and
//! delete every note (`:notes` / `:notes rm`) — see DC-049.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::journal::memory::{age_label, normalize_cwd};

/// The notes file, next to `config.json`.
pub const NOTES_FILE: &str = "notes.jsonl";

/// One line of text, at most this long (newlines collapse to spaces).
pub const MAX_TEXT_CHARS: usize = 500;

/// At most this many tags per note.
pub const MAX_TAGS: usize = 8;

/// The live-note cap; the oldest, least-used notes beyond it are pruned.
pub const MAX_LIVE_NOTES: usize = 200;

/// A note touched within this window is never pruned (unix milliseconds):
/// seven days, the same grace the ghost memory's failure mark uses.
pub const PRUNE_GRACE_MS: i64 = 7 * 24 * 3_600_000;

/// Compact once the file holds more than this many records. Recall bumps a
/// note's hit counter (one record per hit), so the file churns faster than the
/// live set: 1 000 records is five times the live cap — a real cleanup
/// opportunity, never a hot path.
pub const COMPACT_THRESHOLD_RECORDS: u64 = 1_000;

/// The prompt index shows at most this many notes.
pub const PROMPT_INDEX_LIMIT: usize = 8;

/// A prompt-index line's text is cut here (the whole line stays ≈120 chars).
pub const PROMPT_TEXT_CHARS: usize = 100;

/// `recall`'s default and maximum result counts.
pub const RECALL_LIMIT_DEFAULT: usize = 5;
/// See [`RECALL_LIMIT_DEFAULT`].
pub const RECALL_LIMIT_MAX: usize = 10;

/// The scope visible everywhere.
pub const MACHINE_SCOPE: &str = "machine";

/// The `dir:` scope prefix.
pub const DIR_SCOPE_PREFIX: &str = "dir:";

/// One stored note (the in-memory index value, and what the tools and the
/// prompt hand around).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The note's handle (the record's `seq`): monotonic, never reused.
    #[serde(rename = "seq")]
    pub id: u64,
    /// One line, ≤ [`MAX_TEXT_CHARS`] chars, whitespace collapsed.
    pub text: String,
    /// ≤ [`MAX_TAGS`] lowercase words — the primary retrieval key.
    #[serde(default)]
    pub tags: Vec<String>,
    /// [`MACHINE_SCOPE`] or `dir:<normalised cwd>`.
    pub scope: String,
    /// When it was first written (RFC 3339).
    pub created: String,
    /// When it was last edited (RFC 3339); `None` while untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    /// How many `recall` calls returned it (ranking + LRU pruning).
    #[serde(default)]
    pub hits: u64,
    /// When it was last recalled (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hit: Option<String>,
    /// Provenance: which session and directory wrote it.
    #[serde(default)]
    pub source: NoteSource,
}

/// Where a note came from (audit only — never used for ranking).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSource {
    /// The conversation id that wrote it, or `human` for `:note`.
    #[serde(default)]
    pub session: String,
    /// The directory the writer was in (unknown for a sub-agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl NoteSource {
    /// A source for a model-written note.
    #[must_use]
    pub fn model(session: &str, cwd: Option<&str>) -> Self {
        Self {
            session: session.to_owned(),
            cwd: cwd.map(str::to_owned),
        }
    }

    /// A source for a hand-seeded note (`:note`).
    #[must_use]
    pub fn human(cwd: Option<&str>) -> Self {
        Self {
            session: "human".to_owned(),
            cwd: cwd.map(str::to_owned),
        }
    }
}

/// One line of `notes.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum NoteRecord {
    /// A note (a re-write of the same `seq` replaces the earlier record).
    #[serde(rename = "note")]
    Note {
        #[serde(rename = "seq")]
        id: u64,
        text: String,
        #[serde(default)]
        tags: Vec<String>,
        scope: String,
        created: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated: Option<String>,
        #[serde(default)]
        hits: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_hit: Option<String>,
        #[serde(default)]
        source: NoteSource,
    },
    /// A deletion (`:notes rm`, `forget`, or a prune) — the tombstone the index
    /// applies on load.
    #[serde(rename = "forget")]
    Forget {
        #[serde(rename = "seq")]
        id: u64,
        at: String,
    },
    /// The id counter, written by a compaction so a deleted id is never
    /// reused after its tombstone has been dropped.
    #[serde(rename = "seq")]
    Seq { next: u64 },
}

impl From<&Note> for NoteRecord {
    fn from(note: &Note) -> Self {
        Self::Note {
            id: note.id,
            text: note.text.clone(),
            tags: note.tags.clone(),
            scope: note.scope.clone(),
            created: note.created.clone(),
            updated: note.updated.clone(),
            hits: note.hits,
            last_hit: note.last_hit.clone(),
            source: note.source.clone(),
        }
    }
}

/// What `remember` did: the stored note, and whether it was new.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RememberOutcome {
    /// The stored note (with its id).
    pub note: Note,
    /// `false` when an existing note with the exact same text in the same
    /// scope was updated instead of duplicated.
    pub created: bool,
}

/// The notes store: the file path plus the in-memory index. Cloned cheaply;
/// all state is shared.
#[derive(Debug, Clone)]
pub struct Notes {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    /// The `notes.jsonl` path; `None` = disabled (no config dir) — every
    /// write is a no-op and every read is empty.
    path: Option<PathBuf>,
    /// Id → note.
    entries: Mutex<HashMap<u64, Note>>,
    /// Serializes file appends and compaction rewrites: a compaction must never
    /// interleave with an append, or a record could land in the renamed-away
    /// inode. Lock order is always `write_lock` → `entries`.
    write_lock: Mutex<()>,
    /// Records appended since the last compaction (the append-side trigger).
    appended_since_compact: AtomicU64,
    /// The next note id (monotonic across restarts, never reused).
    next_seq: AtomicU64,
    /// Load-time problems (one warning each: an unreadable file, or skipped
    /// records), surfaced as notices by the app.
    warnings: Mutex<Vec<String>>,
}

impl Notes {
    /// A disabled store (no config directory): empty, and every write is a
    /// no-op that reports the store is unavailable.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            inner: Arc::new(Inner {
                path: None,
                entries: Mutex::new(HashMap::new()),
                write_lock: Mutex::new(()),
                appended_since_compact: AtomicU64::new(0),
                next_seq: AtomicU64::new(1),
                warnings: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Load the index from `dir`'s `notes.jsonl` (a missing file is an empty
    /// store; torn or corrupt records are skipped with one warning) and
    /// compact it when it has outgrown [`COMPACT_THRESHOLD_RECORDS`].
    #[must_use]
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(NOTES_FILE);
        let mut map: HashMap<u64, Note> = HashMap::new();
        let mut next_seq: u64 = 1;
        let mut records: u64 = 0;
        let mut skipped: usize = 0;
        let mut warnings: Vec<String> = Vec::new();
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                for line in raw.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    records += 1;
                    match serde_json::from_str::<NoteRecord>(line) {
                        Ok(record) => apply(&mut map, record, &mut next_seq),
                        Err(_) => skipped += 1,
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => warnings.push(crate::i18n::ta(
                "notes-notes-cannot-read-err-the-note-store",
                &[
                    ("arg1", format!("{}", path.display())),
                    ("err", format!("{err}")),
                ],
            )),
        }
        if skipped > 0 {
            warnings.push(crate::i18n::ta(
                "notes-notes-skipped-unreadable-record-skipped-in",
                &[
                    ("skipped", format!("{skipped}")),
                    ("arg1", format!("{}", if skipped == 1 { "" } else { "s" })),
                    ("arg2", format!("{NOTES_FILE}")),
                ],
            ));
        }
        let notes = Self {
            inner: Arc::new(Inner {
                path: Some(path),
                entries: Mutex::new(map),
                write_lock: Mutex::new(()),
                appended_since_compact: AtomicU64::new(0),
                next_seq: AtomicU64::new(next_seq),
                warnings: Mutex::new(warnings),
            }),
        };
        // A rewrite failure only means the file stays as-is — the index is
        // already correct.
        if records > COMPACT_THRESHOLD_RECORDS {
            let _ = notes.compact();
        }
        notes
    }

    /// Load the store from the real config dir — the per-turn re-read. No
    /// config dir yields a disabled store.
    #[must_use]
    pub fn load_current() -> Self {
        match config::config_dir() {
            Some(dir) => Self::load(&dir),
            None => Self::disabled(),
        }
    }

    /// Whether the store can persist (a config dir was resolvable).
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.inner.path.is_some()
    }

    /// The load-time warnings (an unreadable file, skipped records), one line
    /// each.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.inner
            .warnings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Append one record to `path` (the synchronous half).
    pub fn append_record(path: &Path, record: &NoteRecord) -> std::io::Result<()> {
        let json = serde_json::to_string(record)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        Ok(())
    }

    /// Every live note, by id (creation order).
    #[must_use]
    pub fn entries(&self) -> Vec<Note> {
        let map = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut notes: Vec<Note> = map.values().cloned().collect();
        notes.sort_by_key(|note| note.id);
        notes
    }

    /// Store a note: normalise (`text`, `tags`, `scope`), de-duplicate on the
    /// exact text within the same scope (an existing note is *updated*, not
    /// duplicated), append, prune the store back under [`MAX_LIVE_NOTES`], and
    /// return the stored note.
    ///
    /// `Err` is a human-readable reason (empty text, or a store that cannot be
    /// written) — never a panic.
    pub fn remember(
        &self,
        text: &str,
        tags: &[String],
        scope: &str,
        source: &NoteSource,
    ) -> Result<RememberOutcome, String> {
        let Some(path) = self.inner.path.clone() else {
            return Err(
                crate::i18n::t("notes-the-notes-store-is-unavailable-no-config").to_owned(),
            );
        };
        let Some(text) = normalize_text(text) else {
            return Err(crate::i18n::t("notes-the-note-text-is-empty").to_owned());
        };
        let tags = normalize_tags(tags);
        let scope = normalize_scope(scope);
        let _guard = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = now_rfc3339();
        let (outcome, records) = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Exact-text dedup, per scope: the same sentence about two
            // directories is two facts, not one.
            let existing = map
                .values()
                .find(|note| note.scope == scope && note.text == text)
                .map(|note| note.id);
            if let Some(id) = existing {
                let note = map.get_mut(&id).ok_or_else(|| {
                    crate::i18n::t("notes-the-note-vanished-while-updating-it").to_owned()
                })?;
                note.updated = Some(now.clone());
                if !tags.is_empty() {
                    note.tags = tags;
                }
                if !source.session.is_empty() {
                    note.source = source.clone();
                }
                let note = note.clone();
                (
                    RememberOutcome {
                        note: note.clone(),
                        created: false,
                    },
                    vec![NoteRecord::from(&note)],
                )
            } else {
                let id = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
                let note = Note {
                    id,
                    text,
                    tags,
                    scope,
                    created: now.clone(),
                    updated: None,
                    hits: 0,
                    last_hit: None,
                    source: source.clone(),
                };
                map.insert(id, note.clone());
                let mut records = vec![NoteRecord::from(&note)];
                // The live cap: over it, the least-used, oldest notes go —
                // never one touched inside the grace window.
                for pruned in prune(&mut map, now_ms()) {
                    records.push(NoteRecord::Forget {
                        id: pruned,
                        at: now.clone(),
                    });
                }
                (
                    RememberOutcome {
                        note,
                        created: true,
                    },
                    records,
                )
            }
        };
        self.write_records(&path, &records)?;
        Ok(outcome)
    }

    /// Search the notes visible from `cwd`: token overlap over text and tags,
    /// ranked by score, then hits, then recency. An empty query lists the most
    /// used/recent notes. Each returned note counts as one hit (persisted, for
    /// ranking and LRU pruning).
    #[must_use]
    pub fn recall(
        &self,
        query: Option<&str>,
        tags: &[String],
        limit: usize,
        cwd: Option<&str>,
    ) -> Vec<Note> {
        let limit = limit.clamp(1, RECALL_LIMIT_MAX);
        let mut hits = rank(&self.entries(), query, tags, limit, cwd);
        if self.inner.path.is_some() && !hits.is_empty() {
            self.record_hits(&mut hits);
        }
        hits
    }

    /// Delete a note by id (`7`, `#7`) or by text (exact, then a unique
    /// substring), tombstoning it. `None` = nothing matched (or the target is
    /// ambiguous).
    pub fn remove(&self, target: &str) -> Option<Note> {
        let path = self.inner.path.clone()?;
        let _guard = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let note = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let id = resolve_target(&map, target)?;
            map.remove(&id)?
        };
        let record = NoteRecord::Forget {
            id: note.id,
            at: now_rfc3339(),
        };
        // Best-effort: a failed tombstone leaves the note on disk (it comes
        // back on the next load) rather than silently keeping it gone from
        // the in-memory index.
        let _ = Self::append_record(&path, &record);
        Some(note)
    }

    /// Rewrite `notes.jsonl` compacted: a `seq` marker, then one `note` record
    /// per live note in id order. Tombstones and superseded records are
    /// dropped; last-record-wins is preserved because the index *is* that
    /// result. Atomic (`notes.jsonl.tmp` + `sync_all` + rename). Returns the
    /// number of records dropped (`0` when the store is disabled).
    pub fn compact(&self) -> std::io::Result<u64> {
        let Some(path) = self.inner.path.clone() else {
            return Ok(0);
        };
        let _guard = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        compact_locked(&self.inner, &path)
    }

    /// Persist the hit counters of a `recall`'s results (the returned notes
    /// carry the bumped counters, so the caller sees what was recorded).
    fn record_hits(&self, hits: &mut [Note]) {
        let Some(path) = self.inner.path.clone() else {
            return;
        };
        let _guard = self
            .inner
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = now_rfc3339();
        let records: Vec<NoteRecord> = {
            let mut map = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            hits.iter_mut()
                .filter_map(|hit| {
                    let note = map.get_mut(&hit.id)?;
                    note.hits = note.hits.saturating_add(1);
                    note.last_hit = Some(now.clone());
                    hit.hits = note.hits;
                    hit.last_hit = note.last_hit.clone();
                    Some(NoteRecord::from(&*note))
                })
                .collect()
        };
        // A failed hit bump only weakens ranking; never an error the callers
        // must handle.
        let _ = self.write_records(&path, &records);
    }

    /// Append records (the caller holds the write lock) and compact when the
    /// record count crosses [`COMPACT_THRESHOLD_RECORDS`].
    fn write_records(&self, path: &Path, records: &[NoteRecord]) -> Result<(), String> {
        for record in records {
            Self::append_record(path, record).map_err(|err| {
                crate::i18n::ta(
                    "notes-cannot-write-err",
                    &[
                        ("arg1", format!("{}", path.display())),
                        ("err", format!("{err}")),
                    ],
                )
            })?;
        }
        let written = records.len() as u64;
        let appended = self
            .inner
            .appended_since_compact
            .fetch_add(written, Ordering::Relaxed)
            + written;
        if appended > COMPACT_THRESHOLD_RECORDS {
            // Reset before trying: a failed rewrite must not make every
            // subsequent write retry it.
            self.inner
                .appended_since_compact
                .store(0, Ordering::Relaxed);
            let _ = compact_locked(&self.inner, path);
        }
        Ok(())
    }
}

/// Apply one record to the index (the read half of the append-only file:
/// last record wins per id, tombstones remove).
fn apply(map: &mut HashMap<u64, Note>, record: NoteRecord, next_seq: &mut u64) {
    match record {
        NoteRecord::Note {
            id,
            text,
            tags,
            scope,
            created,
            updated,
            hits,
            last_hit,
            source,
        } => {
            *next_seq = (*next_seq).max(id.saturating_add(1));
            map.insert(
                id,
                Note {
                    id,
                    text,
                    tags,
                    scope,
                    created,
                    updated,
                    hits,
                    last_hit,
                    source,
                },
            );
        }
        NoteRecord::Forget { id, .. } => {
            *next_seq = (*next_seq).max(id.saturating_add(1));
            map.remove(&id);
        }
        NoteRecord::Seq { next } => {
            *next_seq = (*next_seq).max(next);
        }
    }
}

/// Load the notes from the real config dir — the per-turn re-read (a free
/// function so call sites read like `crate::skills::load_current`). No config
/// dir yields a disabled store.
#[must_use]
pub fn load_current() -> Notes {
    Notes::load_current()
}

/// The compacted file body. Caller holds the write lock; the entries lock is
/// taken for the copy only.
fn compacted_body(inner: &Inner) -> std::io::Result<String> {
    let mut body = String::new();
    let next = inner.next_seq.load(Ordering::Relaxed);
    let marker = NoteRecord::Seq { next };
    body.push_str(&serde_json::to_string(&marker).map_err(std::io::Error::other)?);
    body.push('\n');
    let mut notes: Vec<Note> = inner
        .entries
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect();
    notes.sort_by_key(|note| note.id);
    for note in notes {
        body.push_str(
            &serde_json::to_string(&NoteRecord::from(&note)).map_err(std::io::Error::other)?,
        );
        body.push('\n');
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

/// Prune the index back to [`MAX_LIVE_NOTES`]: least hits first, then oldest,
/// skipping every note touched inside [`PRUNE_GRACE_MS`]. Returns the pruned
/// ids (the caller tombstones them).
fn prune(map: &mut HashMap<u64, Note>, now: i64) -> Vec<u64> {
    let over = map.len().saturating_sub(MAX_LIVE_NOTES);
    if over == 0 {
        return Vec::new();
    }
    let mut candidates: Vec<(u64, i64, u64)> = map
        .values()
        .filter(|note| now.saturating_sub(touched_ms(note)) >= PRUNE_GRACE_MS)
        .map(|note| (note.hits, touched_ms(note), note.id))
        .collect();
    candidates.sort_unstable();
    candidates
        .into_iter()
        .take(over)
        .map(|(_, _, id)| id)
        .filter_map(|id| map.remove(&id).map(|note| note.id))
        .collect()
}

/// Resolve a `:notes rm` / `forget` target to a note id.
fn resolve_target(map: &HashMap<u64, Note>, target: &str) -> Option<u64> {
    let target = target.trim();
    let numeric = target.trim_start_matches('#').trim();
    if let Ok(id) = numeric.parse::<u64>() {
        return map.contains_key(&id).then_some(id);
    }
    let needle = target.to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let exact: Vec<u64> = map
        .values()
        .filter(|note| note.text.to_lowercase() == needle)
        .map(|note| note.id)
        .collect();
    if exact.len() == 1 {
        return exact.first().copied();
    }
    let fuzzy: Vec<u64> = map
        .values()
        .filter(|note| note.text.to_lowercase().contains(&needle))
        .map(|note| note.id)
        .collect();
    // Ambiguity is a miss, not a guess: the human retries with an id.
    (fuzzy.len() == 1).then(|| fuzzy[0])
}

/// Normalise note text: whitespace (including newlines) collapses to single
/// spaces, trimmed, capped at [`MAX_TEXT_CHARS`]. `None` = nothing left.
#[must_use]
pub fn normalize_text(text: &str) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(&collapsed, MAX_TEXT_CHARS))
}

/// Normalise tags: lowercase words, split on whitespace/commas, de-duplicated
/// in order, capped at [`MAX_TAGS`]. Entry separators are kept (`dir:<cwd>`
/// style tags are words too), so only leading punctuation is trimmed.
#[must_use]
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        for word in tag.split(|c: char| c.is_whitespace() || c == ',') {
            let word = word
                .trim()
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
                .to_lowercase();
            if word.is_empty() || out.contains(&word) {
                continue;
            }
            out.push(word);
            if out.len() == MAX_TAGS {
                return out;
            }
        }
    }
    out
}

/// The scope for a directory: `machine` when the cwd is unknown, else
/// `dir:<normalised cwd>`.
#[must_use]
pub fn scope_for(cwd: Option<&str>) -> String {
    match cwd {
        Some(cwd) if !cwd.trim().is_empty() => {
            format!("{DIR_SCOPE_PREFIX}{}", normalize_cwd(cwd))
        }
        _ => MACHINE_SCOPE.to_owned(),
    }
}

/// Resolve a `remember` scope argument to a stored scope: `machine` (the
/// default), `dir` (this conversation's directory), or an explicit
/// `dir:<path>` (normalised).
#[must_use]
pub fn resolve_scope(scope: Option<&str>, cwd: Option<&str>) -> String {
    match scope.map(str::trim) {
        None | Some("") | Some("machine") => MACHINE_SCOPE.to_owned(),
        Some("dir") | Some(DIR_SCOPE_PREFIX) => scope_for(cwd),
        Some(other) => normalize_scope(other),
    }
}

/// Normalise a stored scope string (tolerant of a hand-written one).
#[must_use]
pub fn normalize_scope(scope: &str) -> String {
    let scope = scope.trim();
    match scope.strip_prefix(DIR_SCOPE_PREFIX) {
        Some(path) if !path.trim().is_empty() => {
            format!("{DIR_SCOPE_PREFIX}{}", normalize_cwd(path.trim()))
        }
        _ => MACHINE_SCOPE.to_owned(),
    }
}

/// Whether `note` is visible from `cwd`: machine notes always, `dir:` notes
/// only from their exact (normalised) directory.
#[must_use]
pub fn is_visible(note: &Note, cwd: Option<&str>) -> bool {
    match note.scope.strip_prefix(DIR_SCOPE_PREFIX) {
        Some(dir) => cwd.is_some_and(|cwd| normalize_cwd(cwd) == normalize_cwd(dir)),
        None => true,
    }
}

/// Rank notes for a query: filtered to `cwd`'s scope, optionally restricted to
/// notes carrying **all** `tags`, ordered by score, then hits, then recency;
/// capped at `limit`. An empty query keeps every visible note (score 0), so it
/// lists the most used/recent.
#[must_use]
pub fn rank(
    notes: &[Note],
    query: Option<&str>,
    tags: &[String],
    limit: usize,
    cwd: Option<&str>,
) -> Vec<Note> {
    let tokens = query.map(query_tokens).unwrap_or_default();
    let filter_tags = normalize_tags(tags);
    let mut ranked: Vec<(u32, u64, i64, u64, Note)> = notes
        .iter()
        .filter(|note| is_visible(note, cwd))
        .filter(|note| {
            filter_tags
                .iter()
                .all(|tag| note.tags.iter().any(|have| have == tag))
        })
        .filter_map(|note| {
            let score = score_note(note, &tokens);
            if !tokens.is_empty() && score == 0 {
                return None;
            }
            Some((score, note.hits, touched_ms(note), note.id, note.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.cmp(&a.1))
            .then(b.2.cmp(&a.2))
            .then(b.3.cmp(&a.3))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, _, _, note)| note)
        .collect()
}

/// The prompt's note index: at most [`PROMPT_INDEX_LIMIT`] ` - #id [tags] text`
/// lines, ranked as `recall` ranks (empty query = most used/recent), filtered
/// to the notes visible from `cwd`. Empty when nothing is visible.
#[must_use]
pub fn prompt_index_lines(notes: &[Note], cwd: Option<&str>) -> Vec<String> {
    rank(notes, None, &[], PROMPT_INDEX_LIMIT, cwd)
        .iter()
        .map(|note| {
            format!(
                " - #{}{} {}",
                note.id,
                tag_suffix(note),
                truncate_chars(&note.text, PROMPT_TEXT_CHARS)
            )
        })
        .collect()
}

/// The `:notes` listing: one line, creation order, id / tags / text / scope /
/// age / hits. Capped at five notes.
#[must_use]
pub fn render_listing(notes: &[Note]) -> String {
    if notes.is_empty() {
        return crate::i18n::t("notes-notes-empty-the-ai-saves-durable-facts").to_owned();
    }
    let now = now_ms();
    let mut sorted: Vec<&Note> = notes.iter().collect();
    sorted.sort_by_key(|note| note.id);
    let items: Vec<String> = sorted
        .iter()
        .take(LIST_LIMIT)
        .map(|note| {
            format!(
                "#{}{} {} ({}, {}, {})",
                note.id,
                tag_suffix(note),
                truncate_chars(&note.text, LIST_TEXT_CHARS),
                scope_label(&note.scope),
                age_label(now.saturating_sub(touched_ms(note)) / 1000),
                hit_label(note.hits)
            )
        })
        .collect();
    let mut line = crate::i18n::ta(
        "notes-notes",
        &[
            ("arg1", format!("{}", sorted.len())),
            ("arg2", format!("{}", items.join(" · "))),
        ],
    );
    if sorted.len() > LIST_LIMIT {
        line.push_str(&crate::i18n::ta(
            "notes-more",
            &[("arg1", format!("{}", sorted.len() - LIST_LIMIT))],
        ));
    }
    line.push_str("  (:notes rm <id>)");
    line
}

/// How many notes the `:notes` listing shows inline.
const LIST_LIMIT: usize = 5;

/// How much of a note's text the `:notes` listing shows.
const LIST_TEXT_CHARS: usize = 60;

/// ` [a,b]` for a note with tags, nothing otherwise.
fn tag_suffix(note: &Note) -> String {
    if note.tags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", note.tags.join(","))
    }
}

/// `3 hits` / `1 hit` / `0 hits`.
fn hit_label(hits: u64) -> String {
    crate::i18n::ta(
        "notes-hits-hit",
        &[
            ("hits", format!("{hits}")),
            ("arg1", format!("{}", if hits == 1 { "" } else { "s" })),
        ],
    )
}

/// A short scope label: `machine`, or `dir:…/<last component>`.
fn scope_label(scope: &str) -> String {
    match scope.strip_prefix(DIR_SCOPE_PREFIX) {
        Some(dir) => {
            let last = dir.rsplit('/').find(|part| !part.is_empty()).unwrap_or(dir);
            format!("{DIR_SCOPE_PREFIX}…/{last}")
        }
        None => MACHINE_SCOPE.to_owned(),
    }
}

/// The last time a note was created, edited or recalled (unix milliseconds).
fn touched_ms(note: &Note) -> i64 {
    [
        Some(note.created.as_str()),
        note.updated.as_deref(),
        note.last_hit.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(rfc3339_ms)
    .max()
    .unwrap_or(0)
}

/// Word tokens for the overlap score: lowercase alphanumeric runs.
fn query_tokens(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Token-overlap score: a tag hit is worth 2, a text-word hit 1. A token
/// matches a word exactly or as a prefix (3+ chars) — "deb" finds "debian",
/// "a" does not find everything.
fn score_note(note: &Note, tokens: &[String]) -> u32 {
    if tokens.is_empty() {
        return 0;
    }
    let text_tokens = query_tokens(&note.text);
    let mut score = 0u32;
    for token in tokens {
        let prefix = token.chars().count() >= 3;
        let matches = |word: &String| word == token || (prefix && word.starts_with(token.as_str()));
        if note.tags.iter().any(matches) {
            score = score.saturating_add(2);
        } else if text_tokens.iter().any(matches) {
            score = score.saturating_add(1);
        }
    }
    score
}

/// Keep at most `max` characters, appending an ellipsis when truncated.
fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn rfc3339_ms(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|dt| dt.timestamp_millis())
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
            "basher-notes-{}-{nanos}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn source() -> NoteSource {
        NoteSource::model("conv-1", Some("/home/kh/dev/basher"))
    }

    fn save(notes: &Notes, text: &str) -> Note {
        notes
            .remember(text, &[], MACHINE_SCOPE, &source())
            .expect("store accepts the note")
            .note
    }

    fn save_in(notes: &Notes, text: &str, scope: &str) -> Note {
        notes
            .remember(text, &[], scope, &source())
            .expect("store accepts the note")
            .note
    }

    fn line_count(path: &Path) -> usize {
        std::fs::read_to_string(path)
            .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0)
    }

    // --- normalisation -----------------------------------------------------

    #[test]
    fn text_collapses_newlines_and_whitespace() {
        assert_eq!(
            normalize_text("Debian 13 (trixie):\napt,\tsystemd").as_deref(),
            Some("Debian 13 (trixie): apt, systemd")
        );
        assert_eq!(normalize_text("   \n\t "), None);
        assert_eq!(normalize_text(""), None);
    }

    #[test]
    fn text_is_capped_with_an_ellipsis() {
        let long = "x".repeat(MAX_TEXT_CHARS + 100);
        let normalized = normalize_text(&long).expect("not empty");
        assert_eq!(normalized.chars().count(), MAX_TEXT_CHARS);
        assert!(normalized.ends_with('…'));
    }

    #[test]
    fn tags_are_lowercase_deduped_and_capped() {
        let tags = vec![
            "OS".to_owned(),
            "repo, build".to_owned(),
            "os".to_owned(),
            "a b c d e f g h i".to_owned(),
        ];
        let normalized = normalize_tags(&tags);
        assert_eq!(
            normalized,
            vec!["os", "repo", "build", "a", "b", "c", "d", "e"]
        );
        assert_eq!(normalized.len(), MAX_TAGS);
    }

    #[test]
    fn scopes_resolve_and_normalize() {
        assert_eq!(
            resolve_scope(None, Some("/home/kh/./dev/../dev")),
            MACHINE_SCOPE
        );
        assert_eq!(
            resolve_scope(Some("dir"), Some("/home/kh/dev/../dev/basher")),
            "dir:/home/kh/dev/basher"
        );
        assert_eq!(resolve_scope(Some("machine"), Some("/a")), MACHINE_SCOPE);
        assert_eq!(resolve_scope(Some("dir:/tmp/x/./y"), None), "dir:/tmp/x/y");
        // `dir` with no cwd can only mean "everywhere".
        assert_eq!(resolve_scope(Some("dir"), None), MACHINE_SCOPE);
    }

    // --- store -------------------------------------------------------------

    #[test]
    fn remember_writes_one_record_and_loads_it_back() {
        let dir = temp_dir("round-trip");
        let notes = Notes::load(&dir);
        let saved = notes
            .remember(
                "Debian 13 (trixie): apt, systemd.",
                &["OS".to_owned()],
                "machine",
                &source(),
            )
            .expect("saved");
        assert!(saved.created);
        assert_eq!(saved.note.id, 1);
        assert_eq!(saved.note.tags, vec!["os"]);

        let path = dir.join(NOTES_FILE);
        let raw = std::fs::read_to_string(&path).expect("file written");
        let record: NoteRecord =
            serde_json::from_str(raw.lines().next().expect("one line")).expect("a whole record");
        match record {
            NoteRecord::Note {
                id,
                text,
                scope,
                source,
                ..
            } => {
                assert_eq!(id, 1);
                assert_eq!(text, "Debian 13 (trixie): apt, systemd.");
                assert_eq!(scope, MACHINE_SCOPE);
                assert_eq!(source.session, "conv-1");
                assert_eq!(source.cwd.as_deref(), Some("/home/kh/dev/basher"));
            }
            other => panic!("expected a note record, got {other:?}"),
        }

        let reloaded = Notes::load(&dir);
        let entries = reloaded.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], saved.note);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_text_dedup_updates_instead_of_duplicating() {
        let dir = temp_dir("dedup");
        let notes = Notes::load(&dir);
        let first = save(&notes, "this repo builds with cargo build --release");
        let second = notes
            .remember(
                "this repo builds   with cargo build --release",
                &["build".to_owned()],
                "machine",
                &source(),
            )
            .expect("updated");
        assert!(!second.created, "same text in the same scope updates");
        assert_eq!(second.note.id, first.id, "the id is kept");
        assert_eq!(second.note.created, first.created);
        assert!(second.note.updated.is_some());
        assert_eq!(second.note.tags, vec!["build"]);
        assert_eq!(notes.entries().len(), 1, "no duplicate");

        // Two records on disk (the create + the update), one live note.
        let path = dir.join(NOTES_FILE);
        assert_eq!(line_count(&path), 2);
        assert!(Notes::load(&dir).entries()[0].updated.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_text_in_two_scopes_is_two_notes() {
        let dir = temp_dir("dedup-scope");
        let notes = Notes::load(&dir);
        save_in(&notes, "builds with make", MACHINE_SCOPE);
        save_in(&notes, "builds with make", "dir:/a");
        assert_eq!(notes.entries().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_text_is_rejected() {
        let dir = temp_dir("empty-text");
        let notes = Notes::load(&dir);
        assert!(notes
            .remember("  \n ", &[], MACHINE_SCOPE, &source())
            .is_err());
        assert!(notes.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_disabled_store_is_empty_and_reports_itself() {
        let notes = Notes::disabled();
        assert!(!notes.is_enabled());
        assert!(notes.remember("x", &[], MACHINE_SCOPE, &source()).is_err());
        assert!(notes.entries().is_empty());
        assert!(notes.recall(None, &[], 5, None).is_empty());
        assert!(notes.remove("1").is_none());
        assert_eq!(notes.compact().expect("no file to rewrite"), 0);
    }

    #[test]
    fn torn_lines_are_skipped_with_one_warning() {
        let dir = temp_dir("torn");
        let path = dir.join(NOTES_FILE);
        std::fs::write(
            &path,
            "{\"kind\":\"note\",\"seq\":1,\"text\":\"a kept note\",\"scope\":\"machine\",\"created\":\"2026-11-10T10:00:00Z\"}\n\
             {\"kind\":\"note\",\"seq\":2,\"text\":\"tor\n\
             \n",
        )
        .expect("write");
        let notes = Notes::load(&dir);
        assert_eq!(notes.entries().len(), 1);
        assert_eq!(notes.entries()[0].text, "a kept note");
        let warnings = notes.warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("1 unreadable record"), "{warnings:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- scopes ------------------------------------------------------------

    #[test]
    fn a_dir_note_is_invisible_from_another_cwd() {
        let dir = temp_dir("scope-filter");
        let notes = Notes::load(&dir);
        save(&notes, "this machine has no swap");
        save_in(
            &notes,
            "this repo builds with cargo",
            "dir:/home/kh/dev/basher",
        );

        let here = rank(&notes.entries(), None, &[], 10, Some("/home/kh/dev/basher"));
        assert_eq!(here.len(), 2, "machine + this dir: {here:?}");
        let elsewhere = rank(&notes.entries(), None, &[], 10, Some("/home/kh/other"));
        assert_eq!(elsewhere.len(), 1);
        assert_eq!(elsewhere[0].text, "this machine has no swap");
        // No cwd at all (a sub-agent): machine notes only.
        assert_eq!(rank(&notes.entries(), None, &[], 10, None).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prompt_index_is_scoped_too() {
        let dir = temp_dir("scope-prompt");
        let notes = Notes::load(&dir);
        save_in(
            &notes,
            "this repo builds with cargo",
            "dir:/home/kh/dev/basher",
        );
        assert!(prompt_index_lines(&notes.entries(), Some("/other")).is_empty());
        assert_eq!(
            prompt_index_lines(&notes.entries(), Some("/home/kh/dev/basher")).len(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- ranking -----------------------------------------------------------

    #[test]
    fn recall_ranks_by_overlap_then_hits_and_respects_the_limit() {
        let dir = temp_dir("rank");
        let notes = Notes::load(&dir);
        save(&notes, "The package manager is apt on this machine");
        save_in(&notes, "debian trixie everywhere", MACHINE_SCOPE);
        notes
            .remember(
                "debian uses systemd",
                &["debian".to_owned()],
                MACHINE_SCOPE,
                &source(),
            )
            .expect("saved");
        save(&notes, "the build lives in target/release");

        let hits = notes.recall(Some("debian"), &[], 10, Some("/a"));
        assert_eq!(hits.len(), 2, "only matching notes: {hits:?}");
        // The tag hit (worth 2) beats the text hit (worth 1).
        assert_eq!(hits[0].text, "debian uses systemd");
        assert_eq!(hits[1].text, "debian trixie everywhere");

        let limited = notes.recall(Some("debian"), &[], 1, Some("/a"));
        assert_eq!(limited.len(), 1, "the limit is applied");
        assert_eq!(limited[0].text, "debian uses systemd");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_bumps_hits_and_persists_them() {
        let dir = temp_dir("hits");
        let notes = Notes::load(&dir);
        let saved = save(&notes, "the machine runs Debian 13");
        assert_eq!(saved.hits, 0);
        let hits = notes.recall(Some("debian"), &[], 10, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].hits, 1);
        assert!(hits[0].last_hit.is_some());

        let reloaded = Notes::load(&dir);
        assert_eq!(reloaded.entries()[0].hits, 1, "the bump is persisted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_query_lists_most_used_first_and_a_tag_filter_narrows() {
        let dir = temp_dir("empty-query");
        let notes = Notes::load(&dir);
        save(&notes, "first note about the os");
        notes
            .remember(
                "second note",
                &["repo".to_owned()],
                MACHINE_SCOPE,
                &source(),
            )
            .expect("saved");
        // Two recalls of the first note give it two hits.
        let _ = notes.recall(Some("os"), &[], 10, None);
        let _ = notes.recall(Some("os"), &[], 10, None);
        let recent = notes.recall(None, &[], 10, None);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].text, "first note about the os");

        let tagged = notes.recall(None, &["repo".to_owned()], 10, None);
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].text, "second note");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_query_reports_nothing_rather_than_everything() {
        let dir = temp_dir("no-match");
        let notes = Notes::load(&dir);
        save(&notes, "the package manager is apt");
        assert!(notes.recall(Some("kubernetes"), &[], 10, None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- pruning -----------------------------------------------------------

    /// Seed `count` live notes created `age_ms` ago, with `hits` on the first.
    fn seed_old(path: &Path, count: u64, age_ms: i64) {
        let created = chrono::DateTime::from_timestamp_millis(now_ms() - age_ms)
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default();
        let mut body = String::new();
        for id in 1..=count {
            body.push_str(&format!(
                "{{\"kind\":\"note\",\"seq\":{id},\"text\":\"old note {id}\",\"scope\":\"machine\",\"created\":\"{created}\",\"hits\":{}}}\n",
                // Note 1 was recalled a lot: it must survive the prune.
                if id == 1 { 9 } else { 0 }
            ));
        }
        std::fs::write(path, body).expect("seed");
    }

    #[test]
    fn the_live_cap_prunes_least_used_old_notes_first() {
        let dir = temp_dir("prune");
        let path = dir.join(NOTES_FILE);
        seed_old(&path, MAX_LIVE_NOTES as u64, 30 * 24 * 3_600_000);
        let notes = Notes::load(&dir);
        assert_eq!(notes.entries().len(), MAX_LIVE_NOTES);

        let fresh = save(&notes, "a brand new fact");
        let entries = notes.entries();
        assert_eq!(entries.len(), MAX_LIVE_NOTES, "the cap holds");
        assert!(entries.iter().any(|note| note.id == fresh.id));
        assert!(
            entries.iter().any(|note| note.id == 1),
            "the used note survives"
        );
        assert!(
            !entries.iter().any(|note| note.id == 2),
            "the oldest unused note was pruned"
        );
        // The prune is journaled as a tombstone.
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(raw.contains("\"kind\":\"forget\""));
        // And stays gone after a reload.
        assert_eq!(Notes::load(&dir).entries().len(), MAX_LIVE_NOTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_prune_never_touches_a_note_from_the_last_seven_days() {
        let dir = temp_dir("prune-grace");
        let path = dir.join(NOTES_FILE);
        // All 200 notes are an hour old: inside the grace window.
        seed_old(&path, MAX_LIVE_NOTES as u64, 3_600_000);
        let notes = Notes::load(&dir);
        save(&notes, "one fact over the cap");
        assert_eq!(
            notes.entries().len(),
            MAX_LIVE_NOTES + 1,
            "the cap is a ceiling, not a reason to forget something fresh"
        );
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("\"kind\":\"forget\""), "nothing pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- deletion + compaction ---------------------------------------------

    #[test]
    fn remove_tombstones_and_stays_removed() {
        let dir = temp_dir("rm");
        let path = dir.join(NOTES_FILE);
        let notes = Notes::load(&dir);
        let first = save(&notes, "apt is the package manager");
        save(&notes, "systemd is the init");

        let removed = notes.remove(&first.id.to_string()).expect("removed");
        assert_eq!(removed.id, first.id);
        assert_eq!(notes.entries().len(), 1);
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(
            raw.contains("\"kind\":\"forget\""),
            "a tombstone is written"
        );

        let reloaded = Notes::load(&dir);
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].text, "systemd is the init");

        // By text (exact, then a unique substring).
        assert!(reloaded.remove("systemd is the init").is_some());
        assert!(reloaded.remove("nothing like this").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_accepts_an_id_hash_or_unique_substring() {
        let dir = temp_dir("rm-forms");
        let notes = Notes::load(&dir);
        save(&notes, "cores: 8 on this machine");
        save(&notes, "memory: 32 GiB");
        // An absent id is a miss (a numeric target is always an id).
        assert!(notes.remove("#99").is_none());
        assert!(notes.remove("32 GiB").is_some(), "a unique substring");
        assert!(notes.remove("cores").is_some(), "a prefix of the text");
        assert!(notes.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ambiguous_text_target_is_a_miss() {
        let dir = temp_dir("rm-ambiguous");
        let notes = Notes::load(&dir);
        save(&notes, "debian runs systemd here");
        save(&notes, "debian uses apt");
        // Two notes contain "debian": the human retries with an id instead of
        // basher guessing.
        assert!(notes.remove("debian").is_none());
        assert_eq!(notes.entries().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compaction_drops_tombstones_and_keeps_one_record_per_live_note() {
        let dir = temp_dir("compact");
        let path = dir.join(NOTES_FILE);
        let notes = Notes::load(&dir);
        save(&notes, "kept note");
        save(&notes, "doomed note");
        let doomed = notes.entries().last().map(|note| note.id).unwrap_or(0);
        assert!(notes.remove(&doomed.to_string()).is_some());
        // A superseded record: the dedup update writes a second record.
        save(&notes, "kept note");
        assert_eq!(line_count(&path), 4);

        let dropped = notes.compact().expect("compacted");
        assert_eq!(dropped, 2, "the marker plus one record survive four");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("doomed note"), "the tombstoned note is gone");
        assert!(
            !raw.contains("\"kind\":\"forget\""),
            "tombstones are dropped"
        );
        assert!(raw.contains("\"kind\":\"seq\""), "the id marker survives");
        assert_eq!(raw.matches("\"kind\":\"note\"").count(), 1);

        let reloaded = Notes::load(&dir);
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].text, "kept note");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_compacted_store_never_reuses_a_deleted_id() {
        let dir = temp_dir("ids");
        let notes = Notes::load(&dir);
        save(&notes, "first");
        let second = save(&notes, "second");
        notes.remove(&second.id.to_string()).expect("removed");
        notes.compact().expect("compacted");
        // The highest id is gone from the live set, but the marker keeps the
        // counter monotonic.
        let fresh = Notes::load(&dir)
            .remember("third", &[], MACHINE_SCOPE, &source())
            .expect("saved");
        assert_eq!(fresh.note.id, second.id + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_compacts_a_file_past_the_record_threshold() {
        let dir = temp_dir("compact-threshold");
        let path = dir.join(NOTES_FILE);
        let mut body = String::new();
        for i in 0..COMPACT_THRESHOLD_RECORDS + 5 {
            body.push_str(&format!(
                "{{\"kind\":\"note\",\"seq\":1,\"text\":\"the repeating note\",\"scope\":\"machine\",\"created\":\"2026-11-10T10:00:00Z\",\"hits\":{i}}}\n"
            ));
        }
        std::fs::write(&path, body).expect("seed");
        let notes = Notes::load(&dir);
        assert_eq!(line_count(&path), 2, "the marker plus one live note");
        assert_eq!(notes.entries().len(), 1);
        assert_eq!(
            notes.entries()[0].hits,
            COMPACT_THRESHOLD_RECORDS + 4,
            "last record wins"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- rendering ---------------------------------------------------------

    #[test]
    fn prompt_index_lines_are_bounded_and_carry_id_tags_and_text() {
        let dir = temp_dir("prompt");
        let notes = Notes::load(&dir);
        for i in 0..PROMPT_INDEX_LIMIT + 3 {
            notes
                .remember(
                    &format!("note number {i} about the machine"),
                    &["os".to_owned()],
                    MACHINE_SCOPE,
                    &source(),
                )
                .expect("saved");
        }
        let lines = prompt_index_lines(&notes.entries(), None);
        assert_eq!(lines.len(), PROMPT_INDEX_LIMIT, "bounded");
        assert!(lines[0].starts_with(" - #"), "the card's line shape");
        assert!(lines[0].contains("[os]"));
        assert!(lines[0].contains("note number"));
        for line in &lines {
            assert!(line.chars().count() <= 120, "line bounded: {line}");
        }
        // Newest first when every note has the same (zero) hits: the ranking
        // ties on recency, so the last written note leads.
        assert!(lines[0].contains(&format!("note number {}", PROMPT_INDEX_LIMIT + 2)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_store_renders_no_prompt_lines() {
        let dir = temp_dir("prompt-empty");
        assert!(prompt_index_lines(&Notes::load(&dir).entries(), None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listing_shows_id_text_scope_age_and_hits() {
        let dir = temp_dir("listing");
        let notes = Notes::load(&dir);
        notes
            .remember(
                "apt is the package manager",
                &["os".to_owned()],
                "machine",
                &source(),
            )
            .expect("saved");
        let line = render_listing(&notes.entries());
        assert!(
            line.starts_with("notes: 1 — #1 [os] apt is the package manager"),
            "{line}"
        );
        assert!(line.contains("(machine, "), "{line}");
        assert!(line.contains("0 hits"), "{line}");
        assert!(line.contains(":notes rm"), "{line}");
        assert!(render_listing(&[]).starts_with("notes: empty"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- record shape ------------------------------------------------------

    #[test]
    fn record_shape_round_trips() {
        let record = NoteRecord::Note {
            id: 7,
            text: "t".to_owned(),
            tags: vec!["os".to_owned()],
            scope: MACHINE_SCOPE.to_owned(),
            created: "2026-11-10T10:00:00Z".to_owned(),
            updated: None,
            hits: 3,
            last_hit: Some("2026-11-10T11:00:00Z".to_owned()),
            source: NoteSource::human(None),
        };
        let json = serde_json::to_string(&record).expect("serialize");
        assert!(json.starts_with(r#"{"kind":"note","seq":7"#), "{json}");
        let back: NoteRecord = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, record);

        // A minimal hand-written record still loads.
        let minimal: NoteRecord = serde_json::from_str(
            r#"{"kind":"note","seq":1,"text":"x","scope":"machine","created":"2026-11-10T10:00:00Z"}"#,
        )
        .expect("loads");
        match minimal {
            NoteRecord::Note {
                tags, hits, source, ..
            } => {
                assert!(tags.is_empty());
                assert_eq!(hits, 0);
                assert_eq!(source, NoteSource::default());
            }
            other => panic!("expected a note, got {other:?}"),
        }
    }
}
