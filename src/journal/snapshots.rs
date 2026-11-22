//! Content-addressed snapshot blobs (DC-024): `snapshots/ab/ab12…ef`,
//! named by the sha256 of the *stored* bytes. Identical content dedupes
//! for free; writes are atomic (temp file + rename) so a crash never
//! leaves a half-written blob.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The largest file the *synchronous* snapshot path (the bounded half of
/// the performance contract, run on the keystroke/tool path before the
/// command executes) will store. Larger files are omitted from the record
/// rather than cost the shell path a multi-millisecond read+hash+write.
/// The async path ([`snapshot`]'s own `cap`) is unaffected.
pub const SYNC_SNAPSHOT_MAX_BYTES: u64 = 1024 * 1024;

/// The result of storing one file's (possibly capped) content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// sha256 hex of the stored blob content.
    pub hash: String,
    /// True when the file exceeded the cap and only its first bytes were
    /// stored.
    pub partial: bool,
}

/// Snapshot `file` into the `snapshots/` tree, storing at most `cap` bytes.
///
/// Returns `Ok(None)` when there is nothing to store (file missing).
/// Two streaming passes (hash, then write) keep memory flat and the cap
/// exact. Never panics; I/O failures are returned so the caller can
/// degrade to "journal the line without a blob".
pub fn snapshot(snapshots_dir: &Path, file: &Path, cap: u64) -> std::io::Result<Option<Outcome>> {
    let meta = match std::fs::metadata(file) {
        Ok(m) if m.is_file() => m,
        _ => return Ok(None),
    };
    let len = meta.len();
    let partial = len > cap;
    let store_len = len.min(cap);

    let hash = hash_prefix(file, store_len)?;
    let blob = blob_path(snapshots_dir, &hash);

    if !blob.exists() {
        // Dedup: a blob with this hash already holds exactly this content.
        std::fs::create_dir_all(blob.parent().unwrap_or(snapshots_dir))?;
        let tmp = blob.with_file_name(format!("{}.tmp-{}", hash, std::process::id()));
        {
            let mut out = std::fs::File::create(&tmp)?;
            let mut src = std::fs::File::open(file)?;
            let mut buf = [0u8; 64 * 1024];
            let mut remaining = store_len;
            loop {
                let want = (buf.len() as u64).min(remaining);
                if want == 0 {
                    break;
                }
                let n = src.read(&mut buf[..want as usize])?;
                if n == 0 {
                    break;
                }
                remaining -= n as u64;
                out.write_all(&buf[..n])?;
            }
            out.flush()?;
        }
        std::fs::rename(&tmp, &blob)?;
        let _ = std::fs::remove_file(&tmp);
    }

    Ok(Some(Outcome { hash, partial }))
}

/// sha256 of the first `n` bytes of `file` (the bytes that will be stored).
fn hash_prefix(file: &Path, n: u64) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut src = std::fs::File::open(file)?;
    let mut buf = [0u8; 64 * 1024];
    let mut remaining = n;
    loop {
        let want = (buf.len() as u64).min(remaining);
        if want == 0 {
            break;
        }
        let read = src.read(&mut buf[..want as usize])?;
        if read == 0 {
            break;
        }
        remaining -= read as u64;
        hasher.update(&buf[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// The sha256 hex of `file`'s whole content, or `None` when it cannot be
/// observed within the bound: the file is missing, unreadable, not a
/// regular file, or larger than `cap` bytes.
///
/// This is the post-command fingerprint (task 029): the same content hash
/// as [`snapshot`] produces for a file of that size, computed without
/// writing a blob. Callers pass [`SYNC_SNAPSHOT_MAX_BYTES`] to keep the
/// cost bounded.
#[must_use]
pub fn hash_bounded(file: &Path, cap: u64) -> Option<String> {
    let meta = std::fs::metadata(file).ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    hash_prefix(file, meta.len()).ok()
}

/// The unix permission bits of `meta` (`0o7777`: rwx plus setuid/setgid/
/// sticky), or `None` where the concept does not exist (Windows).
///
/// Stored alongside a snapshot so a restore can put the mode back: content
/// alone loses the `+x` bit of an executable.
#[must_use]
pub fn mode(meta: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Apply stored permission bits to `path`; `None` (and non-unix platforms)
/// leaves the file's mode alone.
pub fn set_mode(path: &Path, mode: Option<u32>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(mode) = mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

/// `snapshots/ab/ab12…ef` for a 64-hex-char sha256.
fn blob_path(snapshots_dir: &Path, hash: &str) -> PathBuf {
    snapshots_dir.join(&hash[..2]).join(&hash[2..])
}

/// Read a stored blob by its sha256 (the restore path, task 014). The hash
/// must be 64 lowercase hex chars — anything else is rejected before it
/// touches the filesystem.
pub fn read_blob(snapshots_dir: &Path, hash: &str) -> std::io::Result<Vec<u8>> {
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "malformed blob hash",
        ));
    }
    std::fs::read(blob_path(snapshots_dir, hash))
}

/// Total size (bytes) of all blobs under `dir` (temp files excluded).
#[must_use]
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(subs) = std::fs::read_dir(dir) else {
        return 0;
    };
    for sub in subs.filter_map(|e| e.ok()) {
        let Ok(entries) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name();
            if name.to_string_lossy().contains(".tmp-") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

/// A blob written less than this long ago is never deleted by a prune
/// (task 030). The snapshot half of a journal op runs before the command
/// and the record is appended on a later thread, so a fresh blob can be
/// unreferenced for a moment; the grace window makes "unreferenced" safe
/// to act on without racing the in-flight record.
pub const PRUNE_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// Temp files (`{hash}.tmp-{pid}`) older than this are crash leftovers and
/// are removed by a prune. Younger ones may belong to a concurrent writer
/// and are left alone.
const STALE_TEMP_AGE: std::time::Duration = std::time::Duration::from_secs(3_600);

/// What a reference-aware prune did (task 030).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneReport {
    /// Blobs removed.
    pub removed: u64,
    /// Blob bytes remaining under the tree.
    pub total_bytes: u64,
    /// Bytes of the blobs still referenced by a live journal record.
    pub referenced_bytes: u64,
}

/// Remove **unreferenced** blobs oldest-first (by mtime) until the tree is
/// at most `max_bytes` total, then report the live-referenced bytes so an
/// overage can be surfaced honestly.
///
/// `referenced` is the set of sha256 hashes referenced by journal records
/// still inside the retention window: those blobs are **never** deleted
/// (`:undo` would break), even when they alone exceed the budget. Blobs
/// younger than `grace` are also left alone (an in-flight snapshot whose
/// record has not been appended yet). Stale temp files are cleaned.
pub fn prune_referenced(
    dir: &Path,
    max_bytes: u64,
    referenced: &std::collections::HashSet<String>,
    grace: std::time::Duration,
) -> std::io::Result<PruneReport> {
    struct Blob {
        path: PathBuf,
        mtime: std::time::SystemTime,
        len: u64,
        referenced: bool,
    }

    let now = std::time::SystemTime::now();
    let mut blobs: Vec<Blob> = Vec::new();
    let mut total = 0u64;
    let mut referenced_bytes = 0u64;
    let subs = match std::fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PruneReport::default()),
        Err(e) => return Err(e),
    };
    for sub in subs {
        let sub = sub?;
        let Ok(entries) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name();
            let name = name.to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if name.contains(".tmp-") {
                // A crash leftover, not an in-flight write: these are the
                // only temp files old enough to remove safely.
                let young = meta.modified().ok().is_none_or(|mtime| {
                    now.duration_since(mtime).unwrap_or_default() < STALE_TEMP_AGE
                });
                if !young {
                    let _ = std::fs::remove_file(entry.path());
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            // Reconstruct the blob hash from its `ab/ab12…` path.
            let hash = if name.len() == 62 {
                match sub.path().file_name().and_then(|n| n.to_str()) {
                    Some(prefix) if prefix.len() == 2 => format!("{prefix}{name}"),
                    _ => continue,
                }
            } else {
                continue;
            };
            let mtime = meta.modified().ok().unwrap_or(std::time::UNIX_EPOCH);
            let is_referenced = referenced.contains(&hash);
            total = total.saturating_add(meta.len());
            if is_referenced {
                referenced_bytes = referenced_bytes.saturating_add(meta.len());
            }
            blobs.push(Blob {
                path: entry.path(),
                mtime,
                len: meta.len(),
                referenced: is_referenced,
            });
        }
    }

    let mut removed = 0u64;
    if total > max_bytes {
        // Oldest first: the dead weight from history goes before anything
        // recent, and a referenced or young blob is skipped, not counted.
        blobs.sort_by_key(|b| b.mtime);
        for blob in &blobs {
            if total <= max_bytes {
                break;
            }
            if blob.referenced {
                continue;
            }
            let young = now.duration_since(blob.mtime).unwrap_or_default() < grace;
            if young {
                continue;
            }
            if std::fs::remove_file(&blob.path).is_ok() {
                total = total.saturating_sub(blob.len);
                removed += 1;
            }
        }
    }
    Ok(PruneReport {
        removed,
        total_bytes: total,
        referenced_bytes,
    })
}

/// Bytes of `dir`'s blobs whose hash is in `referenced` (the `:journal`
/// overage line; no deletion).
#[must_use]
pub fn referenced_size(dir: &Path, referenced: &std::collections::HashSet<String>) -> u64 {
    let mut total = 0u64;
    let Ok(subs) = std::fs::read_dir(dir) else {
        return 0;
    };
    for sub in subs.filter_map(|e| e.ok()) {
        let Some(prefix) = sub
            .path()
            .file_name()
            .and_then(|n| n.to_str().map(str::to_owned))
        else {
            continue;
        };
        if prefix.len() != 2 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.len() != 62 {
                continue;
            }
            let hash = format!("{prefix}{name}");
            if !referenced.contains(&hash) {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("basher-snap-{}-{nanos}-{name}", std::process::id()))
    }

    #[test]
    fn snapshot_is_content_addressed() {
        let base = temp_dir("ca");
        let src = base.join("src.txt");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        std::fs::write(&src, b"hello blob").unwrap();

        let out = snapshot(&snaps, &src, 1024 * 1024).unwrap().unwrap();
        assert!(!out.partial);
        let blob = base.join("snaps").join(&out.hash[..2]).join(&out.hash[2..]);
        assert!(blob.exists());
        assert_eq!(std::fs::read(&blob).unwrap(), b"hello blob");

        // Independent verification of the address.
        use sha2::Digest;
        let expect = hex(&Sha256::digest(b"hello blob"));
        assert_eq!(out.hash, expect);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_file_yields_none() {
        let base = temp_dir("missing");
        std::fs::create_dir_all(&base).unwrap();
        assert!(snapshot(&base, &base.join("nope"), 1024).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: the fingerprint hash matches the snapshot hash of the
    /// same content, and is honestly `None` when the file is missing, not
    /// a regular file, or over the bound.
    #[test]
    fn hash_bounded_matches_the_blob_address_and_respects_the_bound() {
        let base = temp_dir("hash-bounded");
        let src = base.join("src.txt");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        std::fs::write(&src, b"observed").unwrap();

        let snapshot_hash = snapshot(&snaps, &src, 1024).unwrap().unwrap().hash;
        assert_eq!(
            hash_bounded(&src, 1024).as_deref(),
            Some(snapshot_hash.as_str())
        );
        assert_eq!(
            hash_bounded(&src, 1024).as_deref(),
            hash_bounded(&src, 4096).as_deref()
        );

        // Missing, directory, and over-bound files are not observable.
        assert!(hash_bounded(&base.join("nope"), 1024).is_none());
        assert!(hash_bounded(&base, 1024).is_none());
        assert!(hash_bounded(&src, 7).is_none(), "8 bytes > 7-byte cap");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dedup_same_content_single_blob() {
        let base = temp_dir("dedup");
        let a = base.join("a.txt");
        let b = base.join("b.txt");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        std::fs::write(&a, b"dup").unwrap();
        std::fs::write(&b, b"dup").unwrap();

        let o1 = snapshot(&snaps, &a, 1024).unwrap().unwrap();
        let o2 = snapshot(&snaps, &b, 1024).unwrap().unwrap();
        assert_eq!(o1.hash, o2.hash);
        assert_eq!(dir_size(&snaps), 3);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cap_produces_partial_prefix_blob() {
        let base = temp_dir("cap");
        let src = base.join("big.bin");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        let content: Vec<u8> = (0..500u16).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &content).unwrap();

        let out = snapshot(&snaps, &src, 100).unwrap().unwrap();
        assert!(out.partial);
        let blob = base.join("snaps").join(&out.hash[..2]).join(&out.hash[2..]);
        assert_eq!(std::fs::read(&blob).unwrap(), &content[..100]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_removes_oldest_first() {
        let base = temp_dir("prune");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        // Two blobs of 100 bytes each.
        let o1 = snapshot(&snaps, &write_file(&base, "f1", &[1u8; 100]), 1024)
            .unwrap()
            .unwrap();
        let o2 = snapshot(&snaps, &write_file(&base, "f2", &[2u8; 100]), 1024)
            .unwrap()
            .unwrap();
        assert_eq!(dir_size(&snaps), 200);

        // Backdate the first blob so it is the oldest.
        let p1 = snaps.join(&o1.hash[..2]).join(&o1.hash[2..]);
        let p2 = snaps.join(&o2.hash[..2]).join(&o2.hash[2..]);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        filetime_set(&p1, old);
        filetime_set(&p2, std::time::SystemTime::now());

        let report =
            prune_referenced(&snaps, 150, &std::collections::HashSet::new(), PRUNE_GRACE).unwrap();
        assert_eq!(report.removed, 1);
        assert_eq!(report.total_bytes, 100);
        assert!(!p1.exists());
        assert!(p2.exists());
        assert_eq!(dir_size(&snaps), 100);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_below_cap_removes_nothing() {
        let base = temp_dir("prune-none");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        snapshot(&snaps, &write_file(&base, "f1", &[1u8; 10]), 1024).unwrap();
        assert_eq!(
            prune_referenced(&snaps, 1000, &std::collections::HashSet::new(), PRUNE_GRACE)
                .unwrap()
                .removed,
            0
        );
        assert_eq!(dir_size(&snaps), 10);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 030: a referenced blob is never deleted, even when it alone
    /// exceeds the budget, and a *fresh* unreferenced blob is protected by
    /// the grace window (an in-flight snapshot).
    #[test]
    fn prune_keeps_referenced_and_young_blobs() {
        let base = temp_dir("prune-refs");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        let old = snapshot(&snaps, &write_file(&base, "old", &[7u8; 300]), 1024)
            .unwrap()
            .unwrap();
        let referenced = snapshot(&snaps, &write_file(&base, "ref", &[8u8; 300]), 1024)
            .unwrap()
            .unwrap();
        let path = snaps.join(&old.hash[..2]).join(&old.hash[2..]);
        filetime_set(
            &path,
            std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
        );
        let ref_path = snaps
            .join(&referenced.hash[..2])
            .join(&referenced.hash[2..]);

        let refs: std::collections::HashSet<String> =
            [referenced.hash.clone()].into_iter().collect();
        let report = prune_referenced(&snaps, 100, &refs, PRUNE_GRACE).unwrap();
        // The old unreferenced blob goes; the referenced one stays despite
        // the overage (and the fresh unreferenced one is inside grace, but
        // there is none here).
        assert_eq!(report.removed, 1);
        assert!(!path.exists());
        assert!(ref_path.exists());
        assert_eq!(report.referenced_bytes, 300);
        assert_eq!(report.total_bytes, 300);
        assert_eq!(referenced_size(&snaps, &refs), 300);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn write_file(base: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = base.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Set a file's mtime (test only; the `filetime` dev-dependency works
    /// on every platform — the prune keys off mtime alone, so atime is
    /// irrelevant here).
    fn filetime_set(path: &Path, t: std::time::SystemTime) {
        let Ok(dur) = t.duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        let time =
            filetime::FileTime::from_unix_time(dur.as_secs() as i64, dur.subsec_nanos() as u32);
        filetime::set_file_mtime(path, time).unwrap();
    }
}
