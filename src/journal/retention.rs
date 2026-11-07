//! Journal retention (DC-024): prune entries older than the configured
//! age at startup. The rewrite also *rebuilds the index* — any torn or
//! unparseable line (e.g. a crash mid-write) is dropped.

use std::path::Path;
use std::time::SystemTime;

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
    use super::prune_journal;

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
}
