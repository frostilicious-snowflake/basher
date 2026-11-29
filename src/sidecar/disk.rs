//! Free-disk preflight for the managed downloads (card 136, DC-115).
//!
//! Basher refuses a model or runtime download when the filesystem cannot hold
//! the artifact plus a small margin, instead of filling the disk and failing
//! late, after the bytes have already crossed the wire. The rule is a
//! **preflight only**: it runs before the first byte, names the shortfall, and
//! never replaces the transfer's own failure paths.
//!
//! The OS read is a portable seam (DC-025), the same shape as `gpu.rs` and
//! `hud/ram.rs`: `statvfs` on unix, `GetDiskFreeSpaceExW` on Windows, and
//! `None` — "the host cannot answer" — wherever the call fails, so a machine
//! that cannot report its free space is **never** refused. The decision itself
//! is a pure function ([`decide`]), unit-tested against fixture bytes.

use std::path::Path;

use crate::error::AppError;

/// Headroom added to an artifact's own size before a download is refused.
///
/// The runtime install unpacks its archive beside the cached copy (peak ≈
/// twice the archive), and every filesystem carries some slack; the figure is
/// deliberately modest, so a machine that can hold the artifact is never
/// refused for want of a few hundred megabytes (DC-115). Not configurable in
/// v1 (DC-050 untouched).
pub const DOWNLOAD_MARGIN_BYTES: u64 = 512 * 1024 * 1024;

/// The comparison of an artifact's requirement against a filesystem's free
/// space — the pure half of the preflight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// `needed + margin` fits in the free space, or the free space is unknown.
    Enough,
    /// It does not fit: `deficit` more bytes must be freed first.
    Short {
        /// The artifact's own size (the resumable remainder, not the whole).
        needed: u64,
        /// The filesystem's free space at the check.
        free: u64,
        /// `needed + margin - free`: the bytes that must be freed.
        deficit: u64,
    },
}

/// Compare an artifact's `needed` bytes (plus `margin`) against `free`.
///
/// `free == None` means the host could not report its free space — always
/// [`Space::Enough`], never a refusal (DC-115).
#[must_use]
pub fn decide(needed: u64, margin: u64, free: Option<u64>) -> Space {
    let Some(free) = free else {
        return Space::Enough;
    };
    let required = needed.saturating_add(margin);
    if free >= required {
        Space::Enough
    } else {
        Space::Short {
            needed,
            free,
            deficit: required - free,
        }
    }
}

/// Free bytes on the filesystem that holds `path`, walking up to the nearest
/// existing ancestor (a download target may not exist yet), or `None` when the
/// host cannot answer.
#[must_use]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let mut probe = path;
    loop {
        if let Some(bytes) = free_bytes_exact(probe) {
            return Some(bytes);
        }
        probe = probe.parent()?;
    }
}

/// Refuse `label`'s download when the filesystem cannot hold `needed` bytes
/// plus [`DOWNLOAD_MARGIN_BYTES`].
///
/// `path` is the download's destination — its filesystem is the one that
/// matters. A preflight only (DC-115): an unanswerable host passes, and the
/// caller's own failure paths stay exactly as they were.
pub fn check(path: &Path, needed: u64, label: &str) -> Result<(), AppError> {
    match decide(needed, DOWNLOAD_MARGIN_BYTES, free_bytes(path)) {
        Space::Enough => Ok(()),
        Space::Short {
            needed,
            free,
            deficit,
        } => Err(AppError::Sidecar(crate::i18n::ta(
            "disk-not-enough-space-for-label-needed-free-deficit",
            &[
                ("label", label.to_owned()),
                ("needed", super::llamacpp::display_size(needed)),
                ("free", super::llamacpp::display_size(free)),
                ("deficit", super::llamacpp::display_size(deficit)),
            ],
        ))),
    }
}

/// The platform read: free bytes available to this user on the filesystem that
/// holds `path`, or `None` when the host cannot answer.
#[cfg(unix)]
fn free_bytes_exact(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is a valid NUL-terminated path and `stat` is a valid
    // out-pointer; `statvfs` writes it only on success.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: `statvfs` returned 0, so it initialised every field.
    let stat = unsafe { stat.assume_init() };
    // `f_bavail` (what an unprivileged caller may use) is the honest figure;
    // `f_frsize` is the block size in bytes (some platforms leave it zero, so
    // fall back to `f_bsize`).
    let block = if stat.f_frsize == 0 {
        stat.f_bsize as u64
    } else {
        stat.f_frsize as u64
    };
    Some((stat.f_bavail as u64).saturating_mul(block))
}

/// The platform read: `GetDiskFreeSpaceExW` returns the bytes available to the
/// calling user (the `lpFreeBytesAvailableToCaller` out-parameter).
#[cfg(windows)]
fn free_bytes_exact(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available: u64 = 0;
    // SAFETY: `wide` is NUL-terminated and the out-pointers are valid.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

/// A host that is neither unix nor Windows cannot be asked — never a refusal.
#[cfg(not(any(unix, windows)))]
fn free_bytes_exact(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_refuses_only_when_the_requirement_exceeds_the_space() {
        // Plenty free.
        assert_eq!(decide(10, 5, Some(100)), Space::Enough);
        // Exactly enough (free == needed + margin) is not short.
        assert_eq!(decide(10, 5, Some(15)), Space::Enough);
        // One byte short: the deficit is exact.
        assert_eq!(
            decide(10, 5, Some(14)),
            Space::Short {
                needed: 10,
                free: 14,
                deficit: 1,
            }
        );
        // The margin is part of the requirement, not a separate allowance.
        assert_eq!(
            decide(0, 5, Some(4)),
            Space::Short {
                needed: 0,
                free: 4,
                deficit: 1,
            }
        );
    }

    #[test]
    fn an_unknown_free_space_is_never_a_refusal() {
        assert_eq!(decide(u64::MAX, u64::MAX, None), Space::Enough);
    }

    #[test]
    fn a_huge_requirement_saturates_instead_of_overflowing() {
        assert_eq!(
            decide(u64::MAX, u64::MAX, Some(1)),
            Space::Short {
                needed: u64::MAX,
                free: 1,
                deficit: u64::MAX - 1,
            }
        );
    }

    #[test]
    fn free_bytes_walks_up_to_an_existing_ancestor() {
        // The nested path does not exist, but the temp dir above it does, so
        // the walk finds the filesystem's free space rather than giving up.
        let nested = std::env::temp_dir().join("basher-disk-nonexistent/deeper");
        assert!(free_bytes(&nested).is_some());
    }

    #[test]
    fn a_missing_path_alone_has_no_free_space() {
        let missing = std::env::temp_dir().join("basher-disk-does-not-exist-xyzzy");
        assert!(free_bytes_exact(&missing).is_none());
    }

    #[test]
    fn check_passes_a_small_artifact_and_refuses_an_impossible_one() {
        let dir = std::env::temp_dir();
        assert!(check(&dir, 1, "tiny model").is_ok());
        let err = check(&dir, u64::MAX, "huge model").expect_err("must refuse");
        let text = err.to_string();
        assert!(text.contains("huge model"), "{text}");
        assert!(text.contains("disk space"), "{text}");
    }
}
