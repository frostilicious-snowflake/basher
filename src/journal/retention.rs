//! Journal retention (DC-024): prune entries older than the configured
//! age at startup. The rewrite also *rebuilds the index* — any torn or
//! unparseable line (e.g. a crash mid-write) is dropped.
//!
//! Task 030 adds the snapshot **budget**: the `snapshots/` tree is capped at
//! `tools.journal.retention_bytes`, but only *unreferenced* blobs may be
//! evicted. A blob stays while any journal record inside the retention
//! window references its hash — deleting it would break `:undo` — so a live
//! set larger than the budget is kept intact and its overage is surfaced in
//! the `:journal` notice.

use std::collections::HashSet;
use std::path::Path;
use std::time::SystemTime;

use super::snapshots;

/// Rewrite the journal file, keeping only entries whose `ts` is within
/// `max_age_days` of `now`. Returns the number of entries dropped.
///
/// A missing journal file is not an error (nothing to prune).
pub fn prune_journal(journal: &super::Journal, now: SystemTime) -> std::io::Result<u64> {
    let max_age = chrono::Duration::days(journal.config().retention_days as i64);
    prune_file(&journal.journal_dir().join("commands.jsonl"), now, max_age)
}

/// Core: keep lines that parse as a record with a fresh `ts`.
fn prune_file(path: &Path, now: SystemTime, max_age: chrono::Duration) -> std::io::Result<u64> {
    let contents = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let now_dt = chrono::DateTime::<chrono::Utc>::from(now);

    let mut kept = Vec::new();
    let mut dropped = 0u64;
    for line in contents.lines() {
        if line.trim().is_empty() {
            dropped += 1;
            continue;
        }
        let fresh = extract_ts(line).is_some_and(|ts| {
            let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) else {
                return false;
            };
            now_dt.signed_duration_since(dt.with_timezone(&chrono::Utc)) <= max_age
        });
        if fresh {
            kept.push(line.to_owned());
        } else {
            dropped += 1;
        }
    }

    // Atomic rewrite (temp + rename): a crash keeps the old journal intact.
    let tmp = path.with_extension("jsonl.tmp");
    let mut body = String::new();
    for line in &kept {
        body.push_str(line);
        body.push('\n');
    }
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)?;
    let _ = std::fs::remove_file(&tmp);
    Ok(dropped)
}

/// The blob hashes referenced by journal records still inside the
/// retention window (task 030). Redacted/absent files carry `hash: None`
/// and contribute nothing; torn and expired lines are ignored.
#[must_use]
pub fn live_hashes(journal: &super::Journal, now: SystemTime) -> HashSet<String> {
    let max_age = chrono::Duration::days(journal.config().retention_days as i64);
    let now_dt = chrono::DateTime::<chrono::Utc>::from(now);
    let mut hashes = HashSet::new();
    let Ok(contents) = std::fs::read_to_string(journal.journal_dir().join("commands.jsonl")) else {
        return hashes;
    };
    for line in contents.lines() {
        let Ok(record) = serde_json::from_str::<super::Record>(line) else {
            continue;
        };
        let Ok(ts) = chrono::DateTime::parse_from_rfc3339(&record.ts) else {
            continue;
        };
        if now_dt.signed_duration_since(ts.with_timezone(&chrono::Utc)) > max_age {
            continue;
        }
        for tracked in record.tracked {
            if let Some(hash) = tracked.hash {
                hashes.insert(hash);
            }
        }
    }
    hashes
}

/// What a snapshot-budget enforcement pass did (task 030).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetReport {
    /// Unreferenced blobs removed.
    pub removed: u64,
    /// Blob bytes remaining under `snapshots/`.
    pub total_bytes: u64,
    /// Bytes of blobs still referenced by a live journal record.
    pub referenced_bytes: u64,
    /// The configured budget (`tools.journal.retention_bytes`).
    pub budget_bytes: u64,
}

impl BudgetReport {
    /// How far the live-referenced set alone exceeds the budget (0 when it
    /// fits). Kept blobs are never sacrificed to close this gap.
    #[must_use]
    pub fn overage_bytes(&self) -> u64 {
        self.referenced_bytes.saturating_sub(self.budget_bytes)
    }
}

/// Enforce the snapshots-dir budget (task 030): evict unreferenced blobs
/// oldest-first until the tree fits, never touching a blob a live record
/// references (or one young enough to belong to an in-flight snapshot).
pub fn enforce_snapshot_budget(
    journal: &super::Journal,
    now: SystemTime,
) -> std::io::Result<BudgetReport> {
    let referenced = live_hashes(journal, now);
    let budget = journal.config().retention_bytes;
    let report = snapshots::prune_referenced(
        journal.snapshots_dir(),
        budget,
        &referenced,
        snapshots::PRUNE_GRACE,
    )?;
    Ok(BudgetReport {
        removed: report.removed,
        total_bytes: report.total_bytes,
        referenced_bytes: report.referenced_bytes,
        budget_bytes: budget,
    })
}

/// Pull the `ts` field out of a record line without a full JSON parse.
/// Records are machine-written by this crate, so the shape is stable; a
/// malformed line simply yields `None` and gets dropped (the rebuild).
fn extract_ts(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("{\"ts\":\"")?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{enforce_snapshot_budget, prune_journal};
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("basher-ret-{}-{nanos}-{name}", std::process::id()))
    }

    fn record_line(ts: &str) -> String {
        format!(
            r#"{{"ts":"{ts}","session":"s","line":"echo x","author":"human","tracked":[],"partial":false}}"#
        )
    }

    #[test]
    fn fresh_entries_survive_old_ones_are_dropped() {
        let base = temp_dir("age");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snaps"),
            JournalConfig::default(),
        )
        .unwrap();
        let file = journal.journal_dir().join("commands.jsonl");
        std::fs::write(
            &file,
            format!(
                "{}\n{}\n{}\n",
                record_line("2020-01-01T00:00:00Z"), // ancient
                record_line(chrono::Utc::now().to_rfc3339().as_str()), // fresh
                record_line("2000-01-01T00:00:00Z"), // ancient
            ),
        )
        .unwrap();

        let dropped = prune_journal(&journal, SystemTime::now()).unwrap();
        assert_eq!(dropped, 2);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept.lines().count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn torn_last_line_is_rebuilt_away() {
        let base = temp_dir("torn");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snaps"),
            JournalConfig::default(),
        )
        .unwrap();
        let file = journal.journal_dir().join("commands.jsonl");
        std::fs::write(
            &file,
            format!(
                "{}\n{{\"ts\":\"2026-01-01T00:00:00Z\",\"li",
                record_line(chrono::Utc::now().to_rfc3339().as_str())
            ),
        )
        .unwrap();

        let dropped = prune_journal(&journal, SystemTime::now()).unwrap();
        assert_eq!(dropped, 1);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept.lines().count(), 1);
        assert!(kept.ends_with('\n'));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_journal_is_a_noop() {
        let base = temp_dir("missing");
        let journal = Journal::open(
            base.join("journal"),
            base.join("snaps"),
            JournalConfig::default(),
        )
        .unwrap();
        assert_eq!(prune_journal(&journal, SystemTime::now()).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn custom_retention_days_are_respected() {
        let base = temp_dir("custom");
        let cfg = JournalConfig {
            retention_days: 0,
            ..JournalConfig::default()
        };
        let journal = Journal::open(base.join("journal"), base.join("snaps"), cfg).unwrap();
        let file = journal.journal_dir().join("commands.jsonl");
        // One hour old is already beyond a 0-day retention.
        std::fs::write(&file, record_line("2026-11-07T00:00:00Z")).unwrap();

        let dropped = prune_journal(&journal, SystemTime::now()).unwrap();
        assert_eq!(dropped, 1);
        assert!(std::fs::read_to_string(&file).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- task 030: reference-aware snapshot budget -----------------------

    fn blob_path(dir: &std::path::Path, hash: &str) -> std::path::PathBuf {
        dir.join(&hash[..2]).join(&hash[2..])
    }

    /// Write a 64-hex blob of `bytes` and backdate its mtime by `age_secs`.
    fn write_blob(dir: &std::path::Path, hash: &str, bytes: &[u8], age_secs: u64) {
        let path = blob_path(dir, hash);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(age_secs))
            .unwrap();
    }

    fn record_with_hash(ts: &str, hash: &str) -> String {
        format!(
            r#"{{"ts":"{ts}","session":"s","line":"rm x","author":"human","tracked":[{{"path":"/x","hash":"{hash}"}}],"partial":false}}"#
        )
    }

    /// Unreferenced blobs are evicted oldest-first; a blob referenced by a
    /// record inside the retention window is never touched; a reference in
    /// an *expired* record protects nothing.
    #[test]
    fn budget_prunes_unreferenced_oldest_first_and_keeps_referenced() {
        let base = temp_dir("budget");
        let cfg = JournalConfig {
            retention_bytes: 150,
            ..JournalConfig::default()
        };
        let journal = Journal::open(base.join("journal"), base.join("snaps"), cfg).unwrap();
        let snaps = journal.snapshots_dir().to_path_buf();
        let live = "aa".repeat(32);
        let dead_old = "bb".repeat(32);
        let expired_ref = "cc".repeat(32);
        write_blob(&snaps, &live, &[1u8; 100], 10); // referenced, fresh
        write_blob(&snaps, &dead_old, &[2u8; 100], 7_200); // unreferenced, oldest
        write_blob(&snaps, &expired_ref, &[3u8; 100], 3_600); // referenced only by an expired record
        let fresh_ts = chrono::Utc::now().to_rfc3339();
        let old_ts = (chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339();
        std::fs::write(
            journal.journal_dir().join("commands.jsonl"),
            format!(
                "{}\n{}\n",
                record_with_hash(&fresh_ts, &live),
                record_with_hash(&old_ts, &expired_ref)
            ),
        )
        .unwrap();

        let report = enforce_snapshot_budget(&journal, SystemTime::now()).unwrap();
        assert_eq!(report.removed, 2, "both 100-byte unreferenced blobs go");
        assert_eq!(report.total_bytes, 100);
        assert_eq!(report.referenced_bytes, 100);
        assert_eq!(report.overage_bytes(), 0);
        assert!(blob_path(&snaps, &live).exists(), "referenced blob kept");
        assert!(!blob_path(&snaps, &dead_old).exists(), "oldest evicted");
        assert!(
            !blob_path(&snaps, &expired_ref).exists(),
            "an expired record's reference protects nothing"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// When the live-referenced set alone exceeds the budget, every
    /// referenced blob is kept and the overage is reported (never closed
    /// by sacrificing `:undo`).
    #[test]
    fn overage_is_kept_and_reported_when_live_refs_exceed_the_budget() {
        let base = temp_dir("overage");
        let cfg = JournalConfig {
            retention_bytes: 50,
            ..JournalConfig::default()
        };
        let journal = Journal::open(base.join("journal"), base.join("snaps"), cfg).unwrap();
        let snaps = journal.snapshots_dir().to_path_buf();
        let live = "dd".repeat(32);
        let dead = "ee".repeat(32);
        write_blob(&snaps, &live, &[4u8; 300], 10);
        write_blob(&snaps, &dead, &[5u8; 100], 7_200);
        std::fs::write(
            journal.journal_dir().join("commands.jsonl"),
            format!(
                "{}\n",
                record_with_hash(&chrono::Utc::now().to_rfc3339(), &live)
            ),
        )
        .unwrap();

        let report = enforce_snapshot_budget(&journal, SystemTime::now()).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.total_bytes, 300);
        assert_eq!(report.referenced_bytes, 300);
        assert_eq!(report.overage_bytes(), 250);
        assert!(blob_path(&snaps, &live).exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
