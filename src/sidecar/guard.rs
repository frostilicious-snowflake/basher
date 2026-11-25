//! The parent-death guard for the Open Terminal sidecar (BR-027).
//!
//! Basher owns the sidecar's whole lifecycle (DC-014), but its teardown runs
//! only on a *graceful* exit: a `SIGKILL`, or any of the `_exit` signal
//! handlers in `app::terminal`, skips it, and the sidecar — a `uvx` wrapper
//! plus the Python grandchild that actually holds the port — is reparented to
//! `launchd`/`init` (`ppid 1`) and lives for days.
//!
//! Two mechanisms close that hole, both here so no `cfg` reaches app code
//! (DC-025):
//!
//! 1. **Its own process group.** [`spawn`] places the sidecar in a fresh
//!    process group, so a single group signal
//!    ([`crate::sidecar::terminate_group`]) reaches the wrapper *and* the
//!    Python grandchild — the `uvx` wrapper does not forward a signal to its
//!    child, which is why the old single-pid `terminate_tree` left the
//!    grandchild behind on unix.
//! 2. **A guard process that outlives Basher.** [`spawn`] also starts a tiny
//!    detached process (a re-exec of this binary with the hidden [`GUARD_ARG`])
//!    that watches the sidecar's group and reaps it the moment its parent —
//!    Basher — goes away, however Basher died. On unix the guard notices by
//!    polling `getppid()` (a reparented process no longer matches); on Windows
//!    by polling the owner's liveness. The guard also exits once the group is
//!    empty, so guards never accumulate.
//!
//! The guard is the "watchdog process that polls `getppid()`" from the usual
//! portable playbook — portable here because the guard is the same Rust binary
//! on every tier rather than a `sh`/PowerShell snippet.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The hidden `argv[1]` that turns a re-exec of Basher into a sidecar guard.
/// Checked in `main` before any CLI parsing, so the guard never touches the
/// config, the splash or the terminal.
pub const GUARD_ARG: &str = "__sidecar-guard";

/// How often the guard re-checks its parent and the sidecar's group.
const POLL: Duration = Duration::from_millis(500);

/// How long the group gets between the guard's `SIGTERM` and its `SIGKILL`.
const KILL_GRACE: Duration = Duration::from_millis(1000);

/// Spawn `command` as its own process-group leader and start the guard that
/// reaps that group when this process dies.
///
/// A guard that cannot be started is logged and ignored: the group spawn still
/// makes a *graceful* teardown reach the whole tree, and the caller must not
/// fail a first run over a best-effort safety net.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The child leads a new group (its pid is the pgid), so the Python
        // grandchild it starts can be signalled with one `kill(-pgid)`.
        command.process_group(0);
    }
    let child = command.spawn()?;
    let leader = child.id();
    if let Err(err) = start_guard(leader) {
        crate::trace::log(format!(
            "sidecar guard: could not start for pid {leader}: {err} — a hard kill may leak"
        ));
    }
    Ok(child)
}

/// Re-exec this binary as a detached guard for the group `leader`, owned by
/// the current process.
fn start_guard(leader: u32) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .arg(GUARD_ARG)
        .arg(leader.to_string())
        .arg(std::process::id().to_string())
        // Detached: the guard must never hold the terminal or inherit stdout.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn()?;
    Ok(())
}

/// Run the guard from this process's own arguments; never returns. Called from
/// `main` before `Cli::parse`, so an unrecognized hidden argument never
/// reaches clap.
pub fn run_from_args() -> ! {
    // `args[0]` is the executable and `args[1]` is [`GUARD_ARG`].
    let mut args = std::env::args().skip(2);
    let leader: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    let owner: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    // pid 0 means "every process in the group" to `kill` — never act on a
    // malformed invocation.
    if leader == 0 || owner == 0 {
        std::process::exit(2);
    }
    run_forever(leader, owner)
}

/// Watch the sidecar's group: reap it the moment the owner is gone, and exit
/// once the group ends on its own (a normal teardown).
pub fn run_forever(leader: u32, owner: u32) -> ! {
    #[cfg(unix)]
    // SAFETY: `setsid` only detaches the guard into its own session so no
    // controlling terminal and none of Basher's signals reach it.
    unsafe {
        libc::setsid();
    }
    watch(leader, || parent_alive(owner));
    std::process::exit(0)
}

/// The guard loop, with the parent check injected so it can be unit-tested.
/// Returns once the parent is gone or the group is empty.
fn watch(leader: u32, mut parent_alive: impl FnMut() -> bool) {
    while parent_alive() && group_alive(leader) {
        std::thread::sleep(POLL);
    }
    // The group outlived its owner: reap it. (If it is already empty the
    // sidecar ended normally and there is nothing to do.)
    if group_alive(leader) {
        stop_group(leader);
    }
}

/// Whether the guard's owner (its parent process) is still running.
///
/// Unix: the guard's parent *is* the owner, so a reparented guard (Basher is
/// gone) no longer matches `getppid`. Windows: the owner's liveness is polled
/// directly (there is no `getppid`).
#[must_use]
pub fn parent_alive(owner: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: `getppid` takes no arguments and cannot fail.
        unsafe { libc::getppid() as u32 == owner }
    }
    #[cfg(windows)]
    {
        crate::sidecar::pid_alive(owner)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = owner;
        false
    }
}

/// Whether any process is still in the group led by `leader`.
#[must_use]
pub fn group_alive(leader: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 is the existence probe; it delivers nothing.
        leader != 0 && unsafe { libc::kill(-(leader as libc::c_int), 0) == 0 }
    }
    #[cfg(windows)]
    {
        crate::sidecar::pid_alive(leader)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = leader;
        false
    }
}

/// `SIGTERM` the whole group, then `SIGKILL` it after [`KILL_GRACE`]. A group
/// that is already gone makes both calls a no-op.
pub fn stop_group(leader: u32) {
    #[cfg(unix)]
    {
        if leader == 0 {
            return;
        }
        // SAFETY: a negative pid signals the process group; `SIGTERM` asks and
        // the later `SIGKILL` ends anything that ignores it.
        unsafe {
            libc::kill(-(leader as libc::c_int), libc::SIGTERM);
        }
        std::thread::sleep(KILL_GRACE);
        // SAFETY: as above, with the uncatchable signal.
        unsafe {
            libc::kill(-(leader as libc::c_int), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = crate::sidecar::terminate_tree(leader);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = leader;
    }
}

/// The command line of `pid`, when the platform lets us read another process's
/// — unix `ps -o command= -p <pid>`, `None` elsewhere or on failure. Used by
/// the orphan sweep to prove a recorded pid is still the sidecar we started
/// and not an unrelated process that reused the number.
#[must_use]
pub fn process_command_line(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        crate::sidecar::run_capture("ps", &["-o", "command=", "-p", &pid.to_string()])
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;

    #[cfg(unix)]
    fn grouped_tree(script: &str) -> Child {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command.process_group(0);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.spawn().expect("spawn a grouped process tree")
    }

    #[cfg(unix)]
    fn wait_gone(leader: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while group_alive(leader) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!group_alive(leader), "the whole process group must be gone");
    }

    /// The parent check is `getppid`-based: our parent is the test runner, not
    /// ourselves, so a wrong owner reads as dead.
    #[cfg(unix)]
    #[test]
    fn parent_alive_matches_getppid() {
        // SAFETY: `getppid` takes no arguments.
        let parent = unsafe { libc::getppid() as u32 };
        assert!(parent_alive(parent));
        assert!(!parent_alive(std::process::id()));
        assert!(!parent_alive(0));
    }

    /// The regression: a single-pid kill (`terminate_tree` on unix) leaves the
    /// grandchild behind; the group signal must take the whole tree.
    #[cfg(unix)]
    #[test]
    fn stop_group_reaps_the_whole_tree() {
        // A leader (`sh`) that starts two long-lived grandchildren.
        let mut child = grouped_tree("sleep 30 & sleep 30");
        let leader = child.id();
        assert!(group_alive(leader));
        // Wait for the grandchildren to exist so the group is genuinely
        // multi-process when it is signalled.
        std::thread::sleep(Duration::from_millis(200));
        stop_group(leader);
        let _ = child.wait();
        wait_gone(leader);
    }

    /// The guard's core: when the parent goes away, the watched group is reaped
    /// — the exact behaviour a `SIGKILL`ed Basher relies on.
    #[cfg(unix)]
    #[test]
    fn watch_reaps_the_group_when_the_parent_is_gone() {
        let mut child = grouped_tree("sleep 30 & sleep 30");
        let leader = child.id();
        let alive = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&alive);
        let guard = std::thread::spawn(move || watch(leader, move || flag.load(Ordering::SeqCst)));
        // Give the guard a poll to settle, then "kill" the parent.
        std::thread::sleep(Duration::from_millis(300));
        alive.store(false, Ordering::SeqCst);
        guard.join().expect("the guard loop returns");
        let _ = child.wait();
        wait_gone(leader);
    }

    /// The guard exits by itself once the group is empty, so a normal teardown
    /// leaves no guard behind.
    #[cfg(unix)]
    #[test]
    fn watch_returns_when_the_group_is_already_gone() {
        // A leader that exits immediately: the group is empty at once.
        let child = grouped_tree("true");
        let leader = child.id();
        // Reap it so the pid is fully gone.
        let mut child = child;
        let _ = child.wait();
        let guard = std::thread::spawn(move || watch(leader, || true));
        guard.join().expect("the guard loop returns at once");
    }
}
