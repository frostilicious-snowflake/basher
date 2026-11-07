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
    Ai,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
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
        // Held for the whole append: serializes with `process`.
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let snap = self.snapshot_tracked(line, cwd.as_deref());
        self.append_tracked(line, cwd, author, snap);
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
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let plan = parse::plan(line, cwd);
        let mut snap = TrackedSnapshot::default();

        if !plan.untracked {
            for t in plan.tracked {
                if t.redact {
                    // Privacy exclusion: the name is journaled, zero bytes
                    // of the content are ever stored.
                    snap.redacted.push(t.path.display().to_string());
                    snap.tracked.push(TrackedFile {
                        path: t.path.display().to_string(),
                        hash: None,
                    });
                    continue;
                }
                // The sync path is bounded: a file larger than the cap is
                // omitted (its pre-change state is not stored) so the
                // keystroke path stays fast.
                if let Ok(meta) = std::fs::metadata(&t.path) {
                    if meta.len() > snapshots::SYNC_SNAPSHOT_MAX_BYTES {
                        continue;
                    }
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
                        });
                    }
                    // File absent at snapshot time (e.g. an `rm` target) or
                    // snapshotting failed: the line is still journaled.
                    Ok(None) | Err(_) => snap.tracked.push(TrackedFile {
                        path: t.path.display().to_string(),
                        hash: None,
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
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let record = Record {
            ts: chrono::Utc::now().to_rfc3339(),
            session: self.inner.session.clone(),
            cwd: cwd.map(|p| p.display().to_string()),
            line: line.to_owned(),
            author,
            tracked: snap.tracked,
            partial: snap.partial,
            redacted: snap.redacted,
        };

        if let Ok(json) = serde_json::to_string(&record) {
            let path = self.inner.journal_dir.join("commands.jsonl");
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = file.write_all(json.as_bytes());
                let _ = file.write_all(b"\n");
            }
        }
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
    // cap the snapshots directory size.
    let _ = retention::prune_journal(&journal, SystemTime::now());
    let _ = snapshots::prune(journal.snapshots_dir(), journal.config().retention_bytes);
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
    let _ = snapshots::prune(journal.snapshots_dir(), journal.config().retention_bytes);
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

fn record(author: Author, line: &str, cwd: Option<PathBuf>, snap: Option<TrackedSnapshot>) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(journal) = JOURNAL.get().and_then(|j| j.clone()) else {
        return;
    };
    let line = line.to_owned();
    let spawned = std::thread::Builder::new()
        .name("basher-journal".to_owned())
        .spawn(move || match snap {
            Some(snap) => journal.append_tracked(&line, cwd, author, snap),
            None => journal.process(&line, cwd, author),
        });
    // A spawn failure only means this one line is not journaled.
    let _ = spawned;
}

/// Journal/snapshot stats for the `:journal` notice and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub enabled: bool,
    pub entries: u64,
    pub journal_bytes: u64,
    pub snapshot_bytes: u64,
    pub retention_days: u32,
    pub retention_bytes: u64,
}

/// Current stats, or `None` when journaling is not initialized.
#[must_use]
pub fn stats() -> Option<Stats> {
    let journal = JOURNAL.get()?.as_ref()?;
    let file = journal.journal_dir().join("commands.jsonl");
    let (entries, journal_bytes) = count_entries(&file);
    let snapshot_bytes = snapshots::dir_size(journal.snapshots_dir());
    let cfg = journal.config();
    Some(Stats {
        enabled: enabled(),
        entries,
        journal_bytes,
        snapshot_bytes,
        retention_days: cfg.retention_days,
        retention_bytes: cfg.retention_bytes,
    })
}

/// A single-line human-readable summary for the `:journal` notice.
#[must_use]
pub fn stats_line() -> Option<String> {
    let s = stats()?;
    if !s.enabled {
        return Some("journal: disabled".to_owned());
    }
    Some(format!(
        "journal: {} entries · journal {} · snapshots {} · retention {} d / {}",
        s.entries,
        human_size(s.journal_bytes),
        human_size(s.snapshot_bytes),
        s.retention_days,
        human_size(s.retention_bytes),
    ))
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
}
