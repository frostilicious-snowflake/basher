//! Live RAM usage badge: the process's resident set size (`VmRSS`).
//!
//! On Linux this is read from `/proc/self/status`. The parsing is split into a
//! pure function so it can be unit-tested without touching the filesystem.

/// Parse the `VmRSS` value (in kB) from the contents of a `/proc/*/status` file.
///
/// Returns `None` when the field is absent.
// The pure /proc parsers are exercised by the unit tests on every platform;
// only the Linux build calls them in production.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub fn parse_vm_rss_kb(status: &str) -> Option<usize> {
    for line in status.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            // The value is whitespace-padded and followed by a unit (e.g. " kB");
            // trim then take the leading number.
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            return digits.parse::<usize>().ok();
        }
    }
    None
}

/// Read the current process's `VmRSS` in kB from `/proc/self/status`.
#[cfg(target_os = "linux")]
#[must_use]
pub fn current_rss_kb() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_vm_rss_kb(&status)
}

/// Read the current process's resident set size on macOS.
#[cfg(target_os = "macos")]
#[must_use]
pub fn current_rss_kb() -> Option<usize> {
    macos_task_rss_bytes(std::process::id() as libc::pid_t).map(|bytes| (bytes / 1024) as usize)
}

/// Platforms without a kernel RSS query.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[must_use]
pub fn current_rss_kb() -> Option<usize> {
    None
}

/// Format a kilobyte count as a human-readable string (`kB`, `MB`, `GB`).
#[must_use]
pub fn format_kib(kb: usize) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.1} GB", kb as f64 / (1024.0 * 1024.0))
    } else if kb >= 1024 {
        format!("{:.1} MB", kb as f64 / 1024.0)
    } else {
        format!("{kb} kB")
    }
}

/// Parse `PPid` (the parent pid) from a `/proc/<pid>/status` file.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub fn parse_ppid(status: &str) -> Option<u32> {
    for line in status.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("PPid:") {
            return rest.trim().parse::<u32>().ok();
        }
    }
    None
}

/// One process's `/proc` facts, reduced to what the badge needs.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcEntry {
    /// The process id.
    pub pid: u32,
    /// The parent process id.
    pub ppid: u32,
    /// Resident set size in kB.
    pub rss_kb: usize,
}

/// Sum the RSS of the process tree rooted at `root` (the root included).
///
/// This is what "how much memory Basher uses" means: the shell it drives and
/// every service it started (the Open Terminal sidecar, a managed SearXNG)
/// are its children, and reporting only the Rust process's own RSS hides
/// them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub fn sum_tree(entries: &[ProcEntry], root: u32) -> usize {
    let mut total = 0usize;
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        for entry in entries {
            if entry.pid == pid {
                total += entry.rss_kb;
            } else if entry.ppid == pid {
                stack.push(entry.pid);
            }
        }
    }
    total
}

/// Read every process's `(pid, ppid, rss)` from `/proc` (best-effort: any
/// process that vanishes mid-walk is skipped).
#[cfg(target_os = "linux")]
fn read_proc_table() -> Vec<ProcEntry> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for dir_entry in dir.flatten() {
        let Ok(pid) = dir_entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
            continue;
        };
        let (Some(ppid), Some(rss_kb)) = (parse_ppid(&status), parse_vm_rss_kb(&status)) else {
            continue;
        };
        entries.push(ProcEntry { pid, ppid, rss_kb });
    }
    entries
}

/// The process tree's RSS in kB (this process and everything it owns).
#[cfg(target_os = "linux")]
#[must_use]
pub fn tree_rss_kb() -> Option<usize> {
    let root = std::process::id();
    let table = read_proc_table();
    table
        .iter()
        .any(|entry| entry.pid == root)
        .then(|| sum_tree(&table, root))
}

/// One process's resident memory in bytes on macOS.
#[cfg(target_os = "macos")]
fn macos_task_rss_bytes(pid: libc::pid_t) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: `info` is a writable, correctly-sized `proc_taskinfo`.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: the kernel filled the whole struct on success.
    let info = unsafe { info.assume_init() };
    Some(info.pti_resident_size)
}

/// The process tree's RSS in kB on macOS: walk the children with
/// `proc_listchildpids` and sum each process's resident size.
#[cfg(target_os = "macos")]
#[must_use]
pub fn tree_rss_kb() -> Option<usize> {
    let root = std::process::id() as libc::pid_t;
    let mut total: u64 = 0;
    let mut found = false;
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(bytes) = macos_task_rss_bytes(pid) {
            total += bytes;
            found = true;
        }
        let mut children = [0 as libc::pid_t; 64];
        // SAFETY: `children` is a 64-element pid array; the kernel writes at
        // most `size_of_val` bytes and returns how many.
        let written = unsafe {
            libc::proc_listchildpids(
                pid,
                children.as_mut_ptr().cast(),
                std::mem::size_of_val(&children) as libc::c_int,
            )
        };
        if written > 0 {
            let count = written as usize / std::mem::size_of::<libc::pid_t>();
            for &child in &children[..count] {
                if child > 0 {
                    stack.push(child);
                }
            }
        }
    }
    found.then_some((total / 1024) as usize)
}

/// Platforms without a process-tree query.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[must_use]
pub fn tree_rss_kb() -> Option<usize> {
    None
}

/// How long a computed badge is reused: the walk reads every `/proc` entry, so
/// it must not run once per frame.
const CACHE_TTL: std::time::Duration = std::time::Duration::from_millis(1000);

/// The RAM badge text, or a placeholder when the value cannot be determined.
///
/// The value covers the whole process tree (see [`tree_rss_kb`]) and is cached
/// for [`CACHE_TTL`].
#[must_use]
pub fn badge() -> String {
    use std::sync::Mutex;
    use std::time::Instant;
    static CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    let Ok(mut cache) = CACHE.lock() else {
        return "—".to_owned();
    };
    if let Some((at, text)) = cache.as_ref() {
        if at.elapsed() < CACHE_TTL {
            return text.clone();
        }
    }
    let text = match tree_rss_kb() {
        Some(kb) => format_kib(kb),
        None => match current_rss_kb() {
            Some(kb) => format_kib(kb),
            None => "—".to_owned(),
        },
    };
    *cache = Some((Instant::now(), text.clone()));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_rss() {
        let status = "Name:\tbasher\nUmask:\t0022\nVmRSS:\t 12345 kB\nState:\tS\n";
        assert_eq!(parse_vm_rss_kb(status), Some(12345));
    }

    #[test]
    fn parses_vm_rss_no_leading_space() {
        let status = "VmRSS:42 kB\n";
        assert_eq!(parse_vm_rss_kb(status), Some(42));
    }

    #[test]
    fn missing_vm_rss_returns_none() {
        let status = "Name:\tbasher\nState:\tS\n";
        assert_eq!(parse_vm_rss_kb(status), None);
    }

    #[test]
    fn parses_ppid() {
        assert_eq!(
            parse_ppid("Name:\tbasher\nPPid:\t1234\nVmRSS:\t7 kB\n"),
            Some(1234)
        );
        assert_eq!(parse_ppid("Name:\tbasher\n"), None);
    }

    #[test]
    fn sums_the_process_tree_only() {
        // basher(1) -> shell(2) -> child(3); an unrelated tree (9 -> 10)
        // must not count, and neither must a parent (0).
        let table = vec![
            ProcEntry {
                pid: 1,
                ppid: 0,
                rss_kb: 100,
            },
            ProcEntry {
                pid: 2,
                ppid: 1,
                rss_kb: 200,
            },
            ProcEntry {
                pid: 3,
                ppid: 2,
                rss_kb: 300,
            },
            ProcEntry {
                pid: 9,
                ppid: 0,
                rss_kb: 1000,
            },
            ProcEntry {
                pid: 10,
                ppid: 9,
                rss_kb: 1000,
            },
        ];
        assert_eq!(sum_tree(&table, 1), 600);
        assert_eq!(sum_tree(&table, 3), 300);
        assert_eq!(sum_tree(&table, 42), 0);
    }

    #[test]
    fn formats_kib_units() {
        assert_eq!(format_kib(500), "500 kB");
        assert_eq!(format_kib(2048), "2.0 MB");
        assert_eq!(format_kib(3 * 1024 * 1024), "3.0 GB");
    }

    /// The macOS libproc seam: this process's own RSS is always readable,
    /// so the badge has a value (DC-056). The Linux path is covered by the
    /// pure parsers above.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_tree_rss_is_readable() {
        let kb = tree_rss_kb().expect("libproc reports this process's RSS");
        assert!(kb > 0, "RSS must be positive, got {kb}");
    }
}
