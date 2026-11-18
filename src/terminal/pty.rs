//! PTY management: spawn the user's shell in a pseudo-terminal.
//!
//! A background thread reads the PTY master into an `mpsc` channel so the main
//! event loop can drain output without blocking. Keystrokes are written back to
//! the master through a shared, lockable writer handle.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use portable_pty::{CommandBuilder, PtySize};

use crate::error::AppError;
use crate::terminal::wake::Wake;

/// The platform's fallback shell, used when neither `$SHELL` nor the account's
/// login shell names a usable one (DC-098).
///
/// Linux keeps `/bin/bash` (tier 1; unchanged), macOS gets `/bin/zsh` — the
/// system login shell since 10.15 and the shell `shell_defs` already parses —
/// and other Unixes get the POSIX `/bin/sh`. Windows (`ConPTY`, tier 3, not
/// started) keeps the historical value so this change is a no-op there.
#[cfg(target_os = "linux")]
const DEFAULT_SHELL: &str = "/bin/bash";
#[cfg(target_os = "macos")]
const DEFAULT_SHELL: &str = "/bin/zsh";
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const DEFAULT_SHELL: &str = "/bin/sh";
#[cfg(not(unix))]
const DEFAULT_SHELL: &str = "/bin/bash";

/// The user's shell, resolved once and shared by the PTY spawn and the rc-file
/// router (`input::shell_defs`), so the shell that runs and the shell whose
/// aliases are parsed cannot disagree (DC-098).
///
/// Order: `$SHELL` when it is usable, then the account's login shell from the
/// password database (`getpwuid_r`), then [`DEFAULT_SHELL`]. `$SHELL` wins
/// because a user who sets it means it; the account entry is the authoritative
/// login shell when the environment is bare (a launcher, `env -i`, a daemon),
/// which is the macOS case that used to hand zsh users a bash 3.2.
#[must_use]
pub fn shell() -> String {
    let from_env = std::env::var("SHELL").ok();
    resolve_shell(from_env.as_deref(), account_shell())
}

/// The pure resolution rule behind [`shell`], unit-tested without touching the
/// process environment.
fn resolve_shell(from_env: Option<&str>, account: Option<String>) -> String {
    match from_env.map(str::trim) {
        Some(shell) if usable(shell) => shell.to_owned(),
        _ => account
            .filter(|shell| usable(shell))
            .unwrap_or_else(|| DEFAULT_SHELL.to_owned()),
    }
}

/// Whether `shell` can be spawned. A bare name (no `/`) is a `PATH` lookup and
/// is left to the spawner; an absolute or relative *path* must exist, so a
/// stale `$SHELL` falls through to the account entry instead of failing the
/// spawn.
fn usable(shell: &str) -> bool {
    !shell.is_empty() && (!shell.contains('/') || std::path::Path::new(shell).is_file())
}

/// The account's login shell from the password database (`pw_shell`).
#[cfg(unix)]
fn account_shell() -> Option<String> {
    use std::ffi::CStr;

    let mut passwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    // 4 KiB is the usual `_SC_GETPW_R_SIZE_MAX`; a truncated answer is treated
    // as "unknown" rather than retried, because the fallback is always safe.
    let mut buf = [0 as libc::c_char; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `passwd` and `buf` are writable and live for the call; `result`
    // is a valid out-pointer. On success `result` points at `passwd`, and
    // `pw_shell` points into `buf`, which outlives every use below.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            passwd.as_mut_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: `getpwuid_r` returned 0 and set `result` to `passwd`, so every
    // field is initialised.
    let passwd = unsafe { passwd.assume_init() };
    if passwd.pw_shell.is_null() {
        return None;
    }
    // SAFETY: `pw_shell` is a NUL-terminated string pointing into `buf`.
    let shell = unsafe { CStr::from_ptr(passwd.pw_shell) };
    shell.to_str().ok().map(ToOwned::to_owned)
}

/// Non-Unix platforms have no password database seam yet.
#[cfg(not(unix))]
fn account_shell() -> Option<String> {
    None
}

/// A PTY-backed shell process plus the handles the app needs to drive it.
pub struct Pty {
    /// Child process handle (kept alive so the shell is not reaped early).
    child: Box<dyn portable_pty::Child + Send>,
    /// Master handle used to resize the PTY (sends SIGWINCH to the shell).
    master: Box<dyn portable_pty::MasterPty + Send>,
    /// Shared, lockable writer for sending keystrokes into the PTY.
    writer: Arc<Mutex<dyn Write + Send>>,
    /// Receiver for output chunks produced by the reader thread.
    ///
    /// **Only the app's drain loop may receive from this channel.** Any other
    /// `try_recv` would silently eat shell output (this was the "missing
    /// prompt / missing MOTD lines" bug: the shell-exit check consumed the
    /// first chunk of every burst).
    pub receiver: Receiver<Vec<u8>>,
    /// Signaled exactly once when the reader thread finishes (shell gone).
    exit_rx: Receiver<()>,
    /// Poked by the reader thread whenever output arrives, so the main loop
    /// wakes immediately instead of waiting out a poll timeout (task 063).
    wake: Wake,
    /// When bytes were last written to the PTY. The main loop takes it on the
    /// first output chunk to log the keystroke→echo latency (task 063).
    last_write: Arc<Mutex<Option<Instant>>>,
}

/// Handle for writing input into the PTY. Cheap to clone (shares the writer).
#[derive(Clone)]
pub struct PtyWriter {
    inner: Arc<Mutex<dyn Write + Send>>,
    /// Shared with [`Pty`]: stamped on every successful write.
    last_write: Arc<Mutex<Option<Instant>>>,
}

impl PtyWriter {
    /// Write raw bytes into the PTY.
    pub fn write(&self, bytes: &[u8]) -> Result<(), AppError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|err| AppError::Spawn(format!("PTY writer lock poisoned: {err}")))?;
        guard
            .write_all(bytes)
            .and_then(|()| guard.flush())
            .map_err(|err| AppError::Spawn(format!("failed to write to PTY: {err}")))?;
        // Record the write time for the keystroke→echo trace (task 063). A
        // poisoned lock is non-fatal: the trace simply loses one sample.
        if let Ok(mut at) = self.last_write.lock() {
            *at = Some(Instant::now());
        }
        Ok(())
    }
}

impl Pty {
    /// Spawn the user's shell ([`shell`]) as an interactive login shell
    /// (`-i -l`) inside a PTY of the given size, and start the reader thread.
    pub fn spawn(rows: u16, cols: u16) -> Result<Self, AppError> {
        let shell = shell();
        // The directory Basher was launched from; the shell must start here
        // rather than in `$HOME` (see `spawn_in`).
        let cwd = std::env::current_dir().ok();
        Self::spawn_in(rows, cols, &shell, cwd.as_deref())
    }

    /// The spawn seam proper (DC-025): spawn `shell` as an interactive login
    /// shell inside a PTY of the given size, starting in `cwd`, and start the
    /// reader thread.
    ///
    /// `cwd` is explicit because `portable-pty`'s `CommandBuilder` falls back
    /// to `$HOME` for the child's working directory when none is set
    /// (`CommandBuilder::as_command`). Leaving it unset made the embedded shell
    /// always open in the user's home directory instead of the directory
    /// Basher was launched from (task 064).
    fn spawn_in(
        rows: u16,
        cols: u16,
        shell: &str,
        cwd: Option<&std::path::Path>,
    ) -> Result<Self, AppError> {
        let pty_system = portable_pty::native_pty_system();
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = pty_system
            .openpty(size)
            .map_err(|err| AppError::Pty(err.to_string()))?;

        let mut cmd = CommandBuilder::new(shell);
        cmd.args(["-i", "-l"]);
        // Start in the directory Basher was launched from. Without this
        // portable-pty defaults the child to `$HOME`.
        if let Some(cwd) = cwd {
            cmd.cwd(cwd);
        }
        // portable-pty clears the child's environment before applying the
        // explicitly set variables, so we re-add the full parent environment:
        // without HOME/PATH/USER the login shell is crippled (no `cd ~`, no
        // user tools, no locale).
        for (key, value) in std::env::vars() {
            cmd.env(&key, value);
        }
        // Advertise a modern terminal so bash and apps emit full color / xterm
        // sequences that our alacritty state machine understands. Set after
        // the env passthrough so it always wins over the parent's TERM.
        cmd.env("TERM", "xterm-256color");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| AppError::Spawn(format!("spawn_command failed: {err}")))?;

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| AppError::Spawn(format!("try_clone_reader failed: {err}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| AppError::Spawn(format!("take_writer failed: {err}")))?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let (exit_tx, exit_rx) = mpsc::channel::<()>();
        // The wake pipe: the reader thread pokes it on every chunk so the main
        // loop never waits out a poll timeout for shell output (task 063).
        let wake = Wake::new();
        spawn_reader_thread(reader, tx, exit_tx, wake.clone());

        Ok(Self {
            child,
            master: pair.master,
            writer: Arc::new(Mutex::new(writer)),
            receiver: rx,
            exit_rx,
            wake,
            last_write: Arc::new(Mutex::new(None)),
        })
    }

    /// Whether the shell has exited (the PTY reader reached EOF).
    ///
    /// Uses a dedicated one-shot signal channel so liveness checks never touch
    /// the output channel — receiving from `receiver` consumes the chunk, and
    /// probing it from anywhere but the drain loop would silently eat shell
    /// output (the root cause of the "missing prompt / missing MOTD" bug).
    #[must_use]
    pub fn exited(&self) -> bool {
        use std::sync::mpsc::TryRecvError;
        match self.exit_rx.try_recv() {
            // Sentinel received, or the reader thread has dropped its sender:
            // either way the shell is gone. Both states are stable.
            Ok(()) | Err(TryRecvError::Disconnected) => true,
            // Reader still alive and no sentinel yet: normal idle state.
            Err(TryRecvError::Empty) => false,
        }
    }

    /// A cloneable handle for writing keystrokes into the PTY.
    #[must_use]
    pub fn writer(&self) -> PtyWriter {
        PtyWriter {
            inner: Arc::clone(&self.writer),
            last_write: Arc::clone(&self.last_write),
        }
    }

    /// The wake pipe the reader thread pokes on output (task 063). The main
    /// loop polls its read end alongside the tty.
    #[must_use]
    pub fn wake(&self) -> &Wake {
        &self.wake
    }

    /// Take the timestamp of the last PTY write, if any (task 063). Called on
    /// the first drained chunk to log the keystroke→echo latency.
    #[must_use]
    pub fn take_write_at(&self) -> Option<Instant> {
        self.last_write.lock().ok().and_then(|mut at| at.take())
    }

    /// Resize the PTY (sends SIGWINCH to the shell).
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), AppError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| AppError::Resize(err.to_string()))
    }

    /// The shell process's current working directory, if retrievable.
    ///
    /// On Linux it is read from the kernel via `/proc/<pid>/cwd`; on macOS
    /// the direct analogue is `proc_pidinfo(PROC_PIDVNODEPATHINFO)`. Both
    /// also work after the shell (or a foreground program) has `cd`-ed,
    /// which beats tracking OSC 7 sequences that many programs never emit.
    /// Returns `None` when the process id is unavailable, the shell has
    /// exited, or the platform cannot answer.
    #[must_use]
    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = self.child.process_id()?;
        cwd_of(pid)
    }

    /// Kill the shell child process.
    pub fn kill(&mut self) -> Result<(), AppError> {
        self.child
            .kill()
            .map_err(|err| AppError::Spawn(format!("failed to kill PTY child: {err}")))
    }

    /// Whether the shell — not a foreground job — is the terminal's foreground
    /// process group, i.e. the shell's readline owns typed input.
    ///
    /// This is the "is a command running?" signal the intent router needs
    /// (task 098): while a foreground program (`scp`, `ssh`, `sudo`, `passwd`,
    /// a REPL, `cat` …) holds the terminal, a typed line is *that program's*
    /// input, never a shell line, and mirroring + routing it would hand a
    /// password prompt's answer to the assistant. The check is the tty's
    /// foreground process group (`tcgetpgrp`, via portable-pty's
    /// `process_group_leader`) compared with the shell's pid: an interactive
    /// shell is a session leader, so its pgid is its pid, and job control
    /// makes every job its own foreground group.
    ///
    /// Returns `true` when the platform cannot answer, so the pre-existing
    /// behaviour is preserved rather than silently disabling the router.
    #[must_use]
    #[cfg(unix)]
    pub fn shell_owns_foreground(&self) -> bool {
        let Some(shell) = self.child.process_id() else {
            return true;
        };
        match self.master.process_group_leader() {
            Some(pgid) => i64::from(pgid) == i64::from(shell),
            None => true,
        }
    }

    /// Non-unix (`ConPTY`, DC-025 tier 3, not started): the foreground-group
    /// signal is unavailable, so assume the shell owns input.
    #[must_use]
    #[cfg(not(unix))]
    pub fn shell_owns_foreground(&self) -> bool {
        true
    }
}

/// Resolve a process's current working directory from the kernel.
///
/// This is the single cwd seam (DC-025): `/proc` is Linux-only, macOS has no
/// procfs, and anything else degrades to "unknown" rather than inventing path
/// conventions.
#[cfg(target_os = "linux")]
fn cwd_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// Resolve a process's current working directory from the kernel via
/// `libproc` (the macOS analogue of `/proc/<pid>/cwd`).
#[cfg(target_os = "macos")]
fn cwd_of(pid: u32) -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is a writable, correctly-sized `proc_vnodepathinfo`.
    let written = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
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
    // `vip_path` is `[[c_char; 32]; 32]` (MAXPATHLEN bytes, contiguous); read
    // it as one NUL-terminated byte buffer.
    let raw = info.pvi_cdir.vip_path.as_ptr().cast::<u8>();
    // SAFETY: the array is 32 * 32 = 1024 bytes.
    let bytes = unsafe { std::slice::from_raw_parts(raw, 1024) };
    let end = bytes.iter().position(|&b| b == 0)?;
    let bytes = &bytes[..end];
    if bytes.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(bytes)))
}

/// Platforms without a kernel cwd query (Windows is not supported yet).
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cwd_of(_pid: u32) -> Option<PathBuf> {
    None
}

/// Start a background thread that reads the PTY master until EOF, forwards
/// each chunk to `tx` (poking `wake` so the main loop returns from its wait
/// immediately), and sends a one-shot sentinel on `exit_tx` when it finishes.
fn spawn_reader_thread(
    mut reader: Box<dyn Read + Send>,
    tx: Sender<Vec<u8>>,
    exit_tx: Sender<()>,
    wake: Wake,
) {
    let result = std::thread::Builder::new()
        .name("pty-reader".to_owned())
        .spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                        // Wake the main loop now that a chunk is queued.
                        wake.signal();
                    }
                    Err(_) => break,
                }
            }
            // Signal shell exit out-of-band so the app never has to probe the
            // output channel for liveness.
            let _ = exit_tx.send(());
        });
    // A failed thread spawn is non-fatal: the channel simply stays empty and the
    // app degrades to a static screen rather than panicking.
    if result.is_err() {
        eprintln!("warning: failed to spawn the PTY reader thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Regression test for the "missing prompt / missing MOTD lines" bug:
    /// liveness checks used to `try_recv` the *output* channel, which consumed
    /// the first chunk of every burst. The exit check must be side-effect-free
    /// with respect to shell output.
    #[test]
    fn exit_check_does_not_eat_output() {
        let pty = Pty::spawn(24, 80).expect("spawn PTY in test");

        // While the shell is alive, repeated exit checks must keep reporting
        // false and must not drain the output channel.
        for _ in 0..50 {
            assert!(!pty.exited());
        }

        // An interactive login shell prints its prompt (and MOTD) on a fresh
        // PTY; wait briefly for the reader thread to deliver it.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected = 0usize;
        while collected == 0 && Instant::now() < deadline {
            if let Ok(chunk) = pty.receiver.try_recv() {
                collected += chunk.len();
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(collected > 0, "expected shell output, got none");
    }

    /// `cwd()` resolves the live shell's working directory through the kernel
    /// (`/proc` on Linux, `libproc` on macOS), and it *tracks* the shell:
    /// after a `cd` the resolution follows.
    #[test]
    fn cwd_resolves_and_tracks_the_shell_directory() {
        let pty = Pty::spawn(24, 80).expect("spawn PTY in test");
        // The freshly spawned login shell reports *a* directory. (Some login
        // profiles cd to `$HOME`; the exact path doesn't matter, resolution
        // does.) It appears as soon as the child process exists.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut first = None;
        while first.is_none() && Instant::now() < deadline {
            first = pty.cwd();
            thread::sleep(Duration::from_millis(20));
        }
        let first = first.expect("cwd resolves");
        assert!(
            first.as_path().is_dir(),
            "cwd {first:?} must be a directory"
        );

        // The resolution tracks the live shell: after `cd /tmp`, the kernel
        // follows (this is what the cwd-sync fix relies on). The kernel
        // reports the *physical* path, so on macOS `/tmp` resolves to
        // `/private/tmp`.
        let expected = std::fs::canonicalize("/tmp").expect("canonical /tmp");
        pty.writer().write(b"cd /tmp\n").expect("write `cd /tmp`");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pty.cwd().as_deref() != Some(expected.as_path()) {
            assert!(Instant::now() < deadline, "cwd did not track `cd /tmp`");
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Task 064: the shell must start in the directory it is given, not in
    /// `$HOME`. `portable-pty`'s `CommandBuilder` defaults the child's cwd to
    /// the home directory when none is set, so `spawn` pins it explicitly.
    #[cfg(unix)]
    #[test]
    fn the_shell_starts_in_the_directory_it_is_given() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("basher-pty-cwd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        // A profile-free shell, so no login rc can `cd` away from the set cwd
        // (that would make the assertion depend on the host's dotfiles).
        let wrapper = dir.join("clean.sh");
        std::fs::write(
            &wrapper,
            "#!/bin/bash\nexec /bin/bash --noprofile --norc -i\n",
        )
        .expect("write wrapper");
        let mut perms = std::fs::metadata(&wrapper)
            .expect("stat wrapper")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&wrapper, perms).expect("chmod wrapper");

        let pty = Pty::spawn_in(24, 80, wrapper.to_str().expect("utf8 path"), Some(&dir))
            .expect("spawn PTY in test");

        // The kernel reports the physical path (`/private/var/...` on macOS
        // for a temp dir), so compare against the resolved directory.
        let expected = std::fs::canonicalize(&dir).expect("canonical temp dir");
        // The shell may take a moment to settle; poll briefly.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = pty.cwd();
        while seen.as_deref() != Some(expected.as_path()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
            seen = pty.cwd();
        }
        assert_eq!(
            seen.as_deref(),
            Some(expected.as_path()),
            "the shell must start in the given directory, not $HOME"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Task 098: the router's "is a command running?" signal. At a fresh
    /// prompt the shell owns the tty's foreground process group; while a
    /// foreground job runs it does not; when the job ends the shell owns it
    /// again. This is what keeps a password typed at `scp`'s prompt out of
    /// the intent router.
    #[cfg(unix)]
    #[test]
    fn shell_owns_foreground_tracks_a_running_job() {
        let pty = Pty::spawn(24, 80).expect("spawn PTY in test");
        let writer = pty.writer();

        // Wait for the shell to settle as the foreground group.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pty.shell_owns_foreground() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(pty.shell_owns_foreground(), "the shell owns a fresh prompt");

        // A foreground job takes the terminal: `sleep` is its own process
        // group, made foreground by the shell's job control, so the shell no
        // longer owns typed input.
        writer.write(b"sleep 5\n").expect("run sleep");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pty.shell_owns_foreground() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !pty.shell_owns_foreground(),
            "a foreground job must own the terminal while it runs"
        );

        // Ctrl+C ends it and the shell takes the foreground group back.
        writer.write(&[0x03]).expect("send Ctrl+C");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pty.shell_owns_foreground() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            pty.shell_owns_foreground(),
            "the shell owns the terminal again after the job ends"
        );
    }

    /// DC-098: the resolution order is `$SHELL` → the account's login shell →
    /// the platform default, and only a *usable* value wins at each step.
    #[test]
    fn the_shell_resolution_order_is_env_then_account_then_platform() {
        assert_eq!(
            resolve_shell(Some("/bin/zsh"), Some("/bin/bash".to_owned())),
            "/bin/zsh",
            "$SHELL wins over the account entry"
        );
        assert_eq!(
            resolve_shell(Some("  "), Some("/bin/zsh".to_owned())),
            "/bin/zsh",
            "a blank $SHELL falls through"
        );
        assert_eq!(
            resolve_shell(Some("/definitely/not/a/shell"), Some("/bin/zsh".to_owned())),
            "/bin/zsh",
            "a stale path falls through instead of failing the spawn"
        );
        assert_eq!(
            resolve_shell(None, Some("/bin/bash".to_owned())),
            "/bin/bash",
            "the account entry beats the platform default"
        );
        assert_eq!(
            resolve_shell(Some("zsh"), None),
            "zsh",
            "a bare name is a PATH lookup and is honourable"
        );
        assert_eq!(resolve_shell(None, None), DEFAULT_SHELL);
    }

    /// The account lookup must never panic, and an answer it does give is a
    /// non-empty path. (The absence of an entry is host state — a sandbox may
    /// have none — not a contract of the seam.)
    #[cfg(unix)]
    #[test]
    fn the_account_login_shell_is_readable() {
        if let Some(shell) = account_shell() {
            assert!(!shell.is_empty(), "{shell:?}");
        }
    }

    /// `shell()` is the spawn's input, so it must always be non-empty.
    #[test]
    fn the_resolved_shell_is_never_empty() {
        assert!(!shell().is_empty());
    }
}
