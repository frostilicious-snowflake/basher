//! The Open Terminal sidecar lifecycle (DC-014).
//!
//! Basher owns the full lifecycle of a local, bare-metal Open Terminal
//! service: a private `uv` install, a pinned `open-terminal` version run via
//! `uvx`, a dynamically allocated port on `127.0.0.1`, a random API key, a
//! health-check loop, a runtime state file, and teardown that leaves nothing
//! behind (`SIGTERM` on unix; on Windows a `uvx` launcher does not die with
//! the Python it started, so the whole process tree is walked and terminated).
//!
//! The manager takes explicit paths (`Sidecar::with_paths`) so unit tests
//! never touch the real home directory; `Sidecar::new` resolves the real
//! ones (mirroring the config module's `load`/`load_from` split).
//!
//! **A sidecar never outlives its Basher** (BR-027). The instance is spawned
//! in its own process group and a detached [`guard`] process reaps that group
//! the moment Basher is gone — even on a `SIGKILL` no teardown hook can catch.
//! Every started instance is also recorded in an orphan registry
//! (`sidecars.json`, beside the state file) so a later start can reap a
//! sidecar an older build or a hard kill left behind, and nothing else: an
//! entry is only ever signalled while it is provably ours (its command line
//! still carries the random API key we generated) and its owning Basher is
//! gone.

pub mod client;
pub mod disk;
pub mod fetch;
pub mod gpu;
pub mod guard;
pub mod llamacpp;
pub mod policy;
pub mod release;
pub mod searxng;
pub mod uv;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// The pinned Open Terminal version Basher runs (single source of truth).
pub const OPEN_TERMINAL_PIN: &str = "0.16.1";

/// How long `ensure_running` waits for a fresh instance to become healthy.
/// The first start may download `uv`, a Python runtime, and the pinned
/// package via `uvx`, so this is generous: onboarding installs run in a
/// background thread without timeout pressure, but an agent turn started
/// with a stale state file can still hit a fresh install.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(300);

/// Process-wide sidecar lifecycle lock.
///
/// `ensure_running` is called from at least two places that can overlap in
/// time: the wizard's background install thread (onboarding) and a later
/// agent turn's `ensure_running`. Without serialization, both could pass
/// the reuse probe (no healthy instance yet) and both spawn a fresh
/// instance — two `open-terminal` processes clobbering each other's state
/// file. The lock is held for the WHOLE `ensure_running` body: a waiter
/// blocks until the first caller finishes, then re-probes and reuses the
/// instance it started. Reuse probes take ~1 s, so the typical hold time
/// is short; a fresh-install hold (up to [`STARTUP_TIMEOUT`]) is
/// intentional — the waiter must not start a second instance in the
/// meantime.
static SIDECAR_LOCK: Mutex<()> = Mutex::new(());

/// Acquire the process-wide sidecar lock, recovering from poisoning (a
/// poisoned lock means a prior holder panicked; the state file is the
/// source of truth, so proceeding is safe).
fn sidecar_lock() -> MutexGuard<'static, ()> {
    match SIDECAR_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
/// Interval between health probes while waiting for a fresh instance.
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Per-probe budget for the startup health-check loop.
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Budget for the "is the saved instance still alive?" probe on relaunch.
const REUSE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// Number of random bytes in an API key (hex-encoded to 64 chars).
const API_KEY_BYTES: usize = 32;

/// The paths a sidecar manager works with.
#[derive(Debug, Clone)]
pub struct SidecarPaths {
    /// Basher-private `uv` installation directory.
    pub uv_dir: PathBuf,
    /// Runtime state file (`open-terminal.json`).
    pub state_file: PathBuf,
    /// Log file for the sidecar process's stdout/stderr.
    pub log_file: PathBuf,
}

impl SidecarPaths {
    /// The real paths: `uv` in the data dir, state in
    /// `~/.config/basher/open-terminal.json`, logs in the state dir
    /// (`~/Library/Application Support/basher` on macOS).
    #[must_use]
    pub fn default_dirs() -> Option<Self> {
        Some(Self {
            uv_dir: crate::config::data_dir()?.join("uv"),
            state_file: crate::config::config_dir()?.join("open-terminal.json"),
            log_file: crate::config::state_dir()?.join("open-terminal.log"),
        })
    }

    /// Explicit paths (used by tests with temp directories).
    #[cfg(test)]
    #[must_use]
    pub fn for_dirs(uv_dir: PathBuf, state_file: PathBuf, log_file: PathBuf) -> Self {
        Self {
            uv_dir,
            state_file,
            log_file,
        }
    }

    /// The orphan registry (BR-027): every sidecar Basher started, so a later
    /// start can reap one a hard kill or an older build left behind. It sits
    /// beside the state file so the two share a directory.
    #[must_use]
    pub fn registry_file(&self) -> PathBuf {
        self.state_file.with_file_name("sidecars.json")
    }
}

/// Information about a running (or freshly started) sidecar instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarInfo {
    pub pid: u32,
    pub port: u16,
    pub api_key: String,
    pub version: String,
}

/// A stage of the sidecar (re)start, for progress reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarStage {
    /// `uv` is being ensured (downloaded on first run).
    UvBootstrap,
    /// The pinned `open-terminal` is being spawned (first run downloads it).
    Starting,
    /// The instance is healthy and usable.
    Ready,
    /// The install/start failed; the report's detail carries the reason.
    Failed,
}

/// A progress report from [`Sidecar::ensure_running_with_progress`].
#[derive(Debug, Clone)]
pub struct SidecarProgress {
    /// The stage being entered.
    pub stage: SidecarStage,
    /// Human-readable detail ("installing uv…", "running on port 43695", …).
    pub detail: String,
}

/// The runtime state persisted to `open-terminal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarState {
    pub pid: u32,
    pub port: u16,
    pub api_key: String,
    pub version: String,
    pub started_at: String,
}

/// One sidecar Basher started, recorded so a later start can reap an orphan
/// (BR-027). The `api_key` is the proof of ownership the sweep checks against
/// the process's command line; `owner_pid` is the Basher that started it, so
/// only a sidecar whose owning Basher is *gone* is ever touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    /// The Basher process that started (or last adopted) the sidecar.
    pub owner_pid: u32,
    /// The sidecar's process-group leader pid.
    pub pid: u32,
    pub port: u16,
    pub api_key: String,
    pub started_at: String,
}

/// Manages the Open Terminal sidecar lifecycle.
#[derive(Debug, Clone)]
pub struct Sidecar {
    paths: SidecarPaths,
}

impl Sidecar {
    /// A manager with the real paths; `None` when a home directory is not
    /// resolvable.
    #[must_use]
    pub fn new() -> Option<Self> {
        Some(Self {
            paths: SidecarPaths::default_dirs()?,
        })
    }

    /// A manager with explicit paths (tests use temp directories).
    #[cfg(test)]
    #[must_use]
    pub fn with_paths(paths: SidecarPaths) -> Self {
        Self { paths }
    }

    /// The paths this manager works with.
    #[cfg(test)]
    #[must_use]
    pub fn paths(&self) -> &SidecarPaths {
        &self.paths
    }

    /// Ensure a sidecar instance is running: reuse a healthy saved instance
    /// of the pinned version, otherwise start a fresh one. Progress is not
    /// reported (see [`Sidecar::ensure_running_with_progress`]).
    pub fn ensure_running(&self) -> Result<SidecarInfo, AppError> {
        fn noop(_: SidecarProgress) {}
        self.ensure_running_with_progress(&noop)
    }

    /// Ensure a sidecar instance is running, reporting each stage
    /// transition through `report` (called on the calling thread).
    ///
    /// The call is serialized process-wide (see `SIDECAR_LOCK`): the
    /// wizard's install thread and a later agent turn's `ensure_running`
    /// must never spawn two instances. A caller that arrives while a fresh
    /// install is in flight blocks until it finishes, then re-probes and
    /// reuses the result.
    pub fn ensure_running_with_progress(
        &self,
        report: &(dyn Fn(SidecarProgress) + Send + Sync),
    ) -> Result<SidecarInfo, AppError> {
        let _lock = sidecar_lock();
        if let Some(state) = load_state(&self.paths.state_file) {
            let healthy = health_check(state.port, REUSE_PROBE_TIMEOUT);
            if should_reuse(healthy, &state.version) {
                // A reused instance is ours and in use: sweep any *other*
                // orphan a dead Basher left behind, but never this pid, and
                // re-stamp its owner so a concurrent start does not reap it.
                self.sweep_orphans(Some(state.pid));
                self.sweep_orphan_processes();
                // The reused instance may be adopted (reparented to launchd
                // after a previous Basher died) — record it so the RAM badge
                // counts it (card 160).
                crate::hud::ram::register_managed("open-terminal", state.pid);
                let info = SidecarInfo {
                    pid: state.pid,
                    port: state.port,
                    api_key: state.api_key,
                    version: state.version,
                };
                self.record_instance(&info);
                report(SidecarProgress {
                    stage: SidecarStage::Ready,
                    detail: crate::i18n::ta(
                        "mod-running-on-port",
                        &[("arg1", format!("{}", state.port))],
                    ),
                });
                return Ok(info);
            }
            // Stale state: stop the old process (if alive) and clear the file.
            // The whole group goes: the `uvx` wrapper does not forward a
            // signal to the Python grandchild that holds the port, and on
            // Windows the launcher and the Python it started are separate
            // processes (BR-027, card 114).
            if let Err(err) = stop_tree(state.pid) {
                eprintln!(
                    "[basher:sidecar] failed to stop stale instance (pid {}): {err}",
                    state.pid
                );
            }
            crate::hud::ram::unregister_managed("open-terminal");
            let _ = std::fs::remove_file(&self.paths.state_file);
        }
        // A fresh start is the moment to reap what an older build or a hard
        // kill left behind (BR-027): no instance is in use, so any registry
        // entry whose owning Basher is gone is an orphan.
        self.sweep_orphans(None);
        self.sweep_orphan_processes();
        self.start_fresh_with_progress(report)
    }

    /// Best-effort pre-check: the saved instance when it is already healthy
    /// and runs the pinned version. Callers use this to skip a "starting…"
    /// notice without taking the lifecycle lock.
    #[must_use]
    pub fn healthy_instance(&self) -> Option<SidecarInfo> {
        let state = load_state(&self.paths.state_file)?;
        if !should_reuse(
            health_check(state.port, REUSE_PROBE_TIMEOUT),
            &state.version,
        ) {
            return None;
        }
        Some(SidecarInfo {
            pid: state.pid,
            port: state.port,
            api_key: state.api_key,
            version: state.version,
        })
    }

    /// Stop the saved instance and remove the state file. Best-effort:
    /// failures are logged, never fatal.
    pub fn terminate(&self) {
        if let Some(state) = load_state(&self.paths.state_file) {
            if let Err(err) = stop_tree(state.pid) {
                eprintln!(
                    "[basher:sidecar] failed to terminate pid {}: {err}",
                    state.pid
                );
            }
            // The sidecar is gone by our own hand: drop its registry record so
            // the next sweep has nothing stale to weigh.
            self.forget(state.pid);
            crate::hud::ram::unregister_managed("open-terminal");
        }
        if let Err(err) = std::fs::remove_file(&self.paths.state_file) {
            eprintln!("[basher:sidecar] failed to remove state file: {err}");
        }
    }

    /// Record `info` in the orphan registry as owned by this process,
    /// replacing any entry for the same pid and pruning entries whose process
    /// has already exited.
    fn record_instance(&self, info: &SidecarInfo) {
        let path = self.paths.registry_file();
        let mut entries = load_registry(&path);
        entries.retain(|entry| entry.pid != info.pid && pid_alive(entry.pid));
        entries.push(RegistryEntry {
            owner_pid: std::process::id(),
            pid: info.pid,
            port: info.port,
            api_key: info.api_key.clone(),
            started_at: chrono::Utc::now().to_rfc3339(),
        });
        if let Err(err) = save_registry(&path, &entries) {
            crate::trace::log(format!("sidecar registry: could not save: {err}"));
        }
    }

    /// Drop `pid`'s entry from the orphan registry (best effort).
    fn forget(&self, pid: u32) {
        let path = self.paths.registry_file();
        let mut entries = load_registry(&path);
        let before = entries.len();
        entries.retain(|entry| entry.pid != pid);
        if entries.len() != before {
            let _ = save_registry(&path, &entries);
        }
    }

    /// Reap sidecars Basher left behind and prune the registry (BR-027).
    ///
    /// An entry is reaped only when **all** of these hold, so an unrelated
    /// process is never touched: the recorded sidecar is still alive, its
    /// owning Basher is a *different* process that is gone, and (where the
    /// platform lets us read it) its command line still carries the random API
    /// key we generated. `keep` names a pid that must be left alone (the
    /// instance this start is about to reuse). Returns how many were reaped.
    fn sweep_orphans(&self, keep: Option<u32>) -> usize {
        let path = self.paths.registry_file();
        let entries = load_registry(&path);
        if entries.is_empty() {
            return 0;
        }
        let total = entries.len();
        let self_pid = std::process::id();
        let mut kept = Vec::with_capacity(entries.len());
        let mut reaped = 0;
        for entry in entries {
            if !pid_alive(entry.pid) {
                continue; // Already gone: just drop the record.
            }
            let orphan = Some(entry.pid) != keep
                && entry.owner_pid != self_pid
                && !pid_alive(entry.owner_pid);
            if orphan && instance_is_ours(&entry) {
                crate::trace::log(format!(
                    "sidecar sweep: reaping orphan pid {} (port {}) left by basher {}",
                    entry.pid, entry.port, entry.owner_pid
                ));
                let _ = stop_tree(entry.pid);
                reaped += 1;
                continue;
            }
            kept.push(entry);
        }
        if kept.len() != total {
            let _ = save_registry(&path, &kept);
        }
        reaped
    }

    /// Reap sidecars with **no owning Basher and no registry entry** — a leak
    /// from a build older than the registry, or one whose state file was
    /// removed while the process lived (BR-027).
    ///
    /// The proof is "same data dir" (the task's own criterion): a process that
    /// runs from *our* private `uv` dir, names the pinned package, and has
    /// been reparented to `init` (`ppid 1`) can only be a sidecar whose Basher
    /// is gone — an unrelated `open-terminal` a user runs never lives under our
    /// data dir, and a live instance always has its Basher as its parent.
    /// Returns how many were reaped.
    fn sweep_orphan_processes(&self) -> usize {
        let marker = format!("open-terminal@{OPEN_TERMINAL_PIN}");
        let dir = self.paths.uv_dir.to_string_lossy().into_owned();
        let Some(text) = run_capture("ps", &["-Ao", "pid=,ppid=,command="]) else {
            return 0;
        };
        let mut reaped = 0;
        for line in text.lines() {
            let Some((pid, ppid)) = leading_pids(line) else {
                continue;
            };
            if ppid == 1
                && pid != std::process::id()
                && line.contains(&marker)
                && line.contains(&dir)
            {
                crate::trace::log(format!(
                    "sidecar sweep: reaping reparented sidecar pid {pid} from {}",
                    self.paths.uv_dir.display()
                ));
                let _ = stop_tree(pid);
                reaped += 1;
            }
        }
        reaped
    }

    /// Start a fresh instance: ensure `uv`, pick a port and API key, spawn
    /// the pinned `open-terminal`, wait for it to become healthy, and record
    /// the state. Each stage transition is reported through `report`; every
    /// failure path reports [`SidecarStage::Failed`] before returning.
    fn start_fresh_with_progress(
        &self,
        report: &(dyn Fn(SidecarProgress) + Send + Sync),
    ) -> Result<SidecarInfo, AppError> {
        // Report a failure and then propagate it.
        let fail = |err: AppError| {
            report(SidecarProgress {
                stage: SidecarStage::Failed,
                detail: err.to_string(),
            });
            err
        };

        report(SidecarProgress {
            stage: SidecarStage::UvBootstrap,
            detail: crate::i18n::t("mod-installing-uv").to_owned(),
        });
        uv::ensure_uv(&self.paths.uv_dir).map_err(fail)?;
        report(SidecarProgress {
            stage: SidecarStage::Starting,
            detail: crate::i18n::t("mod-starting-open-terminal-first-run-downloads-it").to_owned(),
        });
        let port = free_port().map_err(fail)?;
        let api_key = generate_api_key_random().map_err(fail)?;

        let (stdout, stderr) = match open_log_file(&self.paths.log_file) {
            Some(file) => (
                std::process::Stdio::from(file.try_clone().map_err(AppError::Io).map_err(fail)?),
                std::process::Stdio::from(file),
            ),
            None => (std::process::Stdio::null(), std::process::Stdio::null()),
        };
        let uvx = uv::uvx_binary(&self.paths.uv_dir);
        let mut command = std::process::Command::new(uvx);
        command
            .arg(format!("open-terminal@{OPEN_TERMINAL_PIN}"))
            .arg("run")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--api-key")
            .arg(&api_key)
            // The pinned Open Terminal prints a Unicode banner: with stdout
            // redirected to our log file and a legacy locale encoding it dies
            // at startup (see `python_env`).
            .envs(python_env())
            .stdout(stdout)
            .stderr(stderr);
        // Own process group + a detached parent-death guard (BR-027): the
        // wrapper and the Python grandchild it starts die with Basher, even on
        // a `SIGKILL`.
        let child = guard::spawn(&mut command)
            .map_err(|err| {
                AppError::Sidecar(crate::i18n::ta(
                    "mod-failed-to-spawn-open-terminal-via-uvx",
                    &[("err", format!("{err}"))],
                ))
            })
            .map_err(fail)?;
        let pid = child.id();
        // Dropping the `Child` handle does not kill the process: the instance
        // is intentionally detached and lives as long as Basher wants it (the
        // guard ends it if Basher goes away first).

        // Health-check loop: probe until healthy, the process dies, or the
        // startup budget runs out.
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if health_check(port, HEALTH_PROBE_TIMEOUT) {
                break;
            }
            if !pid_alive(pid) {
                return Err(fail(AppError::Sidecar(crate::i18n::ta(
                    "mod-open-terminal-exited-during-startup-see",
                    &[("arg1", format!("{}", self.paths.log_file.display()))],
                ))));
            }
            if Instant::now() >= deadline {
                let _ = stop_tree(pid);
                return Err(fail(AppError::Sidecar(crate::i18n::ta(
                    "mod-open-terminal-did-not-become-healthy-within",
                    &[
                        ("arg1", format!("{}", STARTUP_TIMEOUT.as_secs())),
                        ("arg2", format!("{}", self.paths.log_file.display())),
                    ],
                ))));
            }
            std::thread::sleep(HEALTH_POLL_INTERVAL);
        }

        let info = SidecarInfo {
            pid,
            port,
            api_key,
            version: OPEN_TERMINAL_PIN.to_owned(),
        };
        save_state(
            &self.paths.state_file,
            &SidecarState {
                started_at: chrono::Utc::now().to_rfc3339(),
                ..state_from_info(&info)
            },
        )
        .map_err(fail)?;
        // Record the instance so a later start can reap it if this Basher dies
        // without a teardown (BR-027).
        self.record_instance(&info);
        report(SidecarProgress {
            stage: SidecarStage::Ready,
            detail: crate::i18n::ta("mod-running-on-port-port", &[("port", format!("{port}"))]),
        });
        Ok(info)
    }
}

fn state_from_info(info: &SidecarInfo) -> SidecarState {
    SidecarState {
        pid: info.pid,
        port: info.port,
        api_key: info.api_key.clone(),
        version: info.version.clone(),
        started_at: String::new(),
    }
}

/// Open (and create) the sidecar log file in append mode; `None` when it
/// cannot be created (the process then logs to null).
/// Run a command and wait at most `timeout` for it, killing it otherwise.
///
/// The page fetcher is the caller (task 050): a page that never answers must
/// not hang a tool call forever. stdout/stderr are captured.
pub fn run_with_timeout(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, AppError> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(_) => return Ok(child.wait_with_output()?),
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                return Err(AppError::Sidecar(crate::i18n::ta(
                    "mod-it-took-longer-than-s-and-was",
                    &[("arg1", format!("{}", timeout.as_secs()))],
                )));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

pub(crate) fn open_log_file(path: &Path) -> Option<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

/// Allocate a free TCP port on `127.0.0.1` by binding port 0 and reading the
/// assigned port.
pub fn free_port() -> Result<u16, AppError> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

/// Run a probe command and capture its stdout. `None` when the program is
/// missing, cannot be started, or exits without output — a machine without
/// `nvidia-smi` is a normal machine, not an error.
///
/// This is the one place Basher shells out to a *query* tool (GPU detection,
/// `llama-server --list-devices`); the portability seam for it is here rather
/// than inlined in the callers (DC-025).
#[must_use]
pub fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    run_capture_command(std::process::Command::new(program), args)
}

/// [`run_capture`] with an explicit binary path (the managed server).
#[must_use]
pub fn run_capture_path(path: &Path, args: &[&str]) -> Option<String> {
    run_capture_command(std::process::Command::new(path), args)
}

fn run_capture_command(mut command: std::process::Command, args: &[&str]) -> Option<String> {
    let output = command.args(args).output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    // Some tools (notably `llama-server --list-devices`) print to stderr.
    let text = if stdout.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    (!text.trim().is_empty()).then_some(text)
}

/// Encode bytes as lowercase, zero-padded hex (two characters per byte).
#[must_use]
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Generate a random API key: 32 bytes of OS entropy, hex-encoded to 64
/// lowercase characters. The `getrandom` crate calls the platform's entropy
/// facility (`getrandom(2)` / `SecRandomCopyBytes` / `BCryptGenRandom`),
/// which fills the buffer exactly or fails; a short key is impossible.
/// Entropy failure aborts sidecar startup loudly.
pub fn generate_api_key_random() -> Result<String, AppError> {
    let mut bytes = [0u8; API_KEY_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "mod-no-system-entropy-source-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    Ok(hex_encode(&bytes))
}

/// Pure reuse decision: reuse the saved instance only when it is healthy
/// *and* runs the pinned version.
#[must_use]
pub fn should_reuse(healthy: bool, saved_version: &str) -> bool {
    healthy && saved_version == OPEN_TERMINAL_PIN
}

/// Whether a process with `pid` exists.
///
/// Unix: `kill(pid, 0)`. Windows:
/// `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
/// `GetExitCodeProcess() == STILL_ACTIVE` — and a pid we may not open because
/// of access rights counts as **alive**, since a process we cannot query may
/// still be running (card 114 requirement 4).
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as libc::c_int, 0) == 0 }
    }
    #[cfg(windows)]
    {
        windows_pid_alive(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Send SIGTERM to `pid` (unix) / `TerminateProcess` it (Windows). A pid that
/// no longer exists is not an error.
#[cfg(unix)]
pub fn terminate_pid(pid: u32) -> Result<(), AppError> {
    let result = unsafe { libc::kill(pid as libc::c_int, libc::SIGTERM) };
    if result == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::NotFound {
        return Ok(());
    }
    Err(AppError::Sidecar(crate::i18n::ta(
        "mod-failed-to-send-sigterm-to-pid-pid",
        &[("pid", format!("{pid}")), ("err", format!("{err}"))],
    )))
}

/// Terminate `pid`. A pid that no longer exists is not an error.
#[cfg(windows)]
pub fn terminate_pid(pid: u32) -> Result<(), AppError> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    if pid == 0 {
        return Ok(());
    }
    // SAFETY: opening a handle to `pid` with the least privilege that can end
    // it; the handle is closed on every path below.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        // ERROR_INVALID_PARAMETER means there is no such process (the pid
        // exited between the liveness probe and now): nothing to do. Access
        // denied is a real process we may not touch: report it.
        if code == ERROR_ACCESS_DENIED {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "mod-could-not-open-pid-pid-to-terminate",
                &[("pid", format!("{pid}"))],
            )));
        }
        return Ok(());
    }
    // SAFETY: `handle` is a live process handle opened above; the exit code is
    // arbitrary (1) because the process is being killed, not asked to stop.
    let started = unsafe { TerminateProcess(handle, 1) };
    // SAFETY: `handle` was opened above and is not used afterwards.
    unsafe {
        CloseHandle(handle);
    }
    if started == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        if code == ERROR_ACCESS_DENIED {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "mod-could-not-terminate-pid-pid-access-denied",
                &[("pid", format!("{pid}"))],
            )));
        }
        return Ok(());
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub fn terminate_pid(pid: u32) -> Result<(), AppError> {
    let _ = pid;
    Err(AppError::Sidecar(
        "sidecar teardown is only supported on unix and windows".to_owned(),
    ))
}

/// Stop the process **group** led by `pid`.
///
/// Unix: SIGTERM to `-pid` (the sidecars that need this spawn themselves as
/// their own group leader). Windows: the whole process tree, because a Windows
/// process does **not** die with its children — without the walk, a
/// `granian`-forks-nothing child of the server would survive Basher.
#[cfg(unix)]
pub fn terminate_group(pid: u32) -> Result<(), AppError> {
    if pid == 0 {
        return Ok(());
    }
    let result = unsafe { libc::kill(-(pid as libc::c_int), libc::SIGTERM) };
    if result == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::NotFound {
        return Ok(());
    }
    Err(AppError::Sidecar(crate::i18n::ta(
        "mod-failed-to-send-sigterm-to-the-process",
        &[("pid", format!("{pid}")), ("err", format!("{err}"))],
    )))
}

#[cfg(windows)]
pub fn terminate_group(pid: u32) -> Result<(), AppError> {
    terminate_tree(pid)
}

#[cfg(not(any(unix, windows)))]
pub fn terminate_group(pid: u32) -> Result<(), AppError> {
    let _ = pid;
    Err(AppError::Sidecar(
        "sidecar teardown is only supported on unix and windows".to_owned(),
    ))
}

/// Stop `pid` **and everything it started**.
///
/// On unix this is [`terminate_pid`]: the process it kills is the one that
/// matters, and the sidecars that spawn their own group ask for
/// [`terminate_group`] instead. On Windows a parent does not die with its
/// children, so a `uvx`-launched server's Python child — and the `cmd.exe` the
/// terminal runner hands a command to — would outlive Basher unless the tree
/// is walked (card 114 requirements 4 and 9).
pub fn terminate_tree(pid: u32) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        terminate_pid(pid)
    }
    #[cfg(windows)]
    {
        windows_terminate_tree(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        Err(AppError::Sidecar(
            "sidecar teardown is only supported on unix and windows".to_owned(),
        ))
    }
}

/// Stop `pid` **and everything it started** (BR-027).
///
/// The Open Terminal sidecar is spawned in its own process group, so
/// [`terminate_group`] reaps the `uvx` wrapper and the Python grandchild that
/// holds the port together — the wrapper does not forward a signal to its
/// child. An instance recorded by an **older** build never led a group, so on
/// unix the descendant tree is walked from `ps` as well (the portable analogue
/// of `windows_descendants`, DC-025) and each descendant is signalled before
/// the wrapper; on Windows [`terminate_tree`] already walks the tree. All
/// best-effort; every call no-ops on a pid that is already gone.
pub fn stop_tree(pid: u32) -> Result<(), AppError> {
    let group = terminate_group(pid);
    #[cfg(unix)]
    for descendant in unix_descendants(pid) {
        let _ = terminate_pid(descendant);
    }
    let single = terminate_tree(pid);
    match (group, single) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(err), _) => Err(err),
        (_, Err(err)) => Err(err),
    }
}

/// Every descendant of `root`, deepest first, from `ps` (DC-025's unix
/// counterpart to `windows_descendants`). Empty when `ps` is unavailable.
#[cfg(unix)]
#[must_use]
fn unix_descendants(root: u32) -> Vec<u32> {
    let Some(text) = run_capture("ps", &["-Ao", "pid=,ppid="]) else {
        return Vec::new();
    };
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((pid, ppid)) = leading_pids(line) {
            children.entry(ppid).or_default().push(pid);
        }
    }
    let mut descendants = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(kids) = children.get(&node) {
            for &kid in kids {
                descendants.push(kid);
                stack.push(kid);
            }
        }
    }
    // Deepest first: end the leaves before the process that owns them.
    descendants.reverse();
    descendants
}

/// A pid that answers `GetExitCodeProcess` with `STILL_ACTIVE`. A pid whose
/// handle cannot be opened for lack of rights counts as alive.
#[cfg(windows)]
#[must_use]
fn windows_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    // SAFETY: opening a handle to `pid` with the least privilege that can read
    // its state; the handle is closed on every path below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: `GetLastError` reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        // A process we may not query may still be running; only a pid the OS
        // rejects outright is dead.
        return code == ERROR_ACCESS_DENIED;
    }
    let mut exit_code = 0u32;
    // SAFETY: `handle` is a live process handle and `exit_code` is a writable
    // `u32`.
    let queried = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    // SAFETY: `handle` was opened above and is not used afterwards.
    unsafe {
        CloseHandle(handle);
    }
    queried != 0 && exit_code == STILL_ACTIVE as u32
}

/// Terminate `pid` and its whole descendant tree, deepest processes first.
///
/// A leaf that was already gone is not an error, so the walk is best-effort
/// but a genuine failure (access denied) is reported.
#[cfg(windows)]
fn windows_terminate_tree(pid: u32) -> Result<(), AppError> {
    let mut victims = windows_descendants(pid);
    victims.push(pid);
    let mut first_error = None;
    for victim in victims {
        if let Err(err) = terminate_pid(victim) {
            first_error.get_or_insert(err);
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Every descendant of `root` from a Toolhelp snapshot, deepest first.
///
/// The snapshot's parent links are the only tree the OS exposes without a
/// debugger, and a process that exits mid-walk simply is not in it (best
/// effort, the same contract as the RAM badge's walk).
#[cfg(windows)]
fn windows_descendants(root: u32) -> Vec<u32> {
    use std::collections::HashMap;

    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: taking a process snapshot needs no pointer arguments; the handle
    // it returns is closed on every path below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: `PROCESSENTRY32W` is a plain C struct, so zeroed is a valid
    // starting state; `dwSize` must name the struct's size before the first
    // call or the walk fails outright.
    let mut raw: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    raw.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `snapshot` is a live snapshot handle and `raw` is a writable,
    // correctly-sized `PROCESSENTRY32W` whose `dwSize` names that size.
    let mut more = unsafe { Process32FirstW(snapshot, &mut raw) } != 0;
    while more {
        if raw.th32ProcessID != 0 {
            children
                .entry(raw.th32ParentProcessID)
                .or_default()
                .push(raw.th32ProcessID);
        }
        // SAFETY: same contract as `Process32FirstW` above.
        more = unsafe { Process32NextW(snapshot, &mut raw) } != 0;
    }
    // SAFETY: `snapshot` was opened above and is not used afterwards.
    unsafe {
        CloseHandle(snapshot);
    }

    let mut descendants = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(kids) = children.get(&node) {
            for &kid in kids {
                descendants.push(kid);
                stack.push(kid);
            }
        }
    }
    // Deepest first: end the leaves before the process that owns them.
    descendants.reverse();
    descendants
}

/// The dialect the assistant's own commands must be written in, as one line
/// for the request context — `None` where the line would only restate the
/// user's own shell.
///
/// The sidecar runs AI-issued commands with `cmd.exe` on Windows (upstream's
/// `WinPtyRunner` reads `COMSPEC`; there is no PowerShell option), while the
/// user's interactive shell there is PowerShell. Without this line the model
/// writes POSIX commands into a cmd session and they simply fail, so the
/// per-request context says where its commands land (card 114 requirement 6).
/// Kept here, in the platform seam, so no `cfg` reaches app code (DC-025).
#[must_use]
pub fn ai_shell_dialect() -> Option<&'static str> {
    if cfg!(windows) {
        Some("os: windows, shell: cmd.exe")
    } else {
        None
    }
}

/// The environment every Python-based sidecar child is spawned with.
///
/// UTF-8 stdio, because a sidecar's output goes to a **log file**, not a
/// console: a Python that picks up a legacy locale encoding (cp1252 on
/// Windows, ISO-8859-1 on a misconfigured unix) raises `UnicodeEncodeError` on
/// the first non-ASCII byte it prints. The pinned Open Terminal is exactly
/// that — its box-drawing banner killed the server at startup on Windows
/// ARM64 until this was set (verified end-to-end). SearXNG's server and the
/// page fetcher (whose stdout *is* the extracted page text) are spawned with
/// the same contract.
///
/// `PYTHONUTF8` is PEP 540's switch; it is set for our children only, never in
/// the user's environment (DC-014).
#[must_use]
pub fn python_env() -> [(&'static str, &'static str); 1] {
    [("PYTHONUTF8", "1")]
}

/// Probe the sidecar's public `GET /health` endpoint.
fn health_check(port: u16, timeout: Duration) -> bool {
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(500))
        .build()
        .unwrap_or_default();
    let url = format!("http://127.0.0.1:{port}/health");
    client
        .get(url)
        .send()
        .is_ok_and(|response| response.status().is_success())
}

/// Load the state file; `None` when it is missing or unreadable/malformed
/// (a corrupt state file is treated as "no instance", never fatal).
#[must_use]
pub fn load_state(path: &Path) -> Option<SidecarState> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Save the state file as pretty JSON, creating the parent directory.
pub fn save_state(path: &Path, state: &SidecarState) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|err| AppError::Sidecar(format!("failed to serialize sidecar state: {err}")))?;
    std::fs::write(path, json)?;
    Ok(())
}

/// Load the orphan registry (BR-027); an empty list when it is missing or
/// malformed (a corrupt registry is treated as "nothing recorded", never
/// fatal).
#[must_use]
pub fn load_registry(path: &Path) -> Vec<RegistryEntry> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Save the orphan registry as pretty JSON, creating the parent directory.
pub fn save_registry(path: &Path, entries: &[RegistryEntry]) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(entries)
        .map_err(|err| AppError::Sidecar(format!("failed to serialize sidecar registry: {err}")))?;
    std::fs::write(path, json)?;
    Ok(())
}

/// Whether a registry entry's pid is still the sidecar that was recorded: its
/// command line still names the pinned package *and* the random API key we
/// generated (the proof of ownership that guards against a reused pid). Where
/// the platform cannot read another process's command line, the registry
/// itself is the proof and the answer is `true`.
#[must_use]
fn instance_is_ours(entry: &RegistryEntry) -> bool {
    match guard::process_command_line(entry.pid) {
        Some(command) => command.contains("open-terminal@") && command.contains(&entry.api_key),
        None => true,
    }
}

/// The `pid` and `ppid` fields of one `ps -Ao pid=,ppid=,command=` line: the
/// first two whitespace-separated tokens (neither field can contain a space,
/// while the command can). `None` for a header or a malformed line.
#[must_use]
fn leading_pids(line: &str) -> Option<(u32, u32)> {
    let mut fields = line.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let ppid = fields.next()?.parse().ok()?;
    (pid != 0 && ppid != 0).then_some((pid, ppid))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::Arc;

    use super::*;

    /// A unique temp directory that never touches the real home directory.
    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("basher-test-{}-{nanos}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn test_sidecar(name: &str) -> (Sidecar, PathBuf) {
        let dir = temp_dir(name);
        let paths = SidecarPaths::for_dirs(
            dir.join("uv"),
            dir.join("open-terminal.json"),
            dir.join("open-terminal.log"),
        );
        (Sidecar::with_paths(paths), dir)
    }

    #[test]
    fn state_file_round_trip() {
        let (sidecar, dir) = test_sidecar("state-round-trip");
        let path = sidecar.paths().state_file.clone();
        let state = SidecarState {
            pid: 4242,
            port: 8123,
            api_key: "abc123".to_owned(),
            version: OPEN_TERMINAL_PIN.to_owned(),
            started_at: "2026-11-04T12:00:00+00:00".to_owned(),
        };

        save_state(&path, &state).expect("save");
        let loaded = load_state(&path).expect("load");
        assert_eq!(loaded, state);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_file_missing_is_none() {
        let (sidecar, dir) = test_sidecar("state-missing");
        assert!(load_state(&sidecar.paths().state_file).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_file_malformed_is_none() {
        let (sidecar, dir) = test_sidecar("state-malformed");
        std::fs::write(&sidecar.paths().state_file, "{not json").expect("write");
        assert!(load_state(&sidecar.paths().state_file).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn api_key_from_fixed_source_is_deterministic() {
        let bytes: [u8; 32] = core::array::from_fn(|i| i as u8);
        let key = hex_encode(&bytes);
        assert_eq!(
            key,
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
        );
        assert_eq!(key.len(), 64);
    }

    #[test]
    fn api_key_is_64_hex_chars_from_random_source() {
        let key = generate_api_key_random().expect("random key");
        assert_eq!(key.len(), 64);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
        // Two successive draws must differ: that is what actually proves the
        // source is random, not a fixed stub.
        let other = generate_api_key_random().expect("second random key");
        assert_ne!(key, other);
    }

    #[test]
    fn free_port_returns_a_bindable_port() {
        let port = free_port().expect("free port");
        assert!(port != 0);
        // The port should still be bindable right after allocation.
        let listener = std::net::TcpListener::bind(("127.0.0.1", port));
        assert!(listener.is_ok(), "port {port} should be bindable");
    }

    #[test]
    fn free_port_allocates_distinct_ports() {
        // Hold the first listener open while allocating the second: the OS may
        // reuse a port the moment its listener is dropped, so "two calls
        // differ" is not a guarantee. Two *simultaneously bound* services,
        // however, never collide — that is the property worth asserting.
        let first = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("first listener");
        let second = free_port().expect("second port");
        assert_ne!(first.local_addr().expect("first addr").port(), second);
    }

    #[test]
    fn should_reuse_only_when_healthy_and_pinned() {
        assert!(should_reuse(true, OPEN_TERMINAL_PIN));
        assert!(!should_reuse(false, OPEN_TERMINAL_PIN));
        assert!(!should_reuse(true, "0.0.1"));
        assert!(!should_reuse(false, "0.0.1"));
    }

    #[test]
    fn terminate_removes_the_state_file() {
        let (sidecar, dir) = test_sidecar("terminate");
        // A pid that does not exist: `terminate_pid` treats "no such process"
        // as success, so the test process must not signal itself.
        let state = SidecarState {
            pid: i32::MAX as u32,
            port: 1,
            api_key: "k".to_owned(),
            version: OPEN_TERMINAL_PIN.to_owned(),
            started_at: "now".to_owned(),
        };
        save_state(&sidecar.paths().state_file, &state).expect("save");

        sidecar.terminate();
        assert!(!sidecar.paths().state_file.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pid_alive_reports_the_current_process() {
        assert!(pid_alive(std::process::id()));
    }

    /// Every Python child gets UTF-8 stdio: a sidecar's output goes to a log
    /// file rather than a console, so a legacy locale encoding would crash it
    /// on the first non-ASCII byte (the pinned Open Terminal proved it).
    #[test]
    fn python_children_get_utf8_stdio() {
        let env = python_env();
        assert!(env.contains(&("PYTHONUTF8", "1")), "env: {env:?}");
    }

    /// A real teardown: a child that outlives this call only if the kill path
    /// does not work. On Windows that path is the tree walk (`cmd` plus the
    /// `ping` it started — the grandchild is exactly what a plain
    /// `TerminateProcess` would orphan), so both halves are asserted; on unix it
    /// is the SIGTERM path, which stops the one pid it is given and nothing
    /// else, so only that pid is asserted. The tree assertion is Windows-only
    /// because the tree walk is.
    #[test]
    fn terminate_tree_leaves_nothing_behind() {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("30");
            command
        };
        let mut child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn a long-lived child");
        let pid = child.id();
        assert!(pid_alive(pid), "the child must be alive right after spawn");

        // On Windows, wait for the child to have started its own child, so the
        // walk has a grandchild to find (that is the process the OS would
        // leave behind).
        #[cfg(windows)]
        let descendants = {
            let mut found = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                found = windows_descendants(pid);
                if !found.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(!found.is_empty(), "cmd should have started ping");
            found
        };

        terminate_tree(pid).expect("terminate the tree");

        // Reap the child before asking whether it is alive: on unix a killed
        // process stays a zombie until it is waited for, and a zombie still
        // answers `pid_alive` (`kill(pid, 0)` succeeds), so probing first would
        // fail this assertion on a perfectly correct SIGTERM.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while Instant::now() < deadline && !exited {
            exited = child.try_wait().expect("wait for the child").is_some();
            if !exited {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert!(exited, "the child must exit after terminate_tree");
        let _ = child.wait();
        assert!(
            !pid_alive(pid),
            "the child must be gone after terminate_tree"
        );

        // The whole point: nothing the child started is left behind. Asserted
        // only where the walk exists — on unix `terminate_tree` deliberately
        // stops this one pid and leaves the grandchild to the caller that leads
        // its own process group (`terminate_group`).
        #[cfg(windows)]
        for descendant in descendants {
            let deadline = Instant::now() + Duration::from_secs(5);
            while pid_alive(descendant) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(
                !pid_alive(descendant),
                "descendant {descendant} must not survive Basher"
            );
        }
    }

    #[test]
    fn startup_timeout_is_300_seconds() {
        assert_eq!(STARTUP_TIMEOUT, Duration::from_secs(300));
    }

    /// BR-027: a single-pid kill (`terminate_tree` on unix) leaves the `uvx`
    /// grandchild behind; [`stop_tree`] must take the whole group.
    #[cfg(unix)]
    #[test]
    fn stop_tree_reaps_the_process_group() {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("sh");
        // `& wait` keeps `sh` alive so the group is genuinely multi-process.
        command.arg("-c").arg("sleep 30 & wait");
        command.process_group(0);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().expect("spawn a grouped tree");
        let pid = child.id();
        std::thread::sleep(Duration::from_millis(200));
        stop_tree(pid).expect("stop the tree");
        let _ = child.wait();
        let deadline = Instant::now() + Duration::from_secs(5);
        while guard::group_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !guard::group_alive(pid),
            "the whole group (wrapper + grandchild) must be gone after stop_tree"
        );
    }

    /// BR-027: the sweep reaps a registry entry whose owning Basher is gone.
    #[cfg(unix)]
    #[test]
    fn sweep_reaps_an_orphaned_registry_entry() {
        use std::os::unix::process::CommandExt;
        let (sidecar, dir) = test_sidecar("sweep");
        let key = "deadbeefcafe".to_owned();
        // A grouped stand-in for a leaked sidecar: `& wait` keeps `sh` alive so
        // its command line keeps the pinned package and our key, which is the
        // ownership proof the sweep checks.
        let mut command = std::process::Command::new("sh");
        command
            .arg("-c")
            .arg("sleep 30 & wait")
            .arg("open-terminal@0.16.1")
            .arg(&key);
        command.process_group(0);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut orphan = command.spawn().expect("spawn the orphan");
        let orphan_pid = orphan.id();
        // An owning Basher that has already exited.
        let mut dead_child = std::process::Command::new("true").spawn().expect("spawn");
        let dead = dead_child.id();
        let _ = dead_child.wait();

        let registry = sidecar.paths().registry_file();
        save_registry(
            &registry,
            &[RegistryEntry {
                owner_pid: dead,
                pid: orphan_pid,
                port: 1,
                api_key: key.clone(),
                started_at: "now".to_owned(),
            }],
        )
        .expect("save registry");

        let reaped = sidecar.sweep_orphans(None);
        assert_eq!(reaped, 1, "the orphaned entry must be reaped");
        let deadline = Instant::now() + Duration::from_secs(5);
        while guard::group_alive(orphan_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!guard::group_alive(orphan_pid), "the orphan must be gone");
        let _ = orphan.wait();
        assert!(
            load_registry(&registry).is_empty(),
            "the registry must be pruned after the sweep"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BR-027: the sweep never touches an entry a *live* Basher owns, so a
    /// second Basher's sidecar survives.
    #[cfg(unix)]
    #[test]
    fn sweep_keeps_a_live_owners_entry() {
        let (sidecar, dir) = test_sidecar("sweep-keep");
        let registry = sidecar.paths().registry_file();
        save_registry(
            &registry,
            &[RegistryEntry {
                // Our own pid stands in for a live, concurrent Basher.
                owner_pid: std::process::id(),
                pid: std::process::id(),
                port: 1,
                api_key: "x".to_owned(),
                started_at: "now".to_owned(),
            }],
        )
        .expect("save registry");
        assert_eq!(sidecar.sweep_orphans(None), 0);
        assert_eq!(load_registry(&registry).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `ps` prefix parser the reparented-process sweep keys the pid off: a
    /// command may contain spaces (our uv dir does), the pid fields may not.
    #[test]
    fn leading_pids_reads_the_ps_prefix() {
        assert_eq!(
            leading_pids(" 69977  69950 /path with space/uv tool uvx open-terminal@0.16.1"),
            Some((69977, 69950))
        );
        assert_eq!(leading_pids("1 0 launchd"), None);
        assert_eq!(leading_pids(""), None);
        assert_eq!(leading_pids("PID PPID COMMAND"), None);
    }

    /// A minimal HTTP stub: answers every request on its port with
    /// `200 OK` (enough for the sidecar's `GET /health` probe).
    fn http_stub() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        port
    }

    /// Write a state file pointing at a healthy instance of the pinned
    /// version on `port`.
    fn healthy_state_file(sidecar: &Sidecar, port: u16) {
        save_state(
            &sidecar.paths().state_file,
            &SidecarState {
                pid: 1,
                port,
                api_key: "test-key".to_owned(),
                version: OPEN_TERMINAL_PIN.to_owned(),
                started_at: "now".to_owned(),
            },
        )
        .expect("save state");
    }

    #[test]
    fn ensure_running_with_progress_reports_ready_on_reuse() {
        let (sidecar, dir) = test_sidecar("progress-reuse");
        let port = http_stub();
        healthy_state_file(&sidecar, port);

        let recorded: Arc<Mutex<Vec<(SidecarStage, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = recorded.clone();
        let report = |p: SidecarProgress| {
            if let Ok(mut entries) = sink.lock() {
                entries.push((p.stage, p.detail));
            }
        };

        let info = sidecar
            .ensure_running_with_progress(&report)
            .expect("ensure running");
        assert_eq!(info.port, port);

        let entries = recorded.lock().expect("not poisoned");
        // The reuse path reports exactly one stage: Ready, with the port.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, SidecarStage::Ready);
        assert!(
            entries[0].1.contains(&port.to_string()),
            "detail was: {}",
            entries[0].1
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_lock_serializes_ensure_running() {
        let (sidecar, dir) = test_sidecar("lock-serialize");
        let port = http_stub();
        healthy_state_file(&sidecar, port);

        // The holder takes the process-wide lock and keeps it for a while.
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _lock = sidecar_lock();
            let _ = held_tx.send(());
            std::thread::sleep(Duration::from_millis(500));
        });
        held_rx.recv().expect("lock held");

        // The worker is spawned only after the lock is held, so it must
        // block on the lock until the holder releases it.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let info = sidecar
                .ensure_running_with_progress(&|_| {})
                .expect("ensure running");
            let _ = done_tx.send(info.port);
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the worker must not pass the lock while the holder keeps it"
        );
        holder.join().expect("holder finished");
        assert_eq!(
            done_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("worker finished"),
            port
        );
        worker.join().expect("worker join");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real end-to-end (card 114 requirement 9, no wizard, no UI): a
    /// private `uv` launches the pinned `open-terminal` through the production
    /// code path, it answers `/health`, a second call reuses the instance, and
    /// teardown leaves nothing behind. Opt-in (network + the pinned package):
    ///
    /// ```text
    /// cargo test --bin basher open_terminal_real -- --ignored --nocapture
    /// ```
    ///
    /// `BASHER_UV_TEST_DIR` may point at a ready private `uv` (both binaries
    /// present) to reuse it; otherwise this test installs one of its own into
    /// its throwaway directory.
    ///
    /// **It never touches the shared uv receipt.** cargo-dist's installer
    /// writes `%LOCALAPPDATA%\uv\uv-receipt.json` (or `$XDG_CONFIG_HOME/uv/…`
    /// when that is set) on every run, and that file is what `uv self update`
    /// reads to find the install to update — a receipt written by a test would
    /// point a developer's own `uv` at a directory this test deletes. So the
    /// installer runs only through [`uv::install_without_receipt`], which
    /// suppresses the write and redirects the receipt home into the throwaway
    /// directory, and a supplied `BASHER_UV_TEST_DIR` is never installed into
    /// at all (the test asserts it is ready instead).
    #[test]
    #[ignore = "downloads the pinned open-terminal package and starts a real server"]
    fn open_terminal_real_start_reuse_and_teardown() {
        let dir = temp_dir("open-terminal-real");
        let uv_dir = match std::env::var_os("BASHER_UV_TEST_DIR").map(PathBuf::from) {
            Some(configured) => {
                assert!(
                    !uv::needs_install(&configured),
                    "BASHER_UV_TEST_DIR must point at a ready private uv (both binaries \
                     present): {} — this test will not install into a directory it did not \
                     create, because the installer rewrites the shared uv receipt",
                    configured.display()
                );
                configured
            }
            None => {
                let uv_dir = dir.join("uv");
                uv::install_without_receipt(&uv_dir).expect("the isolated uv install");
                assert!(
                    !uv_dir.join("uv").join("uv-receipt.json").is_file(),
                    "the isolated install must not write a receipt, not even its own"
                );
                uv_dir
            }
        };
        let sidecar = Sidecar::with_paths(SidecarPaths::for_dirs(
            uv_dir,
            dir.join("open-terminal.json"),
            dir.join("open-terminal.log"),
        ));

        let info = sidecar
            .ensure_running()
            .expect("the pinned open terminal must start");
        assert!(
            health_check(info.port, Duration::from_secs(2)),
            "the instance must answer /health (see {})",
            sidecar.paths().log_file.display()
        );
        assert!(pid_alive(info.pid), "the saved pid must be alive");

        // A second call reuses the healthy instance: same pid, same port, no
        // second spawn.
        let again = sidecar.ensure_running().expect("reuse");
        assert_eq!(again.pid, info.pid);
        assert_eq!(again.port, info.port);

        // Teardown must end the whole tree. The listener is the honest check:
        // the spawned child is never reaped by this process, so `pid_alive`
        // alone would not prove the server stopped answering.
        sidecar.terminate();
        assert!(!sidecar.paths().state_file.is_file());
        let start = Instant::now();
        while health_check(info.port, Duration::from_millis(300))
            && start.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        let still_serving = health_check(info.port, Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !still_serving,
            "the port must stop answering after terminate (no orphan)"
        );
    }
}
