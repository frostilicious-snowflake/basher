//! Live RAM usage badge: the memory Basher and everything it manages use.
//!
//! On Linux this is the process tree's `VmRSS` from `/proc`. macOS reads the
//! same figure through libproc, and Windows through `GetProcessMemoryInfo`,
//! which reports the process's *working set*: the pages currently resident in
//! physical memory. The working set is the documented analogue of RSS, not
//! the same number — it counts shared pages, so a DLL mapped into many
//! processes is resident in each of them and the figure reads higher than
//! Linux's RSS would for the same workload. The badge keeps its label and
//! units; only the underlying measurement differs.
//!
//! **macOS adds the physical footprint.** A llama.cpp model on Apple Silicon
//! lives in unified memory through Metal, and neither figure alone sees it:
//! an MTLBuffer allocation is counted in the *physical footprint* (what
//! Activity Monitor's "Memory" column shows) but only partially in the RSS,
//! while the model's mmap'd weights are the reverse. Measured with a 2.6 GB
//! `MTLBuffer`: RSS 1369 MB, footprint 2526 MB. So the badge reports
//! **resident + footprint** — the union never hides the model.
//!
//! The walk also counts the services Basher *adopted* across restarts: a
//! llama.cpp or SearXNG server started by a previous Basher that died (DC-110)
//! is reparented to launchd and is no longer a child, yet the new Basher
//! reuses it via the state file. Such pids are registered
//! ([`register_managed`]) and included in the walk, de-duplicated against the
//! child tree.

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
pub fn current_memory_kb() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_vm_rss_kb(&status)
}

/// Read the current process's memory on macOS (resident + footprint).
#[cfg(target_os = "macos")]
#[must_use]
pub fn current_memory_kb() -> Option<usize> {
    macos_task_bytes(std::process::id() as libc::pid_t).map(|bytes| (bytes / 1024) as usize)
}

/// Read a process's working-set size in kB from an already-open process handle.
///
/// The working set is the set of pages currently resident in physical memory:
/// the documented analogue of RSS on Windows.
#[cfg(windows)]
fn handle_working_set_kb(process: windows_sys::Win32::Foundation::HANDLE) -> Option<usize> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };

    // `cb` must name the struct's size before the call, or the query fails.
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..PROCESS_MEMORY_COUNTERS::default()
    };
    // SAFETY: `process` is a live handle with query rights (the current-process
    // pseudo-handle or a handle from `OpenProcess`), and `counters` is a
    // writable, correctly-sized `PROCESS_MEMORY_COUNTERS` whose `cb` names that
    // size.
    let ok = unsafe { GetProcessMemoryInfo(process, &mut counters, size) };
    // A failed query is `None`, never a fabricated `0`.
    (ok != 0).then(|| counters.WorkingSetSize / 1024)
}

/// Read the current process's working-set size in kB on Windows.
#[cfg(windows)]
#[must_use]
pub fn current_memory_kb() -> Option<usize> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: `GetCurrentProcess` returns the current-process pseudo-handle,
    // which is always valid and must never be closed.
    let me = unsafe { GetCurrentProcess() };
    handle_working_set_kb(me)
}

/// Platforms without a kernel memory query.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[must_use]
pub fn current_memory_kb() -> Option<usize> {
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

/// The services Basher manages but does not own as children: an adopted
/// llama.cpp or SearXNG server (reparented to launchd after a previous Basher
/// died, reused via the state file) is invisible to the process-tree walk, yet
/// Basher is responsible for it. The sidecar modules record the adopted pids
/// here; the walk includes them.
static MANAGED: std::sync::Mutex<Vec<(&'static str, u32)>> = std::sync::Mutex::new(Vec::new());

/// Record `pid` as the instance Basher manages for `service`. A service holds
/// one pid: registering again replaces the previous entry (the server was
/// restarted).
pub fn register_managed(service: &'static str, pid: u32) {
    if let Ok(mut list) = MANAGED.lock() {
        if let Some(slot) = list.iter_mut().find(|(key, _)| *key == service) {
            slot.1 = pid;
        } else {
            list.push((service, pid));
        }
    }
}

/// Forget the recorded pid for `service` (the instance was stopped).
pub fn unregister_managed(service: &'static str) {
    if let Ok(mut list) = MANAGED.lock() {
        list.retain(|(key, _)| *key != service);
    }
}

/// The registered managed pids, in a stable order.
fn managed_pids() -> Vec<u32> {
    MANAGED
        .lock()
        .map(|list| list.iter().map(|(_, pid)| *pid).collect())
        .unwrap_or_default()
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

/// Sum the resident memory of the process trees rooted at `root` and at every
/// adopted pid in `managed` (each root included).
///
/// This is what "how much memory Basher uses" means: the shell it drives and
/// every service it started are its children, and a managed service adopted
/// across a restart is not a child anymore — the `managed` pids are counted
/// separately and de-duplicated against the root's tree.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
#[must_use]
pub fn sum_roots(entries: &[ProcEntry], root: u32, managed: &[u32]) -> usize {
    let mut total = 0usize;
    let mut visited: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack = vec![root];
    stack.extend(managed.iter().copied());
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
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

/// Sum the resident memory of the process tree rooted at `root` (the root
/// included) — the pre-adopted-services form of [`sum_roots`]. Used by the
/// tests only, so it is dead in a non-test build.
#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub fn sum_tree(entries: &[ProcEntry], root: u32) -> usize {
    sum_roots(entries, root, &[])
}

/// Read every process's `(pid, ppid, rss)` from `/proc` (best-effort: any
/// process that vanishes mid-walk is skipped).
#[cfg(target_os = "linux")]
fn read_proc_table() -> Vec<ProcEntry> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        let Some(rss_kb) = parse_vm_rss_kb(&status) else {
            continue;
        };
        let Some(ppid) = parse_ppid(&status) else {
            continue;
        };
        entries.push(ProcEntry { pid, ppid, rss_kb });
    }
    entries
}

/// Parse the `PPid` (the parent pid) from the contents of a `/proc/*/status`
/// file. Returns `None` when the field is absent.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[must_use]
pub fn parse_ppid(status: &str) -> Option<u32> {
    for line in status.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("PPid:") {
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            return digits.parse::<u32>().ok();
        }
    }
    None
}

/// The process tree's memory in kB (this process and everything it owns,
/// adopted services included).
#[cfg(target_os = "linux")]
#[must_use]
pub fn tree_memory_kb() -> Option<usize> {
    let root = std::process::id();
    let table = read_proc_table();
    table
        .iter()
        .any(|entry| entry.pid == root)
        .then(|| sum_roots(&table, root, &managed_pids()))
}

/// One process's memory in bytes on macOS: the resident size plus the
/// physical footprint. The footprint is what Activity Monitor's "Memory"
/// column shows; it counts Metal/IOKit allocations that the RSS misses, but
/// not the clean file-backed pages the RSS counts — a loaded llama.cpp model
/// has both. `proc_pid_rusage` returns both in one call.
#[cfg(target_os = "macos")]
fn macos_task_bytes(pid: libc::pid_t) -> Option<u64> {
    let mut info = libc::rusage_info_v0 {
        ri_uuid: [0; 16],
        ri_user_time: 0,
        ri_system_time: 0,
        ri_pkg_idle_wkups: 0,
        ri_interrupt_wkups: 0,
        ri_pageins: 0,
        ri_wired_size: 0,
        ri_resident_size: 0,
        ri_phys_footprint: 0,
        ri_proc_start_abstime: 0,
        ri_proc_exit_abstime: 0,
    };
    // SAFETY: `info` is a live `rusage_info_v0` of exactly the flavor size the
    // kernel expects, and the kernel writes only into it.
    let ok = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V0,
            std::ptr::addr_of_mut!(info).cast(),
        )
    };
    if ok != 0 {
        return None;
    }
    Some(info.ri_resident_size.saturating_add(info.ri_phys_footprint))
}

/// The direct children of `pid` (best-effort: an empty list when the kernel
/// query fails).
#[cfg(target_os = "macos")]
fn macos_children(pid: libc::pid_t) -> Vec<libc::pid_t> {
    let mut children = [0 as libc::pid_t; 64];
    // SAFETY: `children` is a 64-element pid array; the kernel writes at most
    // `size_of_val` bytes and returns how many.
    let written = unsafe {
        libc::proc_listchildpids(
            pid,
            children.as_mut_ptr().cast(),
            std::mem::size_of_val(&children) as libc::c_int,
        )
    };
    if written <= 0 {
        return Vec::new();
    }
    let count = written as usize / std::mem::size_of::<libc::pid_t>();
    children[..count]
        .iter()
        .copied()
        .filter(|child| *child > 0)
        .collect()
}

/// The process tree's memory in kB on macOS: walk the children with
/// `proc_listchildpids` and sum each process's resident + footprint size.
/// The adopted services ([`managed_pids`]) are extra roots, de-duplicated
/// against the child tree.
#[cfg(target_os = "macos")]
#[must_use]
pub fn tree_memory_kb() -> Option<usize> {
    let root = std::process::id() as libc::pid_t;
    let mut total: u64 = 0;
    let mut found = false;
    let mut visited: std::collections::HashSet<libc::pid_t> = std::collections::HashSet::new();
    let mut stack = vec![root];
    // The adopted services are extra roots: a reparented llama.cpp is not a
    // child of this process, so the child walk alone would miss it.
    stack.extend(managed_pids().into_iter().map(|pid| pid as libc::pid_t));
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if let Some(bytes) = macos_task_bytes(pid) {
            total += bytes;
            found = true;
        }
        for child in macos_children(pid) {
            stack.push(child);
        }
    }
    found.then_some((total / 1024) as usize)
}

/// One process's working-set size in kB on Windows, or `None` when the process
/// cannot be queried (it exited mid-walk, or it is a protected system process).
#[cfg(windows)]
fn process_working_set_kb(pid: u32) -> Option<usize> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: `OpenProcess` with the least privilege that can read memory
    // counters; the handle is closed on every path.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let kb = handle_working_set_kb(handle);
    unsafe {
        CloseHandle(handle);
    }
    kb
}

/// Read every process's `(pid, ppid, working set)` from a Toolhelp snapshot
/// (best-effort: a process that cannot be opened is skipped — the same
/// contract as [`read_proc_table`] on Linux).
#[cfg(windows)]
fn read_process_table() -> Vec<ProcEntry> {
    use windows_sys::Win32::System::Diagnostics::Toolhelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: `snapshot` is a valid `CreateToolhelp32Snapshot` handle...
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..PROCESSENTRY32W::default()
        };
        let mut entries = Vec::new();
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let working_set_kb = process_working_set_kb(entry.th32ProcessID);
                if let Some(rss_kb) = working_set_kb {
                    entries.push(ProcEntry {
                        pid: entry.th32ProcessID,
                        ppid: entry.th32ParentProcessID,
                        rss_kb,
                    });
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        windows_sys::Win32::Foundation::CloseHandle(snapshot);
        entries
    }
}

/// The process tree's memory in kB on Windows, summed by the same
/// platform-neutral [`sum_roots`] the other platforms use.
#[cfg(windows)]
#[must_use]
pub fn tree_memory_kb() -> Option<usize> {
    let root = std::process::id();
    let table = read_process_table();
    table
        .iter()
        .any(|entry| entry.pid == root)
        .then(|| sum_roots(&table, root, &managed_pids()))
}

/// Platforms without a process-tree query.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[must_use]
pub fn tree_memory_kb() -> Option<usize> {
    None
}

/// How long a computed badge is reused: the walk reads every process's
/// counters, so it must not run once per frame.
const CACHE_TTL: std::time::Duration = std::time::Duration::from_millis(1000);

/// The RAM badge text, or a placeholder when the value cannot be measured.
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
    let text = match tree_memory_kb() {
        Some(kb) => format_kib(kb),
        None => match current_memory_kb() {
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
        let status = "Name:\tbasher\nVmRSS:\t 12345 kB\nVmHWM:\t 23456 kB\n";
        assert_eq!(parse_vm_rss_kb(status), Some(12345));
        assert_eq!(parse_vm_rss_kb("Name:\tbasher\n"), None);
    }

    #[test]
    fn parses_ppid() {
        assert_eq!(parse_ppid("PPid:\t 42\n"), Some(42));
        assert_eq!(parse_ppid("Name:\tbasher\n"), None);
    }

    #[test]
    fn formats_kib() {
        assert_eq!(format_kib(500), "500 kB");
        assert_eq!(format_kib(2048), "2.0 MB");
        assert_eq!(format_kib(2048 * 1024), "2.0 GB");
    }

    #[test]
    fn sums_the_process_tree() {
        // basher(1) -> shell(2) -> child(3); an unrelated tree (9 -> 10) must
        // not count.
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
                rss_kb: 400,
            },
            ProcEntry {
                pid: 9,
                ppid: 0,
                rss_kb: 800,
            },
            ProcEntry {
                pid: 10,
                ppid: 9,
                rss_kb: 1600,
            },
        ];
        assert_eq!(sum_tree(&table, 1), 700);
        assert_eq!(sum_roots(&table, 1, &[]), 700);
    }

    #[test]
    fn sums_adopted_services_that_are_not_children() {
        // basher(1) -> shell(2); a reparented llama.cpp (7, whose parent is
        // launchd/init after a Basher died) is not a child of the root tree
        // but is managed, so it counts.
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
                pid: 7,
                ppid: 0,
                rss_kb: 4000,
            },
            ProcEntry {
                pid: 8,
                ppid: 7,
                rss_kb: 800,
            },
        ];
        assert_eq!(sum_tree(&table, 1), 300);
        assert_eq!(sum_roots(&table, 1, &[7]), 5100);
    }

    #[test]
    fn does_not_count_an_adopted_service_twice() {
        // A managed pid that IS part of the root's tree (the server was
        // started fresh this session) is counted once.
        let table = vec![
            ProcEntry {
                pid: 1,
                ppid: 0,
                rss_kb: 100,
            },
            ProcEntry {
                pid: 7,
                ppid: 1,
                rss_kb: 4000,
            },
        ];
        assert_eq!(sum_roots(&table, 1, &[7]), 4100);
    }

    #[test]
    fn registers_and_forgets_managed_services() {
        // A nonexistent pid on purpose: the registry is a pure list; the walk
        // skips pids the kernel cannot query.
        register_managed("llama", 999_999_999);
        assert_eq!(managed_pids(), vec![999_999_999]);
        register_managed("llama", 999_999_998);
        assert_eq!(managed_pids(), vec![999_999_998]);
        unregister_managed("llama");
        assert!(managed_pids().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_tree_memory_is_readable() {
        // The badge's own process is always queryable, so the walk has a value
        // (DC-056).
        let kb = tree_memory_kb().expect("libproc reports this process's memory");
        assert!(kb > 0, "memory must be positive, got {kb}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_tree_memory_includes_this_process() {
        // The tree walk includes this process's own figure (resident +
        // footprint). The two calls measure nearby instants and memory
        // fluctuates between them, so the check allows a generous slack —
        // it catches the walk losing the root or the union metric, not
        // noise.
        let own = current_memory_kb().expect("own memory readable");
        let kb = tree_memory_kb().expect("readable");
        assert!(
            kb >= own / 2,
            "the tree ({kb}) must include the process ({own})"
        );
    }
}
