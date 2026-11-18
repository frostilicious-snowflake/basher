//! The Open Terminal sidecar lifecycle (DC-014).
//!
//! Basher owns the full lifecycle of a local, bare-metal Open Terminal
//! service: a private `uv` install, a pinned `open-terminal` version run via
//! `uvx`, a dynamically allocated port on `127.0.0.1`, a random API key, a
//! health-check loop, a runtime state file, and SIGTERM teardown.
//!
//! The manager takes explicit paths (`Sidecar::with_paths`) so unit tests
//! never touch the real home directory; `Sidecar::new` resolves the real
//! ones (mirroring the config module's `load`/`load_from` split).

pub mod client;
pub mod fetch;
pub mod gpu;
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
                report(SidecarProgress {
                    stage: SidecarStage::Ready,
                    detail: format!("✓ running on port {}", state.port),
                });
                return Ok(SidecarInfo {
                    pid: state.pid,
                    port: state.port,
                    api_key: state.api_key,
                    version: state.version,
                });
            }
            // Stale state: stop the old process (if alive) and clear the file.
            if let Err(err) = terminate_pid(state.pid) {
                eprintln!(
                    "[basher:sidecar] failed to stop stale instance (pid {}): {err}",
                    state.pid
                );
            }
            let _ = std::fs::remove_file(&self.paths.state_file);
        }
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

    /// Stop the saved instance (SIGTERM) and remove the state file.
    /// Best-effort: failures are logged, never fatal.
    pub fn terminate(&self) {
        if let Some(state) = load_state(&self.paths.state_file) {
            if let Err(err) = terminate_pid(state.pid) {
                eprintln!(
                    "[basher:sidecar] failed to terminate pid {}: {err}",
                    state.pid
                );
            }
        }
        if let Err(err) = std::fs::remove_file(&self.paths.state_file) {
            eprintln!("[basher:sidecar] failed to remove state file: {err}");
        }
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
            detail: "installing uv…".to_owned(),
        });
        uv::ensure_uv(&self.paths.uv_dir).map_err(fail)?;
        report(SidecarProgress {
            stage: SidecarStage::Starting,
            detail: "starting Open Terminal (first run downloads it)…".to_owned(),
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
        let command = command
            .arg(format!("open-terminal@{OPEN_TERMINAL_PIN}"))
            .arg("run")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--api-key")
            .arg(&api_key)
            .stdout(stdout)
            .stderr(stderr);
        let child = command
            .spawn()
            .map_err(|err| {
                AppError::Sidecar(format!("failed to spawn open terminal via uvx: {err}"))
            })
            .map_err(fail)?;
        let pid = child.id();
        // Dropping the `Child` handle does not kill the process: the instance
        // is intentionally detached and lives as long as Basher wants it.

        // Health-check loop: probe until healthy, the process dies, or the
        // startup budget runs out.
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if health_check(port, HEALTH_PROBE_TIMEOUT) {
                break;
            }
            if !pid_alive(pid) {
                return Err(fail(AppError::Sidecar(format!(
                    "open terminal exited during startup (see {})",
                    self.paths.log_file.display()
                ))));
            }
            if Instant::now() >= deadline {
                let _ = terminate_pid(pid);
                return Err(fail(AppError::Sidecar(format!(
                    "open terminal did not become healthy within {}s (first start may download the \
                     package; see {})",
                    STARTUP_TIMEOUT.as_secs(),
                    self.paths.log_file.display()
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
        report(SidecarProgress {
            stage: SidecarStage::Ready,
            detail: format!("✓ running on port {port}"),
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
                return Err(AppError::Sidecar(format!(
                    "it took longer than {} s and was stopped",
                    timeout.as_secs()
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
    getrandom::fill(&mut bytes)
        .map_err(|err| AppError::Sidecar(format!("no system entropy source: {err}")))?;
    Ok(hex_encode(&bytes))
}

/// Pure reuse decision: reuse the saved instance only when it is healthy
/// *and* runs the pinned version.
#[must_use]
pub fn should_reuse(healthy: bool, saved_version: &str) -> bool {
    healthy && saved_version == OPEN_TERMINAL_PIN
}

/// Whether a process with `pid` exists (unix `kill(pid, 0)`).
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as libc::c_int, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Send SIGTERM to `pid`. A pid that no longer exists is not an error.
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
    Err(AppError::Sidecar(format!(
        "failed to send SIGTERM to pid {pid}: {err}"
    )))
}

#[cfg(not(unix))]
pub fn terminate_pid(pid: u32) -> Result<(), AppError> {
    let _ = pid;
    Err(AppError::Sidecar(
        "sidecar teardown is only supported on unix".to_owned(),
    ))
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

    #[test]
    fn startup_timeout_is_300_seconds() {
        assert_eq!(STARTUP_TIMEOUT, Duration::from_secs(300));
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
}
