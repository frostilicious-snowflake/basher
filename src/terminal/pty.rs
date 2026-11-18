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
use crate::terminal::shell_integration::Osc7Scanner;
use crate::terminal::wake::Wake;

/// The platform's fallback shell, used when neither `$SHELL` nor the account's
/// login shell names a usable one (DC-098).
///
/// Linux keeps `/bin/bash` (tier 1), macOS gets `/bin/zsh` — the system login
/// shell since 10.15 and the shell `shell_defs` already parses — and other
/// Unixes get the POSIX `/bin/sh`. Windows has no entry here: its fallback is
/// the PowerShell-first profile [`shell_profile`] resolves (DC-025, task 062).
#[cfg(target_os = "linux")]
const DEFAULT_SHELL: &str = "/bin/bash";
#[cfg(target_os = "macos")]
const DEFAULT_SHELL: &str = "/bin/zsh";
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
const DEFAULT_SHELL: &str = "/bin/sh";

/// The user's shell, resolved once and shared by the PTY spawn and the rc-file
/// router (`input::shell_defs`), so the shell that runs and the shell whose
/// aliases are parsed cannot disagree (DC-098).
///
/// Unix order: `$SHELL` when it is usable, then the account's login shell from
/// the password database (`getpwuid_r`), then [`DEFAULT_SHELL`]. `$SHELL` wins
/// because a user who sets it means it; the account entry is the authoritative
/// login shell when the environment is bare (a launcher, `env -i`, a daemon),
/// which is the macOS case that used to hand zsh users a bash 3.2.
#[cfg(unix)]
#[must_use]
pub fn shell() -> String {
    let from_env = std::env::var("SHELL").ok();
    resolve_shell(from_env.as_deref(), account_shell())
}

/// Windows resolves its shell through the PowerShell-first profile
/// ([`shell_profile`], DC-025/task 062) — the profile *is* the resolver there,
/// so the spawn and the rc-file router still read one answer (DC-098).
#[cfg(not(unix))]
#[must_use]
pub fn shell() -> String {
    shell_profile().program.to_string_lossy().into_owned()
}

/// The pure resolution rule behind the unix [`shell`], unit-tested without
/// touching the process environment.
#[cfg(unix)]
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
#[cfg(unix)]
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

/// Whether the reader thread answers ConPTY's cursor-position query
/// (`ESC[6n`) with a Cursor Position Report.
///
/// ConPTY forwards the child's DSR to its client — the terminal — and holds the
/// child until the client answers. Measured on this machine: Windows PowerShell
/// 5.1, PowerShell 7 and `cmd.exe` all send `ESC[6n` as their very first output
/// and nothing else (no prompt, no echo) arrives until it is answered; Basher
/// *is* the terminal for the inner PTY, so it must answer (task 062).
///
/// Unix shells never ask, and unix behaviour must stay byte-identical, so this
/// is a compile-time constant rather than a runtime flag: the `false` branch is
/// dead code on unix.
#[cfg(windows)]
const ANSWER_CONPTY_DSR: bool = true;
#[cfg(not(windows))]
const ANSWER_CONPTY_DSR: bool = false;

/// The Cursor Position Report written back for an `ESC[6n` query.
///
/// The child's console buffer is still empty when it asks (this is a startup
/// handshake), so the home position — 1-based, like every CPR — is the truthful
/// answer. A later query would get the same reply: Basher does not track the
/// child's cursor separately from its own grid.
const DSR_REPLY: &[u8] = b"\x1b[1;1R";

/// Detect an `ESC [ 6 n` cursor-position request in the PTY byte stream,
/// across chunk boundaries. It only inspects bytes; the chunk itself is still
/// forwarded untouched.
#[derive(Default)]
struct DsrDetector {
    /// The previous chunk's trailing bytes: the pattern can straddle the seam.
    carry: Vec<u8>,
}

impl DsrDetector {
    /// The reply to write when `chunk` completes a cursor-position request.
    fn detect(&mut self, chunk: &[u8]) -> Option<&'static [u8]> {
        const PATTERN: &[u8] = b"\x1b[6n";
        let mut found = chunk.windows(PATTERN.len()).any(|window| window == PATTERN);
        if !found && !self.carry.is_empty() {
            let mut seam = self.carry.clone();
            seam.extend_from_slice(&chunk[..chunk.len().min(PATTERN.len() - 1)]);
            found = seam.windows(PATTERN.len()).any(|window| window == PATTERN);
        }
        self.carry.clear();
        self.carry
            .extend_from_slice(&chunk[chunk.len().saturating_sub(PATTERN.len() - 1)..]);
        found.then_some(DSR_REPLY)
    }
}

/// A shell spawn profile (DC-025 seam): the program to run plus its arguments.
///
/// On unix this is always `$SHELL -i -l`; on Windows [`shell_profile`] resolves
/// the PowerShell-first order (PowerShell 7 → Windows PowerShell 5.1 → cmd).
/// The `osc7` flag only exists off unix, where the kernel cwd query does not: a
/// shell that speaks OSC 7 is handed the injected prompt wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellProfile {
    program: PathBuf,
    args: Vec<String>,
    /// `true` for PowerShell — it is handed the OSC 7 prompt wrapper through
    /// `BASHER_SHELL_INTEGRATION`; `false` for `cmd.exe`, which speaks no
    /// OSC 7 and therefore leaves `cwd()` at `None` (documented in DC-025).
    #[cfg(not(unix))]
    osc7: bool,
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
    /// The shell's most recent self-reported working directory (OSC 7, task
    /// 062), filled by the reader thread from the injected prompt wrapper.
    ///
    /// It is the *only* cwd source on Windows ([`Pty::cwd`] returns it there);
    /// unix prefers the kernel query and never consults it.
    osc_cwd: Arc<Mutex<Option<PathBuf>>>,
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
    /// Spawn the user's shell ([`shell`]) as an interactive shell inside a PTY
    /// of the given size, and start the reader thread.
    ///
    /// On unix that is `$SHELL` → the account's login shell → the platform
    /// default, always with `-i -l` (DC-098); on Windows it is the
    /// PowerShell-first profile [`shell_profile`] resolves (DC-025, task 062).
    pub fn spawn(rows: u16, cols: u16) -> Result<Self, AppError> {
        // The directory Basher was launched from; the shell must start here
        // rather than in `$HOME` (see `spawn_in`).
        let cwd = std::env::current_dir().ok();
        #[cfg(unix)]
        {
            Self::spawn_in(rows, cols, &shell(), cwd.as_deref())
        }
        #[cfg(not(unix))]
        {
            Self::spawn_profile(rows, cols, &shell_profile(), cwd.as_deref())
        }
    }

    /// The unix spawn seam entry (DC-025): spawn `shell` as an interactive
    /// login shell (`-i -l`) inside a PTY of the given size, starting in `cwd`.
    ///
    /// The body itself lives in [`Self::spawn_profile`], shared with the
    /// Windows profile; this constructor is what keeps the unix profile fixed
    /// at `$SHELL -i -l`.
    ///
    /// `cwd` is explicit because `portable-pty`'s `CommandBuilder` falls back
    /// to `$HOME` for the child's working directory when none is set
    /// (`CommandBuilder::as_command`). Leaving it unset made the embedded shell
    /// always open in the user's home directory instead of the directory
    /// Basher was launched from (task 064).
    #[cfg(unix)]
    fn spawn_in(
        rows: u16,
        cols: u16,
        shell: &str,
        cwd: Option<&std::path::Path>,
    ) -> Result<Self, AppError> {
        let profile = ShellProfile {
            program: PathBuf::from(shell),
            args: vec!["-i".to_owned(), "-l".to_owned()],
        };
        Self::spawn_profile(rows, cols, &profile, cwd)
    }

    /// The spawn body proper: open the PTY, configure the child (program, args,
    /// cwd, environment, `TERM`, the OSC 7 integration environment), start the
    /// reader thread, and return the handles.
    fn spawn_profile(
        rows: u16,
        cols: u16,
        profile: &ShellProfile,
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

        let mut cmd = CommandBuilder::new(&profile.program);
        cmd.args(&profile.args);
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
        // Hand PowerShell the OSC 7 prompt wrapper (task 062). The script's
        // path travels in the environment so the `-Command` argument stays
        // quote-free (`& $env:BASHER_SHELL_INTEGRATION`). Best-effort: without
        // it the shell simply never reports its cwd.
        #[cfg(not(unix))]
        if profile.osc7 {
            if let Some(script) = write_integration_script() {
                cmd.env("BASHER_SHELL_INTEGRATION", script);
            }
        }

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
        let writer: Arc<Mutex<dyn Write + Send>> = Arc::new(Mutex::new(writer));

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let (exit_tx, exit_rx) = mpsc::channel::<()>();
        // The wake pipe: the reader thread pokes it on every chunk so the main
        // loop never waits out a poll timeout for shell output (task 063).
        let wake = Wake::new();
        let osc_cwd: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
        spawn_reader_thread(
            reader,
            tx,
            exit_tx,
            wake.clone(),
            Arc::clone(&osc_cwd),
            Arc::clone(&writer),
        );

        Ok(Self {
            child,
            master: pair.master,
            writer,
            receiver: rx,
            exit_rx,
            wake,
            last_write: Arc::new(Mutex::new(None)),
            osc_cwd,
        })
    }

    /// Whether the shell has exited.
    ///
    /// Uses a dedicated one-shot signal channel so liveness checks never touch
    /// the output channel — receiving from `receiver` consumes the chunk, and
    /// probing it from anywhere but the drain loop would silently eat shell
    /// output (the root cause of the "missing prompt / missing MOTD" bug).
    ///
    /// On unix the channel *is* the signal: the reader thread reaches EOF when
    /// the shell's pty master closes. ConPTY is different — the output pipe
    /// stays open while the client holds the pseudoconsole (measured: typing
    /// `exit` ends the child but the reader never sees EOF) — so on Windows the
    /// child process itself is asked (task 062).
    #[must_use]
    pub fn exited(&self) -> bool {
        use std::sync::mpsc::TryRecvError;
        match self.exit_rx.try_recv() {
            // Sentinel received, or the reader thread has dropped its sender:
            // either way the shell is gone. Both states are stable.
            Ok(()) | Err(TryRecvError::Disconnected) => return true,
            // Reader still alive and no sentinel yet: normal idle state.
            Err(TryRecvError::Empty) => {}
        }
        #[cfg(windows)]
        if let Some(pid) = self.child.process_id() {
            return !process_alive(pid);
        }
        false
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
    ///
    /// Windows has neither query, so the shell *reports* its directory instead
    /// (the OSC 7 prompt wrapper injected at spawn, task 062) and this returns
    /// the most recent report; a shell that speaks no OSC 7 (`cmd.exe`) yields
    /// `None`, which every call site already tolerates. Returns `None` when the
    /// process id is unavailable, the shell has exited, or the platform cannot
    /// answer — never a panic, never a guess.
    #[must_use]
    pub fn cwd(&self) -> Option<PathBuf> {
        #[cfg(unix)]
        {
            // The kernel query is authoritative on unix, so the OSC 7 report
            // is deliberately not consulted: the path returned here is exactly
            // what it was before task 062. The cell is still read so the shared
            // struct field is not dead code on the platform that ignores it.
            let _ = self.osc_reported_cwd();
            let pid = self.child.process_id()?;
            cwd_of(pid)
        }
        #[cfg(not(unix))]
        {
            self.osc_reported_cwd()
        }
    }

    /// The shell's most recent OSC 7 self-report (task 062), if any.
    ///
    /// Written by the reader thread from the injected prompt wrapper's
    /// `ESC ] 7 ; … BEL` output. It is the only cwd source on Windows.
    #[must_use]
    fn osc_reported_cwd(&self) -> Option<PathBuf> {
        self.osc_cwd.lock().ok().and_then(|cell| cell.clone())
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
/// This is the unix half of the cwd seam (DC-025): `/proc` on Linux, `libproc`
/// on macOS. Unices with neither query answer `None`, and Windows answers from
/// the shell's own OSC 7 report instead — see [`Pty::cwd`].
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

/// Unix platforms without a kernel cwd query (no `/proc`, no `libproc`).
///
/// Gated to unix so it can never be compiled — or warn as unused — on Windows,
/// where [`Pty::cwd`] answers from the shell's OSC 7 report instead.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn cwd_of(_pid: u32) -> Option<PathBuf> {
    None
}

/// Resolve the Windows shell profile (DC-025 seam, task 062), PowerShell-first.
///
/// The order, and why:
///
/// 1. **`pwsh.exe`** (PowerShell 7) anywhere on `PATH` — the preferred shell.
/// 2. **Windows PowerShell 5.1** at
///    `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`, which is
///    present on every supported Windows.
/// 3. **`%COMSPEC%`** (cmd) — always present, no OSC 7 integration, so
///    `cwd()` stays `None` there.
///
/// The probes are injected ([`ShellEnv`]) so the decision is unit-testable
/// without a real spawn (requirement 2).
#[cfg(not(unix))]
fn shell_profile() -> ShellProfile {
    shell_profile_probed(&SystemShellEnv)
}

/// The pure decision behind [`shell_profile`].
#[cfg(not(unix))]
fn shell_profile_probed(env: &dyn ShellEnv) -> ShellProfile {
    let powershell = |program: PathBuf| ShellProfile {
        program,
        args: powershell_args(),
        osc7: true,
    };
    // 1. PowerShell 7 on PATH.
    if let Some(pwsh) = find_on_path(env, "pwsh.exe") {
        return powershell(pwsh);
    }
    // 2. Windows PowerShell 5.1.
    if let Some(root) = env.var("SystemRoot") {
        let program = std::path::Path::new(&root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if env.exists(&program) {
            return powershell(program);
        }
    }
    // 3. cmd.exe: always present, no integration.
    ShellProfile {
        program: PathBuf::from(env.var("COMSPEC").unwrap_or_else(|| "cmd.exe".to_owned())),
        args: Vec::new(),
        osc7: false,
    }
}

/// The arguments for an interactive PowerShell with the OSC 7 wrapper loaded.
///
/// `-Command & $env:BASHER_SHELL_INTEGRATION` is deliberately quote-free and
/// path-free: `portable-pty` quotes args for `CreateProcess` and PowerShell
/// re-parses them, so the script's path must travel in the environment. The
/// `-ExecutionPolicy Bypass` is process-scoped (never a machine setting) and
/// lets the injected script run under `AllSigned`/`Restricted` policies too.
#[cfg(not(unix))]
fn powershell_args() -> Vec<String> {
    [
        "-NoLogo",
        "-NoExit",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        "& $env:BASHER_SHELL_INTEGRATION",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect()
}

/// A directory on `PATH` that contains `exe`, if any.
#[cfg(not(unix))]
fn find_on_path(env: &dyn ShellEnv, exe: &str) -> Option<PathBuf> {
    let path = env.var("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(exe))
        .find(|candidate| env.exists(candidate))
}

/// Write the PowerShell OSC 7 prompt wrapper to the state dir and return its
/// path for `BASHER_SHELL_INTEGRATION`.
///
/// Best-effort: `None` when there is no state dir or the write fails, in which
/// case the shell simply never reports its cwd (the documented `cmd`-like
/// degradation, never an error). Rewritten on every launch so an upgrade
/// replaces an older script.
#[cfg(not(unix))]
fn write_integration_script() -> Option<PathBuf> {
    let dir = crate::config::state_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("shell-integration.ps1");
    std::fs::write(
        &path,
        crate::terminal::shell_integration::PS_INTEGRATION_SCRIPT,
    )
    .ok()?;
    Some(path)
}

/// The environment probes [`shell_profile`] consults.
///
/// Injected so the decision is unit-testable without touching the real machine
/// (requirement 2): a test supplies a fake `PATH`/`SystemRoot`/`COMSPEC` and a
/// fake file set, and asserts which branch wins.
#[cfg(not(unix))]
trait ShellEnv {
    /// The value of an environment variable, if set and non-empty.
    fn var(&self, name: &str) -> Option<String>;
    /// Whether `path` names an existing file.
    fn exists(&self, path: &std::path::Path) -> bool;
}

/// The production probes: the real process environment and filesystem.
#[cfg(not(unix))]
struct SystemShellEnv;

#[cfg(not(unix))]
impl ShellEnv for SystemShellEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|value| !value.is_empty())
    }

    fn exists(&self, path: &std::path::Path) -> bool {
        path.is_file()
    }
}

/// Whether `pid` names a live process (Windows).
///
/// `WaitForSingleObject` on a `SYNCHRONIZE` handle is the cheap, exact "has
/// this process terminated?" probe: the handle is signalled precisely when the
/// process exits. A process we spawned is always openable; if it cannot be
/// opened, it is gone.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    // SAFETY: opening a handle to a pid with the least privilege that can be
    // waited on; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` is a valid process handle and the timeout is a poll.
    let signalled = unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0;
    // SAFETY: `handle` was opened above and is not used afterwards.
    unsafe {
        CloseHandle(handle);
    }
    !signalled
}

/// Start a background thread that reads the PTY master until EOF, forwards
/// each chunk to `tx` (poking `wake` so the main loop returns from its wait
/// immediately), and sends a one-shot sentinel on `exit_tx` when it finishes.
///
/// Every chunk also feeds the OSC 7 scanner (task 062), which records the
/// shell's self-reported working directory in `osc_cwd` for [`Pty::cwd`] to
/// answer with on Windows, and — on Windows — answers ConPTY's startup
/// cursor-position query through `write_half`. Both only *inspect* the bytes;
/// the chunk forwarded to the app is untouched.
fn spawn_reader_thread(
    mut reader: Box<dyn Read + Send>,
    tx: Sender<Vec<u8>>,
    exit_tx: Sender<()>,
    wake: Wake,
    osc_cwd: Arc<Mutex<Option<PathBuf>>>,
    write_half: Arc<Mutex<dyn Write + Send>>,
) {
    let result = std::thread::Builder::new()
        .name("pty-reader".to_owned())
        .spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            let mut scanner = Osc7Scanner::new();
            let mut dsr = DsrDetector::default();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        if let Some(cwd) = scanner.feed(chunk) {
                            if let Ok(mut cell) = osc_cwd.lock() {
                                *cell = Some(cwd);
                            }
                        }
                        // Answer ConPTY's cursor-position query so the shell is
                        // not held waiting for its terminal (Windows; a
                        // compile-time no-op elsewhere).
                        if ANSWER_CONPTY_DSR {
                            if let Some(reply) = dsr.detect(chunk) {
                                if let Ok(mut out) = write_half.lock() {
                                    let _ = out.write_all(reply);
                                    let _ = out.flush();
                                }
                            }
                        }
                        if tx.send(chunk.to_vec()).is_err() {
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
    ///
    /// bash/zsh only: the shell is `$SHELL`. PowerShell's equivalent is
    /// [`exit_check_does_not_eat_output_powershell`] (task 062).
    #[cfg(unix)]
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
    ///
    /// bash/zsh only: the shell is `$SHELL` and `/tmp` is a POSIX path.
    /// PowerShell's OSC 7 equivalent is
    /// [`cwd_tracks_set_location_in_powershell`] (task 062).
    #[cfg(unix)]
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

    /// Task 062: the Windows equivalent of [`exit_check_does_not_eat_output`].
    /// PowerShell in ConPTY prints its prompt (here: the OSC 7 report plus the
    /// prompt text) and `exit` ends the shell, and the liveness check stays
    /// side-effect-free with respect to that output.
    #[cfg(not(unix))]
    #[test]
    fn exit_check_does_not_eat_output_powershell() {
        let pty = Pty::spawn(24, 80).expect("spawn PowerShell in test");

        // While the shell is alive, repeated exit checks must keep reporting
        // false and must not drain the output channel.
        for _ in 0..50 {
            assert!(!pty.exited());
        }

        // A fresh ConPTY PowerShell prints its prompt; PowerShell can be slow
        // to start, so allow generously and poll.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut collected = 0usize;
        while collected == 0 && Instant::now() < deadline {
            if let Ok(chunk) = pty.receiver.try_recv() {
                collected += chunk.len();
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(collected > 0, "expected PowerShell prompt output, got none");

        // `exit` ends the shell. The output that preceded it must already have
        // been delivered (the liveness check is side-effect-free).
        pty.writer().write(b"exit\r").expect("write `exit`");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !pty.exited() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(pty.exited(), "PowerShell did not exit on `exit`");
    }

    /// Task 062: the Windows equivalent of
    /// [`cwd_resolves_and_tracks_the_shell_directory`]. PowerShell reports its
    /// directory over OSC 7 (the injected prompt wrapper), and `Set-Location`
    /// updates the report — this is the whole live-cwd path on Windows.
    #[cfg(not(unix))]
    #[test]
    fn cwd_tracks_set_location_in_powershell() {
        let pty = Pty::spawn(24, 80).expect("spawn PowerShell in test");

        // The first prompt reports the directory Basher was launched from.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut first = None;
        while first.is_none() && Instant::now() < deadline {
            first = pty.cwd();
            thread::sleep(Duration::from_millis(20));
        }
        let first = first.expect("cwd resolves from the OSC 7 report");
        assert!(
            first.as_path().is_dir(),
            "cwd {first:?} must be a directory"
        );

        // After `Set-Location`, the report follows. Compare canonically so a
        // drive-letter case difference is not a failure.
        let dir = std::env::temp_dir().join(format!("basher-pty-osc7-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let expected = std::fs::canonicalize(&dir).expect("canonical temp dir");
        pty.writer()
            .write(format!("Set-Location '{}'\r", dir.display()).as_bytes())
            .expect("write `Set-Location`");

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(seen) = pty.cwd() {
                if std::fs::canonicalize(&seen).ok().as_deref() == Some(expected.as_path()) {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "cwd did not track `Set-Location`"
            );
            thread::sleep(Duration::from_millis(50));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Task 062, requirement 2: the PowerShell-first decision, with injected
    /// probes and no real spawn.
    #[cfg(not(unix))]
    mod shell_profile_tests {
        use super::super::*;

        /// A fake environment: a fixed variable table and a fixed file set.
        struct FakeEnv {
            vars: Vec<(&'static str, String)>,
            files: Vec<PathBuf>,
        }

        impl FakeEnv {
            fn new(vars: &[(&'static str, &str)], files: &[&str]) -> Self {
                Self {
                    vars: vars.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
                    files: files.iter().map(PathBuf::from).collect(),
                }
            }
        }

        impl ShellEnv for FakeEnv {
            fn var(&self, name: &str) -> Option<String> {
                self.vars
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.clone())
            }

            fn exists(&self, path: &std::path::Path) -> bool {
                self.files.iter().any(|file| file == path)
            }
        }

        /// PowerShell 7 anywhere on `PATH` wins, and gets the OSC 7 args.
        #[test]
        fn pwsh_on_path_wins() {
            let env = FakeEnv::new(
                &[
                    ("PATH", r"C:\Windows;C:\Program Files\PowerShell\7"),
                    ("SystemRoot", r"C:\Windows"),
                    ("COMSPEC", r"C:\WINDOWS\system32\cmd.exe"),
                ],
                &[
                    r"C:\Program Files\PowerShell\7\pwsh.exe",
                    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                ],
            );
            let profile = shell_profile_probed(&env);
            assert_eq!(
                profile.program,
                PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe")
            );
            assert_eq!(profile.args, powershell_args());
            assert!(profile.osc7, "PowerShell speaks OSC 7");
        }

        /// Without `pwsh`, Windows PowerShell 5.1 (always present) is used.
        #[test]
        fn windows_powershell_51_is_second() {
            let env = FakeEnv::new(
                &[
                    ("PATH", r"C:\Windows"),
                    ("SystemRoot", r"C:\Windows"),
                    ("COMSPEC", r"C:\WINDOWS\system32\cmd.exe"),
                ],
                &[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"],
            );
            let profile = shell_profile_probed(&env);
            assert_eq!(
                profile.program,
                PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            );
            assert_eq!(profile.args, powershell_args());
            assert!(profile.osc7);
        }

        /// With neither PowerShell, `%COMSPEC%` (cmd) is the fallback: no args,
        /// no OSC 7, so `cwd()` stays `None`.
        #[test]
        fn comspec_is_the_last_resort() {
            let env = FakeEnv::new(
                &[
                    ("PATH", r"C:\Windows"),
                    ("COMSPEC", r"C:\WINDOWS\system32\cmd.exe"),
                ],
                &[],
            );
            let profile = shell_profile_probed(&env);
            assert_eq!(
                profile.program,
                PathBuf::from(r"C:\WINDOWS\system32\cmd.exe")
            );
            assert!(profile.args.is_empty(), "cmd takes no arguments");
            assert!(!profile.osc7, "cmd speaks no OSC 7");
        }

        /// Even with no `COMSPEC` at all, the profile names `cmd.exe` rather
        /// than failing (Windows resolves it on `PATH`).
        #[test]
        fn missing_comspec_still_names_cmd() {
            let env = FakeEnv::new(&[], &[]);
            let profile = shell_profile_probed(&env);
            assert_eq!(profile.program, PathBuf::from("cmd.exe"));
            assert!(profile.args.is_empty());
            assert!(!profile.osc7);
        }
    }

    /// DC-098: the unix resolution order is `$SHELL` → the account's login
    /// shell → the platform default, and only a *usable* value wins at each
    /// step. (Windows resolves through the shell profile instead, which
    /// [`shell`] answers from — see the `not(unix)` arm.)
    #[cfg(unix)]
    #[test]
    fn the_shell_resolution_order_is_env_then_account_then_platform() {
        // `usable` deliberately requires an absolute path to *exist* (that is
        // what makes a stale `$SHELL` fall through instead of failing the
        // spawn), so a fixture must be a shell every unix has. `/bin/zsh` is
        // not one: macOS ships it as the default login shell, but a Debian
        // container does not — this test used to fail there, asserting that
        // zsh was installed rather than testing the resolution order.
        const PRESENT: &str = "/bin/sh";
        assert_eq!(
            resolve_shell(Some(PRESENT), Some("/bin/bash".to_owned())),
            PRESENT,
            "$SHELL wins over the account entry"
        );
        assert_eq!(
            resolve_shell(Some("  "), Some(PRESENT.to_owned())),
            PRESENT,
            "a blank $SHELL falls through"
        );
        assert_eq!(
            resolve_shell(Some("/definitely/not/a/shell"), Some(PRESENT.to_owned())),
            PRESENT,
            "a stale path falls through instead of failing the spawn"
        );
        // A bare name beats the platform default on every unix, including the
        // ones whose default is also `/bin/sh` (where an absolute fixture could
        // not tell the two apart).
        assert_eq!(
            resolve_shell(None, Some("sh".to_owned())),
            "sh",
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
