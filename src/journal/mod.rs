//! Command journal + content-addressed snapshots (DC-024, task card 013).
//!
//! Every command line that reaches the shell — typed by the human or run by
//! the AI agent — is appended as one JSON record to
//! `<config>/journal/commands.jsonl`. Files a command may destroy or
//! overwrite (rm / mv / cp / truncate / shred / `ln -sf` / editor targets /
//! `>` and `>>` redirect targets) are snapshotted **before** the line runs,
//! into content-addressed sha256 blobs under `<config>/snapshots/ab/ab12…`.
//!
//! Performance contract: the snapshot half is synchronous and *bounded* —
//! it runs on the keystroke/tool path **before** the line executes (that
//! is the only moment the pre-command state is observable), but it only
//! touches files up to [`snapshots::SYNC_SNAPSHOT_MAX_BYTES`] (anything
//! larger is omitted from the record), so a typical line costs well under
//! a millisecond. The append half stays on a background thread: the shell
//! path cost is one bounded snapshot + one thread spawn. On any error the
//! journal degrades (a missing snapshot, a skipped line) and never blocks
//! the shell.
//!
//! [`restore`] is the read half (task 014): the undo list, bounded
//! previews, and the safety-snapshot-first restore.

pub mod memory;
pub mod parse;
pub mod restore;
mod retention;
mod snapshots;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::config::{self, Config, JournalConfig};

/// Who sent the line to the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Human,
    /// The AI agent, through the ordinary approval gate.
    Ai,
    /// The AI agent under AUTO (`:go` / `agent.approval_policy = auto`): the
    /// command ran with no gate at all (task 109, DC-096), so the record's
    /// origin is the go mode itself and the session can be audited afterwards.
    Go,
}

impl Author {
    /// Whether the line was sent by the agent — gated ([`Self::Ai`]) or
    /// unattended ([`Self::Go`]).
    #[must_use]
    pub fn is_agent(self) -> bool {
        matches!(self, Self::Ai | Self::Go)
    }
}

/// The pre-command state of a line's tracked files, captured by
/// [`Journal::snapshot_tracked`] *before* the command runs and passed back
/// to [`Journal::append_tracked`].
#[derive(Debug, Clone, Default)]
pub struct TrackedSnapshot {
    /// The tracked files (privacy-redacted and absent ones carry
    /// `hash: None`; files too large for the sync path are omitted).
    pub tracked: Vec<TrackedFile>,
    /// True when any file was captured only partially (size-capped).
    pub partial: bool,
    /// The privacy-redacted paths (names journaled, zero bytes stored).
    pub redacted: Vec<String>,
}

/// One tracked file in a record.
///
/// `hash` is the sha256 hex of the stored blob (full or partial content).
/// It is `None` when there was nothing to store: the file did not exist
/// when the command ran (e.g. an `rm` target), it was privacy-redacted, or
/// snapshotting failed. Task 014 (restore) consumes exactly this mapping.
///
/// `post_hash` is the task-029 post-state fingerprint: the sha256 of the
/// file's **whole** content the last time basher could observe it after
/// the command's effects (≤ [`snapshots::SYNC_SNAPSHOT_MAX_BYTES`]; larger
/// files record `None`). Records written before task 029 carry no field
/// and load as `None`, which degrades the restore guard to preview-only
/// visibility — never a crash. Semantics (DC-024): "what the file looked
/// like when we last could observe it", so an edit that landed before the
/// observation is part of the fingerprint and is not drift.
///
/// `mode` is the file's unix permission bits when the snapshot was taken
/// (`None` on Windows and in records written before BR-020). A restore
/// reapplies it, so an executable comes back executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// One journal line (one JSON object per executed command line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// RFC3339 timestamp (recorded when the line is processed).
    pub ts: String,
    /// Per-launch session id.
    pub session: String,
    /// Working directory the line ran in (if known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The exact line that reached the shell.
    pub line: String,
    pub author: Author,
    /// Files this command class may destroy/overwrite, with stored blobs.
    #[serde(default)]
    pub tracked: Vec<TrackedFile>,
    /// True if at least one snapshot was size-capped (partial content).
    #[serde(default)]
    pub partial: bool,
    /// File paths whose *names* are recorded but whose contents were never
    /// stored (privacy exclusions: .env, *.pem, .ssh/, credentials…).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redacted: Vec<String>,
}

/// A live journal (cloned cheaply; all state shared).
#[derive(Debug, Clone)]
pub struct Journal {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    journal_dir: PathBuf,
    snapshots_dir: PathBuf,
    cfg: JournalConfig,
    session: String,
    /// Serializes record processing (append + blob writes).
    lock: Mutex<()>,
    /// The last recorded op whose post-command state has not been
    /// fingerprinted yet (task 029). Replaced as each new op is recorded;
    /// `None` once its fingerprint has been taken.
    pending: Mutex<Option<PendingOp>>,
}

/// One recorded op awaiting its post-command fingerprint (task 029).
///
/// `appended` is flipped by the append thread once the record line is on
/// disk: the fingerprint patches that exact line, so it must exist first.
#[derive(Debug, Clone)]
struct PendingOp {
    ts: String,
    session: String,
    line: String,
    /// Tracked paths to fingerprint (privacy-redacted and non-restorable
    /// paths excluded).
    paths: Vec<String>,
    appended: Arc<AtomicBool>,
}

static JOURNAL: OnceLock<Option<Journal>> = OnceLock::new();
/// Master switch, hot-updatable from the settings panel.
static ENABLED: AtomicBool = AtomicBool::new(true);

impl Journal {
    /// Open (and create, mode 0700 where supported) a journal + snapshots
    /// tree rooted at `journal_dir` / `snapshots_dir`.
    pub fn open(
        journal_dir: PathBuf,
        snapshots_dir: PathBuf,
        cfg: JournalConfig,
    ) -> std::io::Result<Journal> {
        std::fs::create_dir_all(&journal_dir)?;
        std::fs::create_dir_all(&snapshots_dir)?;
        set_dir_mode(&journal_dir);
        set_dir_mode(&snapshots_dir);
        Ok(Journal {
            inner: Arc::new(Inner {
                session: format!("basher-{}", std::process::id()),
                cfg,
                journal_dir,
                snapshots_dir,
                lock: Mutex::new(()),
                pending: Mutex::new(None),
            }),
        })
    }

    pub fn journal_dir(&self) -> &Path {
        &self.inner.journal_dir
    }

    pub fn snapshots_dir(&self) -> &Path {
        &self.inner.snapshots_dir
    }

    /// The session id this journal writes under.
    #[must_use]
    pub fn session(&self) -> &str {
        &self.inner.session
    }

    /// Read back the complete records written for `session` from the
    /// journal file (the read half used by `:export`, task 024). Torn
    /// last lines and corrupt lines are skipped (never fatal); the result
    /// is in file (chronological) order.
    #[must_use]
    pub fn read_records_for(&self, session: &str) -> Vec<Record> {
        let path = self.inner.journal_dir.join("commands.jsonl");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| {
                let rec: Record = serde_json::from_str(line).ok()?;
                (rec.session == session).then_some(rec)
            })
            .collect()
    }

    /// Append a pre-built record. The restore path journals its own
    /// `undo: …` record this way (DC-024: every restore is journaled).
    /// Serialized with [`process`].
    pub fn append_record(&self, record: &Record) -> std::io::Result<()> {
        let _guard = self.lock();
        self.write_record_locked(record)
    }

    /// Serializes record processing (append, snapshot writes, fingerprint
    /// patches) across journal threads.
    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// One JSON line appended to `commands.jsonl`. The caller holds the
    /// lock.
    fn write_record_locked(&self, record: &Record) -> std::io::Result<()> {
        let json = serde_json::to_string(record)?;
        let path = self.inner.journal_dir.join("commands.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        Ok(())
    }

    pub fn config(&self) -> &JournalConfig {
        &self.inner.cfg
    }

    /// Parse, snapshot, and append one record (the all-in-one; use
    /// [`snapshot_tracked`] + [`append_tracked`] when the snapshot must be
    /// taken *before* the command runs). Never panics; every step degrades
    /// to "journal the line anyway".
    pub fn process(&self, line: &str, cwd: Option<PathBuf>, author: Author) {
        self.process_at(chrono::Utc::now().to_rfc3339(), line, cwd, author);
    }

    /// [`process`] with an explicit record timestamp (so the async
    /// fingerprint can find the line it must patch).
    fn process_at(&self, ts: String, line: &str, cwd: Option<PathBuf>, author: Author) {
        let snap = self.snapshot_tracked(line, cwd.as_deref());
        let appended = Arc::new(AtomicBool::new(false));
        self.set_pending(&ts, line, &snap, Arc::clone(&appended));
        self.append_tracked_at(ts, line, cwd, author, snap);
        appended.store(true, Ordering::Release);
    }

    /// Synchronously snapshot the line's tracked files in their
    /// **pre-command** state — the half that must run *before* the line
    /// reaches the shell (or before the AI's command executes).
    ///
    /// Bounded: a file larger than
    /// [`snapshots::SYNC_SNAPSHOT_MAX_BYTES`] is omitted from `tracked`
    /// entirely (its pre-change state is not stored), so the keystroke
    /// path stays in the sub-millisecond range for typical lines.
    /// Privacy-redacted and absent files are carried with `hash: None`.
    pub fn snapshot_tracked(&self, line: &str, cwd: Option<&Path>) -> TrackedSnapshot {
        // Serializes snapshot writes with concurrent appends.
        let _guard = self.lock();

        let plan = parse::plan(line, cwd);
        let mut snap = TrackedSnapshot::default();

        if !plan.claims_nothing() {
            for t in plan.tracked {
                if t.redact {
                    // Privacy exclusion: the name is journaled, zero bytes
                    // of the content are ever stored.
                    snap.redacted.push(t.path.display().to_string());
                    snap.tracked.push(TrackedFile {
                        path: t.path.display().to_string(),
                        hash: None,
                        post_hash: None,
                        mode: None,
                    });
                    continue;
                }
                // The sync path is bounded: a file larger than the cap is
                // omitted (its pre-change state is not stored) so the
                // keystroke path stays fast. A character/block device
                // (`/dev/null`) is a sink, not something to restore, and is
                // dropped whole (task 077, DC-103).
                let mut mode = None;
                if let Ok(meta) = std::fs::metadata(&t.path) {
                    if meta.len() > snapshots::SYNC_SNAPSHOT_MAX_BYTES || is_device(&meta) {
                        continue;
                    }
                    mode = snapshots::mode(&meta);
                }
                match snapshots::snapshot(
                    &self.inner.snapshots_dir,
                    &t.path,
                    self.inner.cfg.max_snapshot_bytes,
                ) {
                    Ok(Some(outcome)) => {
                        snap.partial = snap.partial || outcome.partial;
                        snap.tracked.push(TrackedFile {
                            path: t.path.display().to_string(),
                            hash: Some(outcome.hash),
                            post_hash: None,
                            mode,
                        });
                    }
                    // File absent at snapshot time (e.g. an `rm` target) or
                    // snapshotting failed: the line is still journaled.
                    Ok(None) | Err(_) => snap.tracked.push(TrackedFile {
                        path: t.path.display().to_string(),
                        hash: None,
                        post_hash: None,
                        mode,
                    }),
                }
            }
        }
        snap
    }

    /// Append one record built from an already-taken snapshot (the async
    /// half; fast — one line write).
    pub fn append_tracked(
        &self,
        line: &str,
        cwd: Option<PathBuf>,
        author: Author,
        snap: TrackedSnapshot,
    ) {
        self.append_tracked_at(chrono::Utc::now().to_rfc3339(), line, cwd, author, snap);
    }

    /// [`append_tracked`] with an explicit record timestamp.
    fn append_tracked_at(
        &self,
        ts: String,
        line: &str,
        cwd: Option<PathBuf>,
        author: Author,
        snap: TrackedSnapshot,
    ) {
        let record = Record {
            ts,
            session: self.inner.session.clone(),
            cwd: cwd.map(|p| p.display().to_string()),
            line: line.to_owned(),
            author,
            tracked: snap.tracked,
            partial: snap.partial,
            redacted: snap.redacted,
        };
        let _guard = self.lock();
        let _ = self.write_record_locked(&record);
    }

    /// Remember the op whose post-command state still needs a fingerprint
    /// (task 029), replacing any previous pending op (that one is either
    /// fingerprinted already or superseded — the newest record always
    /// carries the restore data).
    ///
    /// Only restorable, non-privacy-redacted paths are tracked: a file
    /// with no stored blob has nothing to guard, and a redacted path's
    /// content must never be observed.
    fn set_pending(&self, ts: &str, line: &str, snap: &TrackedSnapshot, appended: Arc<AtomicBool>) {
        let paths: Vec<String> = snap
            .tracked
            .iter()
            .filter(|t| t.hash.is_some() && !snap.redacted.iter().any(|r| r == &t.path))
            .map(|t| t.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *pending = Some(PendingOp {
            ts: ts.to_owned(),
            session: self.inner.session.clone(),
            line: line.to_owned(),
            paths,
            appended,
        });
    }

    fn take_pending(&self) -> Option<PendingOp> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// Fingerprint the pending op's tracked files **now** (synchronous;
    /// the `:undo` open path needs the hash before the list is built).
    pub fn fingerprint_previous(&self) {
        let Some(pending) = self.take_pending() else {
            return;
        };
        self.fingerprint_op(pending);
    }

    /// Hash the pending op's tracked files (bounded) and patch the
    /// record line with `post_hash` per path (task 029).
    ///
    /// The fingerprint means "what the file looked like when we last could
    /// observe it": if an external edit landed *before* this observation,
    /// it is part of the fingerprint and is not drift (the restore guard
    /// compares against this hash, so current == post is the no-warning
    /// case).
    fn fingerprint_op(&self, pending: PendingOp) {
        // The record is appended on the journal thread; the patch rewrites
        // that exact line, so wait (bounded) for it to land.
        for _ in 0..200 {
            if pending.appended.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let posts: Vec<(String, Option<String>)> = pending
            .paths
            .iter()
            .map(|path| {
                let hash =
                    snapshots::hash_bounded(Path::new(path), snapshots::SYNC_SNAPSHOT_MAX_BYTES);
                (path.clone(), hash)
            })
            .collect();
        // Best-effort: a failed patch only means the op degrades to
        // preview-only visibility, never a crash.
        let _ = self.patch_post_hashes(&pending, &posts);
    }

    /// Rewrite the record line matching `(session, ts, line)` with the
    /// given `post_hash` values, atomically (temp + rename, like the
    /// retention rebuild). Every other line is preserved byte-for-byte.
    fn patch_post_hashes(
        &self,
        pending: &PendingOp,
        posts: &[(String, Option<String>)],
    ) -> std::io::Result<()> {
        let path = self.inner.journal_dir.join("commands.jsonl");
        let _guard = self.lock();
        let contents = std::fs::read_to_string(&path)?;
        let mut out = String::with_capacity(contents.len() + 256);
        let mut patched = false;
        for raw in contents.lines() {
            if !patched {
                if let Ok(mut record) = serde_json::from_str::<Record>(raw) {
                    if record.session == pending.session
                        && record.ts == pending.ts
                        && record.line == pending.line
                    {
                        for tracked in &mut record.tracked {
                            if let Some((_, hash)) = posts.iter().find(|(p, _)| p == &tracked.path)
                            {
                                tracked.post_hash = hash.clone();
                            }
                        }
                        if let Ok(json) = serde_json::to_string(&record) {
                            out.push_str(&json);
                            out.push('\n');
                            patched = true;
                            continue;
                        }
                    }
                }
            }
            out.push_str(raw);
            out.push('\n');
        }
        if !patched {
            return Ok(());
        }
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, out)?;
        std::fs::rename(&tmp, &path)?;
        let _ = std::fs::remove_file(&tmp);
        Ok(())
    }
}

/// Best-effort best-guess directory mode (0700 on unix; no-op elsewhere).
fn set_dir_mode(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Whether `meta` is a character or block device — a sink like `/dev/null`
/// that is never tracked (task 077, DC-103). Unix-only; always false
/// elsewhere.
fn is_device(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        kind.is_char_device() || kind.is_block_device()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// Initialize the process-wide journal from the config (called once at
/// startup, after the wizard). Creates the directories, applies startup
/// retention pruning, and arms the global. Best-effort: a failure means
/// "no journaling", never a crash.
pub fn init(config: &Config) {
    let cfg = config.tools.journal;
    ENABLED.store(cfg.enabled, Ordering::Relaxed);
    if !cfg.enabled {
        return;
    }
    let Some(base) = config::config_dir() else {
        return;
    };
    let journal_dir = base.join("journal");
    let snapshots_dir = base.join("snapshots");
    let Ok(journal) = Journal::open(journal_dir, snapshots_dir, cfg) else {
        return;
    };
    // Startup pruning (DC-024): rebuild the index, dropping torn lines, and
    // cap the snapshots directory size with reference-aware eviction
    // (task 030): a blob a live record references is never deleted.
    let _ = retention::prune_journal(&journal, SystemTime::now());
    let _ = retention::enforce_snapshot_budget(&journal, SystemTime::now());
    let _ = JOURNAL.set(Some(journal));
}

/// Initialize the process-wide journal rooted at an explicit `base`
/// directory (`base/journal` + `base/snapshots`), bypassing the config-dir
/// seam. For tests (and future embedded uses); production calls [`init`].
/// A second call is a no-op (the global is a `OnceLock`).
pub fn init_at(base: &Path, cfg: JournalConfig) {
    ENABLED.store(cfg.enabled, Ordering::Relaxed);
    if !cfg.enabled {
        return;
    }
    let journal_dir = base.join("journal");
    let snapshots_dir = base.join("snapshots");
    let Ok(journal) = Journal::open(journal_dir, snapshots_dir, cfg) else {
        return;
    };
    let _ = retention::prune_journal(&journal, SystemTime::now());
    let _ = retention::enforce_snapshot_budget(&journal, SystemTime::now());
    let _ = JOURNAL.set(Some(journal));
}

/// Hot-update the master switch (settings panel save).
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

#[must_use]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[must_use]
pub fn get() -> Option<Journal> {
    JOURNAL.get().and_then(|j| j.clone())
}

/// Synchronously take the **pre-command** snapshot of a line's tracked
/// files (the bounded half of the performance contract). Called on the
/// keystroke path *before* the line reaches the shell, and by the
/// run_command tool *before* the AI's command executes. `None` when
/// journaling is off or uninitialized.
#[must_use]
pub fn take_snapshot(line: &str, cwd: Option<PathBuf>) -> Option<TrackedSnapshot> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    get().map(|j| j.snapshot_tracked(line, cwd.as_deref()))
}

/// Record a line the *human* typed. `snap` is the pre-taken snapshot
/// ([`take_snapshot`]); `None` falls back to snapshotting on the
/// background thread (post-command state — avoid when possible).
pub fn record_human(line: &str, cwd: Option<PathBuf>, snap: Option<TrackedSnapshot>) {
    record(Author::Human, line, cwd, snap);
}

/// Record a line the *AI* agent runs via the run_command tool.
pub fn record_ai(line: &str, cwd: Option<PathBuf>, snap: Option<TrackedSnapshot>) {
    record(Author::Ai, line, cwd, snap);
}

/// Record a line the *AI* agent ran under AUTO (task 109, DC-096) — no gate,
/// no prompt: the record's origin is `go`.
pub fn record_ai_go(line: &str, cwd: Option<PathBuf>, snap: Option<TrackedSnapshot>) {
    record(Author::Go, line, cwd, snap);
}

fn record(author: Author, line: &str, cwd: Option<PathBuf>, snap: Option<TrackedSnapshot>) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(journal) = JOURNAL.get().and_then(|j| j.clone()) else {
        return;
    };
    let line = line.to_owned();
    let ts = chrono::Utc::now().to_rfc3339();
    let appended = Arc::new(AtomicBool::new(false));
    // Set the pending fingerprint now (cheap mutex + path copy, never a
    // hash) so the post-command state is anchored to *this* record even
    // though the append itself rides the journal thread.
    if let Some(snap) = &snap {
        journal.set_pending(&ts, &line, snap, Arc::clone(&appended));
    }
    let spawned = std::thread::Builder::new()
        .name("basher-journal".to_owned())
        .spawn(move || {
            match snap {
                Some(snap) => journal.append_tracked_at(ts, &line, cwd, author, snap),
                None => journal.process_at(ts, &line, cwd, author),
            }
            appended.store(true, Ordering::Release);
            // Snapshot budget (task 030): the append is the async half, so
            // enforcing here is off the keystroke path. Reference-aware:
            // only blobs no live record points at may be evicted.
            let _ = retention::enforce_snapshot_budget(&journal, SystemTime::now());
        });
    // A spawn failure only means this one line is not journaled.
    let _ = spawned;
}

/// Fingerprint the previous op's post-command state **synchronously**
/// (task 029). Used when `:undo` opens: the restore guard needs the hash
/// before the list is built.
pub fn fingerprint_previous() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if let Some(journal) = get() {
        journal.fingerprint_previous();
    }
}

/// Fingerprint the previous op's post-command state on the journal thread
/// (task 029): the next-Enter and AI-completion hooks. Hashing is bounded
/// (≤ [`snapshots::SYNC_SNAPSHOT_MAX_BYTES`] per file) and never runs on
/// the keystroke path.
pub fn spawn_fingerprint_previous() {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(journal) = get() else {
        return;
    };
    // Take the pending op synchronously: the caller records the next line
    // right after, which would otherwise replace it.
    let Some(pending) = journal.take_pending() else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("basher-journal".to_owned())
        .spawn(move || journal.fingerprint_op(pending));
    let _ = spawned;
}

/// Journal/snapshot stats for the `:journal` notice and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub enabled: bool,
    pub entries: u64,
    pub journal_bytes: u64,
    pub snapshot_bytes: u64,
    /// Bytes of snapshot blobs referenced by journal records still inside
    /// the retention window (task 030). These are never pruned.
    pub referenced_bytes: u64,
    /// `referenced_bytes` beyond the budget: kept anyway (deleting them
    /// would break `:undo`) and surfaced honestly in the notice.
    pub overage_bytes: u64,
    pub retention_days: u32,
    pub retention_bytes: u64,
    /// Records whose origin is the AUTO go mode (task 109, DC-096): commands
    /// that ran with no gate at all. `:journal` names the count, so an
    /// unattended session is auditable after the fact.
    pub go_entries: u64,
}

/// Current stats, or `None` when journaling is not initialized.
#[must_use]
pub fn stats() -> Option<Stats> {
    let journal = JOURNAL.get()?.as_ref()?;
    let file = journal.journal_dir().join("commands.jsonl");
    let (entries, journal_bytes) = count_entries(&file);
    let go_entries = count_go_entries(&file);
    let snapshot_bytes = snapshots::dir_size(journal.snapshots_dir());
    let cfg = journal.config();
    let referenced = retention::live_hashes(journal, SystemTime::now());
    let referenced_bytes = snapshots::referenced_size(journal.snapshots_dir(), &referenced);
    Some(Stats {
        enabled: enabled(),
        entries,
        journal_bytes,
        snapshot_bytes,
        referenced_bytes,
        overage_bytes: referenced_bytes.saturating_sub(cfg.retention_bytes),
        retention_days: cfg.retention_days,
        retention_bytes: cfg.retention_bytes,
        go_entries,
    })
}

/// A single-line human-readable summary for the `:journal` notice.
#[must_use]
pub fn stats_line() -> Option<String> {
    Some(format_stats(&stats()?))
}

/// Format [`Stats`] (split out so the overage line is unit-testable).
fn format_stats(s: &Stats) -> String {
    if !s.enabled {
        return crate::i18n::t("mod-journal-disabled").to_owned();
    }
    let mut line = crate::i18n::ta(
        "mod-journal-entries-journal-snapshots",
        &[
            ("arg1", format!("{}", s.entries)),
            ("arg2", format!("{}", human_size(s.journal_bytes))),
            ("arg3", format!("{}", human_size(s.snapshot_bytes))),
        ],
    );
    if s.overage_bytes > 0 {
        line.push_str(&crate::i18n::ta(
            "mod-over-budget-referenced-by-recent-history",
            &[("arg1", format!("{}", human_size(s.overage_bytes)))],
        ));
    }
    line.push_str(&crate::i18n::ta(
        "mod-retention-d",
        &[
            ("arg1", format!("{}", s.retention_days)),
            ("arg2", format!("{}", human_size(s.retention_bytes))),
        ],
    ));
    if s.go_entries > 0 {
        line.push_str(&crate::i18n::ta(
            "mod-ran-under-auto-go",
            &[("arg1", format!("{}", s.go_entries))],
        ));
    }
    line
}

/// Count complete lines in the journal file, tolerating a torn last line
/// (a crash mid-write leaves a partial line without a trailing newline —
/// it contributes no `\n`, so it is simply not counted).
fn count_entries(path: &Path) -> (u64, u64) {
    let Ok(bytes) = std::fs::read(path) else {
        return (0, 0);
    };
    let entries = bytes.iter().filter(|&&b| b == b'\n').count() as u64;
    (entries, bytes.len() as u64)
}

/// Count the records whose origin is the AUTO go mode (task 109, DC-096): a
/// plain substring scan of the serialized `author` field, so it never has to
/// parse every line. Unreadable file → `0`.
fn count_go_entries(path: &Path) -> u64 {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return 0;
    };
    raw.lines()
        .filter(|line| line.contains("\"author\":\"go\""))
        .count() as u64
}

/// 123 B / 4.0 KiB / 1.2 MiB …
fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let value = bytes as f64;
    let (div, unit) = if value < KB * 1024.0 {
        (KB, "KiB")
    } else if value < KB * 1024.0 * 1024.0 {
        (KB * 1024.0, "MiB")
    } else if value < KB * 1024.0 * 1024.0 * 1024.0 {
        (KB * 1024.0 * 1024.0, "GiB")
    } else {
        (KB * 1024.0 * 1024.0 * 1024.0, "TiB")
    };
    format!("{:.1} {unit}", value / div)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "basher-journal-{}-{nanos}-{name}",
            std::process::id()
        ))
    }

    fn open_journal(name: &str) -> (Journal, PathBuf, PathBuf) {
        let base = temp_dir(name);
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        (journal, base.clone(), base.join("journal"))
    }

    #[test]
    fn human_line_is_journaled() {
        let (journal, base, _) = open_journal("human");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        journal.process("ls -la", Some(cwd.clone()), Author::Human);

        let raw = std::fs::read_to_string(cwd.join("../journal/commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(record.author, Author::Human);
        assert_eq!(record.line, "ls -la");
        assert_eq!(record.cwd, Some(cwd.display().to_string()));
        assert!(record.tracked.is_empty());
        assert!(!record.partial);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 109 (DC-096), requirement 5: an AUTO-run command's record says
    /// its origin is the go mode, so the session can be audited afterwards —
    /// and `:journal` counts them.
    #[test]
    fn an_auto_run_line_is_journaled_with_the_go_origin() {
        let (journal, base, dir) = open_journal("go-origin");
        journal.process("sudo apt install foo", None, Author::Ai);
        journal.process("sudo systemctl restart nginx", None, Author::Go);
        journal.process("sudo systemctl restart postgres", None, Author::Go);

        let raw = std::fs::read_to_string(dir.join("commands.jsonl")).unwrap();
        let authors: Vec<&str> = raw
            .lines()
            .map(|line| serde_json::from_str::<Record>(line).expect("record").author)
            .map(|author| match author {
                Author::Human => "human",
                Author::Ai => "ai",
                Author::Go => "go",
            })
            .collect();
        assert_eq!(authors, vec!["ai", "go", "go"]);

        // The serde spelling the audit tooling reads.
        assert!(raw.contains(r#""author":"go""#));
        // Both agent origins are still "the agent" for the history and undo
        // marks (DC-024), so nothing that predates AUTO changes.
        assert!(Author::Ai.is_agent());
        assert!(Author::Go.is_agent());
        assert!(!Author::Human.is_agent());

        // `:journal`'s line names the count.
        let stats = Stats {
            enabled: true,
            entries: 3,
            journal_bytes: 10,
            snapshot_bytes: 0,
            referenced_bytes: 0,
            overage_bytes: 0,
            retention_days: 14,
            retention_bytes: 1024,
            go_entries: 2,
        };
        assert!(
            format_stats(&stats).contains("2 ran under AUTO (go)"),
            "{}",
            format_stats(&stats)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rm_target_gets_a_snapshot_blob() {
        let (journal, base, _) = open_journal("rm-snap");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let target = cwd.join("file.txt");
        std::fs::write(&target, b"precious content").unwrap();

        journal.process("rm file.txt", Some(cwd.clone()), Author::Human);

        let raw = std::fs::read_to_string(cwd.join("../journal/commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(record.tracked.len(), 1);
        assert_eq!(record.tracked[0].path, target.display().to_string());
        let hash = record.tracked[0].hash.clone().unwrap();
        // Content-addressed: the blob path derives from its own sha256.
        let blob = base.join("snapshots").join(&hash[..2]).join(&hash[2..]);
        assert_eq!(std::fs::read(&blob).unwrap(), b"precious content");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dedup_same_content_one_blob() {
        let (journal, base, _) = open_journal("dedup");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let a = cwd.join("a.txt");
        let b = cwd.join("b.txt");
        std::fs::write(&a, b"same").unwrap();
        std::fs::write(&b, b"same").unwrap();

        journal.process("rm a.txt", Some(cwd.clone()), Author::Human);
        journal.process("rm b.txt", Some(cwd.clone()), Author::Human);

        // Exactly one blob for the shared content.
        let mut blobs = Vec::new();
        for sub in std::fs::read_dir(base.join("snapshots"))
            .unwrap()
            .filter_map(|e| e.ok())
        {
            if let Ok(entries) = std::fs::read_dir(sub.path()) {
                for e in entries.filter_map(|x| x.ok()) {
                    blobs.push(e.path());
                }
            }
        }
        assert_eq!(blobs.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn size_cap_marks_partial_and_stores_prefix() {
        let (_journal, base, _) = open_journal("cap");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let big = cwd.join("big.bin");
        let content: Vec<u8> = (0..300).map(|i| (i % 251) as u8).collect();
        std::fs::write(&big, &content).unwrap();

        let cfg = JournalConfig {
            max_snapshot_bytes: 100,
            ..JournalConfig::default()
        };
        let capped = Journal::open(base.join("j2"), base.join("s2"), cfg).unwrap();
        capped.process("rm big.bin", Some(cwd), Author::Human);

        let raw = std::fs::read_to_string(base.join("j2/commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert!(record.partial);
        let hash = record.tracked[0].hash.clone().unwrap();
        let blob = base.join("s2").join(&hash[..2]).join(&hash[2..]);
        assert_eq!(std::fs::read(&blob).unwrap(), &content[..100]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn privacy_excluded_file_is_redacted_with_zero_bytes() {
        let (journal, base, _) = open_journal("redact");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let secret = cwd.join(".env");
        std::fs::write(&secret, b"SECRET=1").unwrap();

        journal.process("rm .env", Some(cwd.clone()), Author::Human);

        let raw = std::fs::read_to_string(cwd.join("../journal/commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(record.redacted.len(), 1);
        assert!(record.tracked[0].hash.is_none());
        // No blob may exist for the secret content.
        let snapshots = base.join("snapshots");
        let mut any_blob = 0usize;
        if let Ok(subs) = std::fs::read_dir(&snapshots) {
            for sub in subs.filter_map(|e| e.ok()) {
                if let Ok(entries) = std::fs::read_dir(sub.path()) {
                    any_blob += entries.filter(|x| x.is_ok()).count();
                }
            }
        }
        assert_eq!(any_blob, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_snapshot_captures_pre_state_and_append_uses_it() {
        let (journal, base, _) = open_journal("sync-pre");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("f.txt");
        std::fs::write(&file, b"v1").unwrap();

        // Snapshot *before* the command "runs"...
        let snap = journal.snapshot_tracked("echo v2 > f.txt", Some(&cwd));
        assert_eq!(snap.tracked.len(), 1);
        let hash = snap.tracked[0].hash.clone().unwrap();

        // ...then the command rewrites the file...
        std::fs::write(&file, b"v2").unwrap();

        // ...and the append carries the pre-change blob.
        journal.append_tracked("echo v2 > f.txt", Some(cwd.clone()), Author::Human, snap);
        let raw = std::fs::read_to_string(base.join("journal/commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(record.tracked[0].hash.as_deref(), Some(hash.as_str()));
        let blob = base.join("snapshots").join(&hash[..2]).join(&hash[2..]);
        assert_eq!(std::fs::read(&blob).unwrap(), b"v1");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_snapshot_skips_files_over_the_cap() {
        let (journal, base, _) = open_journal("sync-cap");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let big = cwd.join("big.bin");
        std::fs::write(
            &big,
            vec![0u8; (snapshots::SYNC_SNAPSHOT_MAX_BYTES as usize) + 1],
        )
        .unwrap();

        let snap = journal.snapshot_tracked("echo x > big.bin", Some(&cwd));
        assert!(
            snap.tracked.is_empty(),
            "over-cap file is omitted: {snap:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 077 (DC-103): a device sink (`/dev/null`) is never tracked — it
    /// is not a file to restore — while a regular file still is.
    #[cfg(unix)]
    #[test]
    fn a_device_sink_is_never_tracked() {
        let (journal, base, _) = open_journal("sink");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();

        let snap = journal.snapshot_tracked("echo x > /dev/null", Some(&cwd));
        assert!(
            snap.tracked.is_empty(),
            "a char device is a sink, not a target: {snap:?}"
        );

        std::fs::write(cwd.join("f.txt"), b"keep").unwrap();
        let snap = journal.snapshot_tracked("echo x > f.txt", Some(&cwd));
        assert_eq!(snap.tracked.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn torn_last_line_is_tolerated_by_stats() {
        let (journal, base, jdir) = open_journal("torn");
        journal.process("echo ok", None, Author::Human);
        // Simulate a crash mid-write: append a partial line, no newline.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(jdir.join("commands.jsonl"))
            .unwrap();
        let _ = file.write_all(b"{\"ts\":\"2026-01-01T00:00:00Z\",\"line\":\"r");

        let entries = count_entries(&jdir.join("commands.jsonl"));
        assert_eq!(entries.0, 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_records_for_returns_only_that_sessions_records() {
        let (journal, base, _) = open_journal("read-for");
        journal.process("ls -la", None, Author::Human);
        journal.process("rm x.txt", None, Author::Ai);

        let records = journal.read_records_for(journal.session());
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].line, "ls -la");
        assert_eq!(records[0].author, Author::Human);
        assert_eq!(records[1].line, "rm x.txt");
        // Another session id sees nothing.
        assert!(journal.read_records_for("basher-someone-else").is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_records_for_tolerates_a_torn_last_line() {
        let (journal, base, jdir) = open_journal("read-for-torn");
        journal.process("echo ok", None, Author::Human);
        // A crash mid-write leaves a partial line without a trailing newline.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(jdir.join("commands.jsonl"))
            .unwrap();
        let _ = file.write_all(b"{\"ts\":\"2026-01-01T00:00:00Z\",\"line\":\"r");

        let records = journal.read_records_for(journal.session());
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].line, "echo ok");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn author_round_trips_as_human_and_ai() {
        assert_eq!(serde_json::to_string(&Author::Human).unwrap(), r#""human""#);
        assert_eq!(serde_json::to_string(&Author::Ai).unwrap(), r#""ai""#);
        let record = Record {
            ts: "2026-01-01T00:00:00Z".to_owned(),
            session: "s".to_owned(),
            cwd: None,
            line: "x".to_owned(),
            author: Author::Ai,
            tracked: Vec::new(),
            partial: false,
            redacted: Vec::new(),
        };
        let json = serde_json::to_string(&record).unwrap();
        assert!(json.contains(r#""author":"ai""#));
        let back: Record = serde_json::from_str(&json).unwrap();
        assert_eq!(back, record);
    }

    #[test]
    fn disabled_switch_short_circuits_record() {
        set_enabled(false);
        record_human("must not be journaled", None, None);
        set_enabled(true);
        // record() must be a no-op (and never panic) when disabled.
    }

    #[test]
    fn processing_a_warm_record_stays_under_five_ms() {
        // Latency sanity (task card 013): the per-line work — parse, one
        // small snapshot, one append — must be well under 5 ms on a warm
        // file. (The keystroke path itself only spawns a thread.)
        let (journal, base, _) = open_journal("latency");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let target = cwd.join("warm.txt");
        std::fs::write(&target, b"warm").unwrap();

        let start = std::time::Instant::now();
        let iters = 50;
        for i in 0..iters {
            journal.process(
                &format!("echo warm {i} > warm.txt"),
                Some(cwd.clone()),
                Author::Human,
            );
        }
        let elapsed = start.elapsed();
        let per_op = elapsed / iters as u32;
        assert!(
            per_op < std::time::Duration::from_millis(5),
            "per-record processing took {per_op:?} (> 5 ms)"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn human_size_formats() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KiB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MiB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GiB");
    }

    // --- task 030: storage hygiene ---------------------------------------

    /// Disk-full hygiene: when a blob write cannot land (here the
    /// snapshots tree is a regular file, so the fan-out mkdir fails), the
    /// journal record is still written — degraded to journal-only, with an
    /// honest `hash: None`.
    #[test]
    fn snapshot_write_failure_degrades_to_journal_only() {
        let (journal, base, jdir) = open_journal("disk-full");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(cwd.join("keep.txt"), b"precious").unwrap();
        std::fs::remove_dir_all(base.join("snapshots")).unwrap();
        std::fs::write(base.join("snapshots"), b"not a directory").unwrap();

        journal.process("rm keep.txt", Some(cwd), Author::Human);

        let raw = std::fs::read_to_string(jdir.join("commands.jsonl")).unwrap();
        let record: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
        assert_eq!(record.line, "rm keep.txt");
        assert_eq!(record.tracked.len(), 1, "the tracked path is still named");
        assert!(
            record.tracked[0].hash.is_none(),
            "a failed blob write degrades the record, never drops it"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The `:journal` overage line appears only when the live-referenced
    /// set alone exceeds the budget.
    #[test]
    fn stats_line_reports_snapshot_overage() {
        let fits = Stats {
            enabled: true,
            entries: 3,
            journal_bytes: 10,
            snapshot_bytes: 1024,
            referenced_bytes: 512,
            overage_bytes: 0,
            retention_days: 14,
            retention_bytes: 1024,
            go_entries: 0,
        };
        let line = format_stats(&fits);
        assert!(!line.contains("over budget"), "{line}");
        assert!(line.contains("snapshots 1.0 KiB"), "{line}");

        let over = Stats {
            snapshot_bytes: 640 * 1024 * 1024,
            referenced_bytes: 640 * 1024 * 1024,
            overage_bytes: 440 * 1024 * 1024,
            ..fits
        };
        let line = format_stats(&over);
        assert!(
            line.contains("640.0 MiB (440.0 MiB over budget — referenced by recent history)"),
            "{line}"
        );

        assert_eq!(
            format_stats(&Stats {
                enabled: false,
                ..fits
            }),
            crate::i18n::t("mod-journal-disabled")
        );
    }

    // --- task 029: post_state fingerprints -----------------------------

    /// sha256 of `content`, computed independently of the module (the
    /// record must carry the true content hash).
    fn sha(content: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(content);
        let mut out = String::with_capacity(64);
        for byte in digest.iter() {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    fn records(journal: &Journal) -> Vec<Record> {
        journal.read_records_for(journal.session())
    }

    /// Task 029: the next Enter is the observation point — the previous
    /// op's tracked files are hashed in their post-command state and the
    /// record line is patched with `post_hash`.
    #[test]
    fn next_enter_fingerprints_the_previous_op() {
        let (journal, base, _) = open_journal("fp-human");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("f.txt");
        std::fs::write(&file, b"v1\n").unwrap();

        // Submit 1: pre-state snapshotted, record appended (sync here).
        journal.process("echo v2 > f.txt", Some(cwd.clone()), Author::Human);
        let before = records(&journal);
        assert_eq!(before.len(), 1);
        assert!(before[0].tracked[0].hash.is_some());
        assert!(
            before[0].tracked[0].post_hash.is_none(),
            "no fingerprint until an observation point"
        );

        // The command runs, then the user submits the next line.
        std::fs::write(&file, b"v2\n").unwrap();
        journal.fingerprint_previous();

        let after = records(&journal);
        assert_eq!(after.len(), 1, "the patch rewrites in place");
        assert_eq!(after[0].tracked[0].path, file.display().to_string());
        assert_eq!(
            after[0].tracked[0].post_hash.as_deref(),
            Some(sha(b"v2\n").as_str()),
            "post_hash is the content the last observation saw"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029 semantics: "what the file looked like when we last could
    /// observe it". An external edit that lands *before* the observation
    /// is part of the baseline — the record's fingerprint includes it, so
    /// the guard sees no drift. (An interactive editor that finished
    /// before the next Enter has the same shape: its write is the observed
    /// state.)
    #[test]
    fn fingerprint_includes_an_edit_made_before_the_observation() {
        let (journal, base, _) = open_journal("fp-order");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("f.txt");
        std::fs::write(&file, b"v1\n").unwrap();

        journal.process("echo v2 > f.txt", Some(cwd.clone()), Author::Human);
        std::fs::write(&file, b"v2\n").unwrap(); // the command's effect
        std::fs::write(&file, b"v1.5\n").unwrap(); // external edit, before Enter
        journal.fingerprint_previous();

        let recs = records(&journal);
        assert_eq!(
            recs[0].tracked[0].post_hash.as_deref(),
            Some(sha(b"v1.5\n").as_str())
        );
        // The guard compares current against that fingerprint: clean.
        let ops = crate::journal::restore::build_ops(&recs, 5);
        assert!(
            crate::journal::restore::check_drift(&ops[0]).clean(),
            "an edit folded into the observation baseline is not drift"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: a second destructive op supersedes the pending
    /// fingerprint — only the newest record needs a guard at a time, and
    /// the older op's guard degrades honestly (no `post_hash`).
    #[test]
    fn only_the_latest_op_stays_pending() {
        let (journal, base, _) = open_journal("fp-latest");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(cwd.join(name), b"keep").unwrap();
        }

        journal.process("rm a.txt", Some(cwd.clone()), Author::Human);
        std::fs::remove_file(cwd.join("a.txt")).unwrap();
        journal.process("rm b.txt", Some(cwd.clone()), Author::Human);
        std::fs::remove_file(cwd.join("b.txt")).unwrap();
        journal.fingerprint_previous();

        let recs = records(&journal);
        assert_eq!(recs.len(), 2);
        assert!(
            recs[0].tracked[0].post_hash.is_none(),
            "the superseded op has no fingerprint"
        );
        // Both files are gone: the latest op's post-state is "absent",
        // which is also no fingerprint (honest, preview-only).
        assert!(recs[1].tracked[0].post_hash.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: a file whose post-state cannot be observed within the
    /// bound (it grew past 1 MiB) records `None` — honest degradation,
    /// never a wrong hash.
    #[test]
    fn oversized_post_state_records_no_fingerprint() {
        let (journal, base, _) = open_journal("fp-big");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let file = cwd.join("big.txt");
        std::fs::write(&file, b"small").unwrap();

        journal.process("echo big > big.txt", Some(cwd.clone()), Author::Human);
        std::fs::write(&file, vec![b'x'; 1024 * 1024 + 1]).unwrap();
        journal.fingerprint_previous();

        let recs = records(&journal);
        assert_eq!(recs[0].tracked.len(), 1);
        assert!(recs[0].tracked[0].post_hash.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: records written before the field existed load with
    /// `post_hash: None` (serde default) and the guard degrades to
    /// preview-only visibility — never a crash, never a warning.
    #[test]
    fn pre_task_029_records_load_without_post_hash() {
        let raw = r#"{"ts":"2026-11-07T14:02:00Z","session":"s","line":"rm x","author":"human","tracked":[{"path":"x","hash":"abc"}]}"#;
        let record: Record = serde_json::from_str(raw).unwrap();
        assert_eq!(record.tracked[0].post_hash, None);

        let ops = crate::journal::restore::build_ops(&[record], 5);
        let drift = crate::journal::restore::check_drift(&ops[0]);
        assert!(drift.clean(), "no fingerprint is not drift");
        assert_eq!(drift.unverified.len(), 1);
    }

    /// Task 029: privacy-redacted paths never enter the fingerprint set —
    /// their content is not observed, not even to hash it.
    #[test]
    fn redacted_paths_are_never_fingerprinted() {
        let (journal, base, _) = open_journal("fp-redacted");
        let cwd = base.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let secret = cwd.join(".env");
        std::fs::write(&secret, b"TOKEN=x").unwrap();

        journal.process("rm .env", Some(cwd.clone()), Author::Human);
        journal.fingerprint_previous();

        let recs = records(&journal);
        assert_eq!(recs[0].redacted, vec![secret.display().to_string()]);
        assert!(recs[0].tracked[0].post_hash.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn fingerprint_without_pending_is_a_noop() {
        let (journal, base, _) = open_journal("fp-none");
        journal.fingerprint_previous();
        assert!(records(&journal).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
