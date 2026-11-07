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

/// Remove the oldest blobs (by mtime) until the tree is at most
/// `max_bytes` total. Stale temp files are removed unconditionally.
/// Returns the number of blobs removed.
pub fn prune(dir: &Path, max_bytes: u64) -> std::io::Result<u64> {
    let mut blobs: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();
    let mut total = 0u64;
    let subs = match std::fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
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
            if name.contains(".tmp-") {
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let mtime = meta.modified().ok().unwrap_or(std::time::UNIX_EPOCH);
            total = total.saturating_add(meta.len());
            blobs.push((entry.path(), mtime, meta.len()));
        }
    }

    if total <= max_bytes {
        return Ok(0);
    }
    // Oldest first.
    blobs.sort_by_key(|b| b.1);
    let mut removed = 0u64;
    for (path, _, len) in &blobs {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(*len);
            removed += 1;
        }
    }
    Ok(removed)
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

        let removed = prune(&snaps, 150).unwrap();
        assert_eq!(removed, 1);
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
        assert_eq!(prune(&snaps, 1000).unwrap(), 0);
        assert_eq!(dir_size(&snaps), 10);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn write_file(base: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = base.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Set a file's atime/mtime (test only; unix, libc is already a dep).
    #[cfg(unix)]
    fn filetime_set(path: &Path, t: std::time::SystemTime) {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return;
        };
        let Ok(dur) = t.duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        let tv = [
            libc::timeval {
                tv_sec: dur.as_secs() as libc::time_t,
                tv_usec: dur.subsec_micros() as libc::suseconds_t,
            },
            libc::timeval {
                tv_sec: dur.as_secs() as libc::time_t,
                tv_usec: dur.subsec_micros() as libc::suseconds_t,
            },
        ];
        // SAFETY: c_path is a valid NUL-terminated path; tv has two
        // correctly-initialized timevals.
        let rc = unsafe { libc::utimes(c_path.as_ptr(), tv.as_ptr()) };
        assert_eq!(rc, 0);
    }

    #[cfg(not(unix))]
    fn filetime_set(_path: &Path, _t: std::time::SystemTime) {}
}
