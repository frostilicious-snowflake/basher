//! The SearXNG sidecar lifecycle (DC-037).
//!
//! Web search has exactly two shapes (owner decision, task 038):
//!
//! 1. **Connected** — the user points Basher at a SearXNG they already run
//!    (`tools.searxng.base_url`), and Basher only ever *probes* it.
//! 2. **Managed** — Basher installs and runs its own instance
//!    (`tools.searxng.managed`): this module.
//!
//! The managed path is deliberately the same shape as the Open Terminal
//! sidecar (DC-014): a private `uv`, a pinned upstream revision, a
//! dynamically allocated port on `127.0.0.1`, a runtime state file, a
//! health-check loop, reuse of a healthy instance, and teardown that ends the
//! whole process tree (SIGTERM to the group on unix; the walked tree on
//! Windows, where a child does not die with its parent).
//! It is deliberately **not** docker: one install path, no daemon, no root,
//! a private Python environment instead of a container runtime (≈165 MB
//! for the instance itself; ≈450 MB total including uv and its caches).
//!
//! The install is a source checkout (never PyPI: the `searxng` name there
//! belongs to an unrelated package) unpacked from GitHub's archive tarball
//! at a pinned commit, plus a `uv`-managed venv; the server is the upstream
//! `granian` WSGI server, exactly as the official container runs it. No
//! `git`, no build backend, no `pip install .`, no npm and no
//! `make data.all`: the data JSONs are committed in the source tree, and
//! [`version_frozen_source`] removes upstream's `git` call at import time.
//!
//! The manager takes explicit paths ([`SearxngSidecar::with_paths`]) so
//! unit tests never touch the real home directory.

use crate::i18n::{t, ta};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::AppError;

use super::{
    free_port, generate_api_key_random, open_log_file, pid_alive, python_env, terminate_group,
    terminate_pid, uv,
};

/// The pinned upstream revision Basher installs (single source of truth).
///
/// Upstream publishes no tags and no releases, so the pin is a commit SHA —
/// bumped deliberately, never automatically.
pub const SEARXNG_PIN: &str = "57ff753ad416b7bf27e59d72ae8c7cac93b56be4";

/// The Python version the managed virtualenv is built with. `uv` downloads a
/// private CPython when the host has none, so the host needs no Python.
const SEARXNG_PYTHON: &str = "3.12";

/// How long a fresh instance has to become healthy. The first start
/// downloads the source (≈7 MB), a CPython runtime and the dependency set,
/// so this is generous.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(300);

/// Interval between health probes while waiting for a fresh instance.
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Per-probe budget for the startup health-check loop.
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Budget for the "is the saved instance still alive?" probe on relaunch.
const REUSE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Process-wide SearXNG lifecycle lock (the same reasoning as the Open
/// Terminal sidecar's: the wizard's install thread and a later agent turn
/// must never spawn two instances).
static SEARXNG_LOCK: Mutex<()> = Mutex::new(());

/// Acquire the process-wide lock, recovering from poisoning (the state file
/// is the source of truth, so proceeding is safe).
fn searxng_lock() -> MutexGuard<'static, ()> {
    match SEARXNG_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The short pin used in messages ("57ff753ad416").
#[must_use]
pub fn short_pin() -> &'static str {
    let end = SEARXNG_PIN.len().min(12);
    &SEARXNG_PIN[..end]
}

/// The upstream source tarball for the pinned revision.
#[must_use]
pub fn tarball_url() -> String {
    format!("https://github.com/searxng/searxng/archive/{SEARXNG_PIN}.tar.gz")
}

/// The paths a SearXNG manager works with.
#[derive(Debug, Clone)]
pub struct SearxngPaths {
    /// Basher-private `uv` installation directory (shared with the Open
    /// Terminal sidecar).
    pub uv_dir: PathBuf,
    /// The install root: `src/`, `venv/`, `etc/` and the pin marker live here.
    pub install_root: PathBuf,
    /// Runtime state file (`searxng.json`).
    pub state_file: PathBuf,
    /// Log file for the server process's stdout/stderr.
    pub log_file: PathBuf,
}

impl SearxngPaths {
    /// The real paths: `uv` in `~/.local/share/basher/uv/`, the install in
    /// `~/.local/state/basher/searxng/`, state in
    /// `~/.config/basher/searxng.json`, logs in
    /// `~/.local/state/basher/searxng.log`.
    #[must_use]
    pub fn default_dirs() -> Option<Self> {
        let state_root = crate::config::state_dir()?;
        Some(Self {
            uv_dir: crate::config::data_dir()?.join("uv"),
            install_root: state_root.join("searxng"),
            state_file: crate::config::config_dir()?.join("searxng.json"),
            log_file: state_root.join("searxng.log"),
        })
    }

    /// Explicit paths (used by tests with temp directories).
    #[cfg(test)]
    #[must_use]
    pub fn for_dirs(
        uv_dir: PathBuf,
        install_root: PathBuf,
        state_file: PathBuf,
        log_file: PathBuf,
    ) -> Self {
        Self {
            uv_dir,
            install_root,
            state_file,
            log_file,
        }
    }
}

/// Information about a running (or freshly started) SearXNG instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearxngInfo {
    pub pid: u32,
    pub port: u16,
    /// The pinned revision this instance runs.
    pub version: String,
}

impl SearxngInfo {
    /// The base URL the `web_search` tool talks to.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// A stage of the SearXNG (re)start, for progress reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearxngStage {
    /// `uv` is being ensured (downloaded on first run).
    Uv,
    /// The pinned source tarball is being downloaded.
    Download,
    /// The source tree is being unpacked.
    Extract,
    /// The virtualenv is being created (downloads CPython on first run).
    Environment,
    /// The dependency set is being installed.
    Dependencies,
    /// The server is starting.
    Starting,
    /// The instance is healthy and usable.
    Ready,
    /// The install/start failed; the report's detail carries the reason.
    Failed,
}

impl SearxngStage {
    /// A short human label for the stage (progress lines and the wizard).
    #[must_use]
    pub fn label(self) -> String {
        t(match self {
            Self::Uv => "sidecar-searxng-stage-uv",
            Self::Download => "sidecar-searxng-stage-download",
            Self::Extract => "sidecar-searxng-stage-extract",
            Self::Environment => "sidecar-searxng-stage-environment",
            Self::Dependencies => "sidecar-searxng-stage-dependencies",
            Self::Starting => "sidecar-searxng-stage-starting",
            Self::Ready => "sidecar-searxng-stage-ready",
            Self::Failed => "sidecar-searxng-stage-failed",
        })
    }
}

/// A progress report from [`SearxngSidecar::ensure_running_with_progress`].
#[derive(Debug, Clone)]
pub struct SearxngProgress {
    /// The stage being entered.
    pub stage: SearxngStage,
    /// Human-readable detail ("installing dependencies…", "running on port 43695").
    pub detail: String,
}

/// The runtime state persisted to `searxng.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearxngState {
    pub pid: u32,
    pub port: u16,
    pub version: String,
    pub started_at: String,
}

/// One install command: a label for progress plus the program and arguments.
///
/// Pure data so the exact command line can be unit-tested and shown to the
/// user before anything runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallStep {
    /// Shown while the step runs ("downloading the SearXNG source…").
    pub label: String,
    /// The absolute program path (or a bare name resolved on `PATH`).
    pub program: String,
    /// The arguments, in order.
    pub args: Vec<String>,
}

impl InstallStep {
    /// The command as the user would type it.
    #[must_use]
    pub fn display(&self) -> String {
        let mut line = self.program.clone();
        for arg in &self.args {
            line.push(' ');
            if arg.contains(' ') {
                line.push('"');
                line.push_str(arg);
                line.push('"');
            } else {
                line.push_str(arg);
            }
        }
        line
    }
}

/// The install root's `src` directory (the upstream source tree).
#[must_use]
pub fn src_dir(install_root: &Path) -> PathBuf {
    install_root.join("src")
}

/// The install root's `venv` directory.
#[must_use]
pub fn venv_dir(install_root: &Path) -> PathBuf {
    install_root.join("venv")
}

/// The `granian` executable inside the managed virtualenv
/// (`venv/bin/granian` on unix, `venv\Scripts\granian.exe` on Windows).
#[must_use]
pub fn granian_binary(install_root: &Path) -> PathBuf {
    uv::venv_tool(&venv_dir(install_root), "granian")
}

/// The settings directory (`SEARXNG_SETTINGS_PATH`); `settings.yml` lives in it.
#[must_use]
pub fn settings_dir(install_root: &Path) -> PathBuf {
    install_root.join("etc")
}

/// The managed `settings.yml`.
#[must_use]
pub fn settings_path(install_root: &Path) -> PathBuf {
    settings_dir(install_root).join("settings.yml")
}

/// The instance's private temp directory (its `TMPDIR`): SearXNG's sqlite
/// caches land here instead of the system temp dir.
#[must_use]
pub fn tmp_dir(install_root: &Path) -> PathBuf {
    install_root.join("tmp")
}

/// The downloaded source tarball.
#[must_use]
pub fn tarball_path(install_root: &Path) -> PathBuf {
    install_root.join(format!("searxng-{}.tar.gz", short_pin()))
}

/// The pin marker written last by a successful install.
#[must_use]
pub fn pin_marker(install_root: &Path) -> PathBuf {
    install_root.join("pin")
}

/// The pinned revision of a finished install, if any.
#[must_use]
pub fn installed_pin(install_root: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(pin_marker(install_root)).ok()?;
    let trimmed = raw.trim().to_owned();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Whether a complete install of the pinned revision is present.
#[must_use]
pub fn is_installed(install_root: &Path) -> bool {
    installed_pin(install_root).as_deref() == Some(SEARXNG_PIN)
        && src_dir(install_root)
            .join("searx")
            .join("webapp.py")
            .is_file()
        && granian_binary(install_root).is_file()
        && settings_path(install_root).is_file()
}

/// The `version_frozen.py` source: the file upstream's own `searx/version.py
/// freeze` generates.
///
/// Writing it removes the `git` dependency completely — upstream
/// `searx/version.py` runs `git` at import time and does not catch the
/// `FileNotFoundError` a git-less machine raises.
#[must_use]
pub fn version_frozen_source() -> String {
    let version = format!("{}-basher", short_pin());
    format!(
        "# SPDX-License-Identifier: AGPL-3.0-or-later\n\
         # pylint: disable=missing-module-docstring\n\
         # Generated by Basher (DC-037) so `searx.version` never shells out to git.\n\
         \n\
         VERSION_STRING = \"{version}\"\n\
         VERSION_TAG = \"{version}\"\n\
         DOCKER_TAG = \"{version}\"\n\
         GIT_URL = \"https://github.com/searxng/searxng\"\n\
         GIT_BRANCH = \"master\"\n"
    )
}

/// The `secret_key` of an existing `settings.yml`, when it carries one.
///
/// Used to refresh the file on every start without invalidating sessions: a
/// missing file, the shipped placeholder (`ultrasecretkey`), an empty value,
/// or an unreadable file yields `None`, and the caller generates a fresh one.
#[must_use]
fn existing_secret(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("secret_key:")?;
        let value = rest.trim().trim_matches('"').trim();
        (!value.is_empty() && value != "ultrasecretkey").then(|| value.to_owned())
    })
}

/// The managed `settings.yml`: upstream defaults, the JSON API the
/// `web_search` tool speaks, and the knobs that matter to an agent — a small
/// high-signal engine set, bounded search latency, and no autocomplete,
/// metrics, or other outbound calls.
///
/// Every value here follows upstream's own settings.yml (checked against the
/// pinned revision) and is re-applied on every start, so this function is the
/// instance's effective configuration.
#[must_use]
pub fn settings_yaml(secret_key: &str) -> String {
    format!(
        r##"# Basher-managed SearXNG instance (DC-037).
#
# Basher owns this file: it is rewritten on every start (the secret_key is
# carried over). To run your own configuration instead, use the "Connect to
# an instance…" option in the web-search setup and point Basher at it.
#
# Tuned for the agent's web_search tool: JSON output, a small high-signal
# engine set, bounded latency, and no outbound calls beyond the engines.

use_default_settings:
  engines:
    keep_only:
      # General web (the only category a plain search queries)
      - brave
      - startpage
      - duckduckgo
      - wikipedia
      - wikidata
      # Developer docs, code and Q&A
      - github
      - stackoverflow
      - askubuntu
      - superuser
      - mdn
      - mankier
      - pypi
      # Research
      - arxiv
      # News
      - brave.news
      - duckduckgo news

general:
  debug: false
  instance_name: "Basher web search"
  # No /metrics endpoint and no stats: a private, single-user instance.
  enable_metrics: false

search:
  safe_search: 0
  # The agent needs no autocomplete, and blank keeps every call on-instance.
  autocomplete: ""
  favicon_resolver: ""
  # `json` is what the web_search tool speaks; `html` keeps the instance
  # browsable at http://127.0.0.1:<port>/.
  formats:
    - html
    - json
  # A failing engine comes back sooner than upstream's 5s / 120s.
  ban_time_on_fail: 3
  max_ban_time_on_fail: 60

outgoing:
  # A search returns when every engine has answered or timed out, so the
  # per-engine timeout is the agent's worst-case search latency.
  request_timeout: 2.5
  max_request_timeout: 5.0

server:
  bind_address: "127.0.0.1"
  limiter: false
  public_instance: false
  image_proxy: false
  secret_key: "{secret_key}"

# No `plugins:` key on purpose: SearXNG REPLACES the whole plugin block
# instead of merging it (`settings_loader.update_settings`), so a partial
# block would silently unload every plugin it does not list. The upstream
# defaults are already right for a headless JSON client.
"##,
        secret_key = secret_key
    )
}

/// The step that downloads the pinned source tarball.
#[must_use]
pub fn download_step(install_root: &Path) -> InstallStep {
    InstallStep {
        label: t("sidecar-searxng-step-download"),
        program: "curl".to_owned(),
        args: vec![
            "-LsSf".to_owned(),
            tarball_url(),
            "-o".to_owned(),
            tarball_path(install_root).display().to_string(),
        ],
    }
}

/// The step that creates the virtualenv (`uv` downloads CPython if needed).
#[must_use]
pub fn venv_step(uv_binary: &Path, install_root: &Path) -> InstallStep {
    InstallStep {
        label: t("sidecar-searxng-step-venv"),
        program: uv_binary.display().to_string(),
        args: vec![
            "venv".to_owned(),
            "--python".to_owned(),
            SEARXNG_PYTHON.to_owned(),
            venv_dir(install_root).display().to_string(),
        ],
    }
}

/// The step that installs the dependency set (upstream's own requirement
/// files: the app plus the `granian` server).
#[must_use]
pub fn deps_step(uv_binary: &Path, install_root: &Path) -> InstallStep {
    let src = src_dir(install_root);
    let venv_python = uv::venv_tool(&venv_dir(install_root), "python");
    InstallStep {
        label: t("sidecar-searxng-step-deps"),
        program: uv_binary.display().to_string(),
        args: vec![
            "pip".to_owned(),
            "install".to_owned(),
            "--python".to_owned(),
            venv_python.display().to_string(),
            "--requirements".to_owned(),
            src.join("requirements.txt").display().to_string(),
            "--requirements".to_owned(),
            src.join("requirements-server.txt").display().to_string(),
        ],
    }
}

/// Every install step, in order (the wizard shows exactly these lines).
#[must_use]
pub fn install_steps(uv_binary: &Path, install_root: &Path) -> Vec<InstallStep> {
    vec![
        download_step(install_root),
        venv_step(uv_binary, install_root),
        deps_step(uv_binary, install_root),
    ]
}

/// The environment the server runs with: the settings path (explicitly
/// disabling the `/etc/searxng` fallback), the source tree on `PYTHONPATH`,
/// and a process name for `ps`.
#[must_use]
pub fn server_env(install_root: &Path) -> Vec<(String, String)> {
    vec![
        (
            "SEARXNG_SETTINGS_PATH".to_owned(),
            settings_dir(install_root).display().to_string(),
        ),
        ("SEARXNG_DISABLE_ETC_SETTINGS".to_owned(), "1".to_owned()),
        (
            "PYTHONPATH".to_owned(),
            src_dir(install_root).display().to_string(),
        ),
        ("GRANIAN_PROCESS_NAME".to_owned(), "searxng".to_owned()),
        ("GRANIAN_HOST".to_owned(), "127.0.0.1".to_owned()),
        ("GRANIAN_WEBSOCKETS".to_owned(), "false".to_owned()),
        // SearXNG's sqlite caches (engine data, engines list) are hard-coded
        // to `tempfile.gettempdir()`. Point that at our own directory so a
        // managed instance never litters the system temp dir, and its caches
        // die with the install root. All three names are set: unix Python
        // reads `TMPDIR`, Windows Python reads `TEMP`/`TMP` (and falls back to
        // the Windows directory when none is set).
        (
            "TMPDIR".to_owned(),
            tmp_dir(install_root).display().to_string(),
        ),
        (
            "TEMP".to_owned(),
            tmp_dir(install_root).display().to_string(),
        ),
        (
            "TMP".to_owned(),
            tmp_dir(install_root).display().to_string(),
        ),
    ]
}

/// The server program and arguments: the upstream `granian` WSGI server
/// serving SearXNG's Flask app, exactly as the official container does.
///
/// `--interface wsgi` is mandatory — granian defaults to RSGI — and a single
/// worker keeps the memory footprint at its lowest.
#[must_use]
pub fn server_command(install_root: &Path, port: u16) -> (PathBuf, Vec<String>) {
    (
        granian_binary(install_root),
        vec![
            "--interface".to_owned(),
            "wsgi".to_owned(),
            "--host".to_owned(),
            "127.0.0.1".to_owned(),
            "--port".to_owned(),
            port.to_string(),
            "--workers".to_owned(),
            "1".to_owned(),
            "--no-ws".to_owned(),
            "searx.webapp:app".to_owned(),
        ],
    )
}

/// Pure reuse decision: reuse the saved instance only when it is healthy
/// *and* runs the pinned revision.
#[must_use]
pub fn should_reuse(healthy: bool, saved_version: &str) -> bool {
    healthy && saved_version == SEARXNG_PIN
}

/// The base URL the `web_search` tool should use, given the config and the
/// live managed instance (if any):
///
/// * web search off → `None`;
/// * connected → the configured `base_url`;
/// * managed → the live sidecar's URL (`None` until it is running, so the
///   tool is simply absent rather than pointed at a dead port).
#[must_use]
pub fn resolved_base_url(cfg: &Config, live: Option<&SearxngInfo>) -> Option<String> {
    let searxng = &cfg.tools.searxng;
    if !searxng.enabled {
        return None;
    }
    if searxng.managed {
        return live.map(SearxngInfo::base_url);
    }
    searxng.base_url.clone()
}

/// Unpack the pinned source tarball so `searx/` lands directly in `src_dir`.
///
/// The archive's single top-level directory (`searxng-<sha>/`) is dropped.
/// `Entry::unpack_in` refuses paths that would escape the staging directory,
/// so a malformed archive cannot write outside it.
pub fn extract_tarball(tarball: &Path, install_root: &Path) -> Result<(), AppError> {
    let file = std::fs::File::open(tarball).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "searxng-could-not-open-the-downloaded-archive-err",
            &[
                ("arg1", format!("{}", tarball.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);

    let staging = install_root.join(".extract");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "searxng-could-not-create-err",
            &[
                ("arg1", format!("{}", staging.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;

    let entries = archive.entries().map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "searxng-the-downloaded-archive-is-invalid-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    for entry in entries {
        let mut entry = entry.map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "searxng-the-downloaded-archive-is-invalid-err-2",
                &[("err", format!("{err}"))],
            ))
        })?;
        entry.unpack_in(&staging).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "searxng-could-not-unpack-the-archive-into-err",
                &[
                    ("arg1", format!("{}", staging.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;
    }

    let inner = staging.join(format!("searxng-{SEARXNG_PIN}"));
    if !inner.join("searx").join("webapp.py").is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(AppError::Sidecar(crate::i18n::ta(
            "searxng-the-downloaded-archive-did-not-contain-the",
            &[("arg1", format!("{}", inner.display()))],
        )));
    }

    let dest = src_dir(install_root);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&inner, &dest).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "searxng-could-not-move-the-source-tree-into",
            &[
                ("arg1", format!("{}", dest.display())),
                ("err", format!("{err}")),
            ],
        ))
    })?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

/// Manages the SearXNG sidecar lifecycle.
#[derive(Debug, Clone)]
pub struct SearxngSidecar {
    paths: SearxngPaths,
}

impl SearxngSidecar {
    /// A manager with the real paths; `None` when a home directory is not
    /// resolvable.
    #[must_use]
    pub fn new() -> Option<Self> {
        Some(Self {
            paths: SearxngPaths::default_dirs()?,
        })
    }

    /// A manager with explicit paths (tests use temp directories).
    #[cfg(test)]
    #[must_use]
    pub fn with_paths(paths: SearxngPaths) -> Self {
        Self { paths }
    }

    /// The paths this manager works with.
    #[cfg(test)]
    #[must_use]
    pub fn paths(&self) -> &SearxngPaths {
        &self.paths
    }

    /// Ensure a managed instance is running, without progress reporting.
    pub fn ensure_running(&self) -> Result<SearxngInfo, AppError> {
        fn noop(_: SearxngProgress) {}
        self.ensure_running_with_progress(&noop)
    }

    /// Ensure a managed instance is running, reporting each stage transition
    /// through `report` (called on the calling thread).
    ///
    /// Reuses a healthy instance of the pinned revision; otherwise installs
    /// (if needed) and starts a fresh one on a dynamically allocated port —
    /// a port collision is therefore impossible.
    pub fn ensure_running_with_progress(
        &self,
        report: &(dyn Fn(SearxngProgress) + Send + Sync),
    ) -> Result<SearxngInfo, AppError> {
        let _lock = searxng_lock();
        if let Some(state) = load_state(&self.paths.state_file) {
            let healthy = health_check(state.port, REUSE_PROBE_TIMEOUT);
            if should_reuse(healthy, &state.version) {
                // The reused instance may be adopted (reparented to launchd
                // after a previous Basher died) — record it so the RAM badge
                // counts it (card 160).
                crate::hud::ram::register_managed("searxng", state.pid);
                report(SearxngProgress {
                    stage: SearxngStage::Ready,
                    detail: ta(
                        "sidecar-searxng-running",
                        &[("port", state.port.to_string())],
                    ),
                });
                return Ok(SearxngInfo {
                    pid: state.pid,
                    port: state.port,
                    version: state.version,
                });
            }
            // Stale state: stop the old process (if alive) and clear the file.
            self.stop_saved(state.pid);
            let _ = std::fs::remove_file(&self.paths.state_file);
        }
        self.start_fresh_with_progress(report)
    }

    /// Best-effort pre-check: the saved instance when it is already healthy
    /// and runs the pinned revision. Callers use this to skip a "starting…"
    /// notice without taking the lifecycle lock.
    #[must_use]
    /// The recorded instance from the state file, with **no** health probe
    /// (task 047): the UI thread needs a base URL to *offer*, not a verdict,
    /// and a probe there froze the screen for `REUSE_PROBE_TIMEOUT` whenever
    /// the port was filtered. [`SearxngSidecar::healthy_instance`] is the
    /// probing variant, for the paths that genuinely need a verdict.
    pub fn recorded_instance(&self) -> Option<SearxngInfo> {
        let state = load_state(&self.paths.state_file)?;
        Some(SearxngInfo {
            pid: state.pid,
            port: state.port,
            version: state.version,
        })
    }

    /// The recorded instance, verified healthy and still on the pinned
    /// version.
    #[must_use]
    pub fn healthy_instance(&self) -> Option<SearxngInfo> {
        let state = load_state(&self.paths.state_file)?;
        if !should_reuse(
            health_check(state.port, REUSE_PROBE_TIMEOUT),
            &state.version,
        ) {
            return None;
        }
        Some(SearxngInfo {
            pid: state.pid,
            port: state.port,
            version: state.version,
        })
    }

    /// Stop the saved instance (SIGTERM to its process group) and remove the
    /// state file. Best-effort: failures are logged, never fatal.
    pub fn terminate(&self) {
        if let Some(state) = load_state(&self.paths.state_file) {
            self.stop_saved(state.pid);
        }
        if let Err(err) = std::fs::remove_file(&self.paths.state_file) {
            eprintln!("[basher:searxng] failed to remove state file: {err}");
        }
    }

    /// Stop the instance's process tree, then the process itself.
    ///
    /// On unix the server is spawned as its own process group leader, so the
    /// group signal also reaches the workers `granian` forks; on Windows the
    /// group is meaningless and the tree walk does that job — nothing is left
    /// behind when Basher exits.
    fn stop_saved(&self, pid: u32) {
        crate::hud::ram::unregister_managed("searxng");
        if !pid_alive(pid) {
            return;
        }
        if let Err(err) = terminate_group(pid) {
            eprintln!("[basher:searxng] failed to stop the process group {pid}: {err}");
        }
        if let Err(err) = terminate_pid(pid) {
            eprintln!("[basher:searxng] failed to stop pid {pid}: {err}");
        }
    }

    /// Install (when needed) and start a fresh managed instance.
    fn start_fresh_with_progress(
        &self,
        report: &(dyn Fn(SearxngProgress) + Send + Sync),
    ) -> Result<SearxngInfo, AppError> {
        let fail = |err: AppError| {
            report(SearxngProgress {
                stage: SearxngStage::Failed,
                detail: err.to_string(),
            });
            err
        };

        self.ensure_installed(report).map_err(fail)?;

        report(SearxngProgress {
            stage: SearxngStage::Starting,
            detail: t("sidecar-searxng-starting"),
        });
        let port = free_port().map_err(fail)?;
        let (program, args) = server_command(&self.paths.install_root, port);

        let (stdout, stderr) = match open_log_file(&self.paths.log_file) {
            Some(file) => (
                std::process::Stdio::from(file.try_clone().map_err(AppError::Io).map_err(fail)?),
                std::process::Stdio::from(file),
            ),
            None => (std::process::Stdio::null(), std::process::Stdio::null()),
        };
        let mut command = std::process::Command::new(&program);
        command
            .args(&args)
            .current_dir(src_dir(&self.paths.install_root))
            .envs(server_env(&self.paths.install_root))
            // Its stdout is our log file: UTF-8, like every Python child.
            .envs(python_env())
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Own process group: SIGTERM reaches granian's worker children.
            command.process_group(0);
        }
        let child = command.spawn().map_err(|err| {
            AppError::Sidecar(ta(
                "sidecar-searxng-start-failed",
                &[
                    ("program", program.display().to_string()),
                    ("err", err.to_string()),
                ],
            ))
        });
        let child = child.map_err(fail)?;
        let pid = child.id();
        // Dropping the `Child` handle does not kill the process: the instance
        // is intentionally detached and lives until Basher stops it.

        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if health_check(port, HEALTH_PROBE_TIMEOUT) {
                break;
            }
            if !pid_alive(pid) {
                return Err(fail(AppError::Sidecar(ta(
                    "sidecar-searxng-exited",
                    &[("log", self.paths.log_file.display().to_string())],
                ))));
            }
            if Instant::now() >= deadline {
                self.stop_saved(pid);
                return Err(fail(AppError::Sidecar(ta(
                    "sidecar-searxng-unhealthy",
                    &[
                        ("secs", STARTUP_TIMEOUT.as_secs().to_string()),
                        ("log", self.paths.log_file.display().to_string()),
                    ],
                ))));
            }
            std::thread::sleep(HEALTH_POLL_INTERVAL);
        }

        let info = SearxngInfo {
            pid,
            port,
            version: SEARXNG_PIN.to_owned(),
        };
        save_state(
            &self.paths.state_file,
            &SearxngState {
                pid: info.pid,
                port: info.port,
                version: info.version.clone(),
                started_at: chrono::Utc::now().to_rfc3339(),
            },
        )
        .map_err(fail)?;
        report(SearxngProgress {
            stage: SearxngStage::Ready,
            detail: ta("sidecar-searxng-running", &[("port", port.to_string())]),
        });
        Ok(info)
    }

    /// Bring the install on disk up to the pinned revision: `uv`, the source
    /// tree, the virtualenv, the dependencies, and the two generated files.
    /// Each step is idempotent, so an interrupted install resumes.
    fn ensure_installed(
        &self,
        report: &(dyn Fn(SearxngProgress) + Send + Sync),
    ) -> Result<(), AppError> {
        let root = &self.paths.install_root;

        // A different (or missing) pin means the old tree cannot be trusted:
        // the whole private install root goes (it also clears the docker-era
        // leftovers of the pre-038 wizard, which lived in this same folder).
        if installed_pin(root).as_deref() != Some(SEARXNG_PIN) {
            let _ = std::fs::remove_dir_all(root);
        }
        std::fs::create_dir_all(root)?;

        report(SearxngProgress {
            stage: SearxngStage::Uv,
            detail: t("sidecar-searxng-installing-uv"),
        });
        uv::ensure_uv(&self.paths.uv_dir)?;
        let uv_binary = uv::uv_binary(&self.paths.uv_dir);

        let tarball = tarball_path(root);
        let downloaded =
            tarball.is_file() && std::fs::metadata(&tarball).is_ok_and(|m| m.len() > 0);
        if !downloaded {
            let step = download_step(root);
            report(SearxngProgress {
                stage: SearxngStage::Download,
                detail: step.label.to_owned(),
            });
            run_step(&step, root)?;
        }

        if !src_dir(root).join("searx").join("webapp.py").is_file() {
            report(SearxngProgress {
                stage: SearxngStage::Extract,
                detail: t("sidecar-searxng-step-extract"),
            });
            extract_tarball(&tarball, root)?;
        }

        if !granian_binary(root).is_file() {
            let step = venv_step(&uv_binary, root);
            report(SearxngProgress {
                stage: SearxngStage::Environment,
                detail: step.label.to_owned(),
            });
            run_step(&step, root)?;

            let step = deps_step(&uv_binary, root);
            report(SearxngProgress {
                stage: SearxngStage::Dependencies,
                detail: step.label.to_owned(),
            });
            run_step(&step, root)?;
        }

        // The generated files: `version_frozen.py` (it pins the revision the
        // server reports) and `settings.yml`. Both belong to Basher and are
        // rewritten on every start, so the instance always runs the settings
        // this build intends — a file left in place would silently keep an
        // older engine set or timeout. The `secret_key` is carried over so a
        // restart does not invalidate anything holding a session.
        let version_file = src_dir(root).join("searx").join("version_frozen.py");
        std::fs::write(&version_file, version_frozen_source()).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "searxng-could-not-write-err",
                &[
                    ("arg1", format!("{}", version_file.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;

        let settings = settings_path(root);
        if let Some(parent) = settings.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let secret = existing_secret(&settings)
            .unwrap_or_else(|| generate_api_key_random().unwrap_or_else(|_| "basher".to_owned()));
        std::fs::write(&settings, settings_yaml(&secret)).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "searxng-could-not-write-err-2",
                &[
                    ("arg1", format!("{}", settings.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;

        // The server's `TMPDIR` (see `server_env`): SearXNG's caches go here.
        std::fs::create_dir_all(tmp_dir(root))?;

        std::fs::write(pin_marker(root), format!("{SEARXNG_PIN}\n")).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "searxng-could-not-write-err-3",
                &[
                    ("arg1", format!("{}", pin_marker(root).display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;
        Ok(())
    }
}

/// Run one install step, capturing its output (never the terminal's) so a
/// failure can quote the tail of what the command said.
fn run_step(step: &InstallStep, cwd: &Path) -> Result<(), AppError> {
    let output = std::process::Command::new(&step.program)
        .args(&step.args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::Sidecar(ta(
                "sidecar-searxng-tool-missing",
                &[("tool", step.program.clone())],
            )));
        }
        Err(err) => {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "searxng-could-not-run-err",
                &[
                    ("arg1", format!("{}", step.program)),
                    ("err", format!("{err}")),
                ],
            )));
        }
    };
    if !output.status.success() {
        return Err(AppError::Sidecar(crate::i18n::ta(
            "searxng-exited-with",
            &[
                ("arg1", format!("{}", step.label)),
                ("arg2", format!("{}", step.display())),
                ("arg3", format!("{}", output.status)),
                ("arg4", format!("{}", uv::output_tail(&output))),
            ],
        )));
    }
    Ok(())
}

/// Probe the instance's `GET /healthz` liveness endpoint (upstream answers
/// `OK` as soon as the WSGI app is serving).
fn health_check(port: u16, timeout: Duration) -> bool {
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(500))
        .build()
        .unwrap_or_default();
    let url = format!("http://127.0.0.1:{port}/healthz");
    client
        .get(url)
        .send()
        .is_ok_and(|response| response.status().is_success())
}

/// Load the state file; `None` when it is missing or unreadable/malformed
/// (a corrupt state file is treated as "no instance", never fatal).
#[must_use]
pub fn load_state(path: &Path) -> Option<SearxngState> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Save the state file as pretty JSON, creating the parent directory.
pub fn save_state(path: &Path, state: &SearxngState) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "searxng-failed-to-serialize-the-searxng-state-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    std::fs::write(path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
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

    fn test_sidecar(name: &str) -> (SearxngSidecar, PathBuf) {
        let dir = temp_dir(name);
        let paths = SearxngPaths::for_dirs(
            dir.join("uv"),
            dir.join("searxng"),
            dir.join("searxng.json"),
            dir.join("searxng.log"),
        );
        (SearxngSidecar::with_paths(paths), dir)
    }

    #[test]
    fn tarball_url_is_the_pinned_archive() {
        let url = tarball_url();
        assert!(url.starts_with("https://github.com/searxng/searxng/archive/"));
        assert!(url.ends_with(&format!("{SEARXNG_PIN}.tar.gz")));
        assert_eq!(short_pin().len(), 12);
    }

    #[test]
    fn default_paths_live_under_basher() {
        let paths = SearxngPaths::default_dirs().expect("home dir");
        assert!(paths.uv_dir.ends_with("basher/uv"));
        assert!(paths.install_root.ends_with("basher/searxng"));
        assert!(paths.state_file.ends_with("basher/searxng.json"));
        assert!(paths.log_file.ends_with("basher/searxng.log"));
    }

    #[test]
    fn install_uses_uv_and_the_upstream_requirements() {
        let root = PathBuf::from("/tmp/root");
        let uv = PathBuf::from("/tmp/uv/uv");
        let steps = install_steps(&uv, &root);
        assert_eq!(steps.len(), 3);
        // Arguments are a command line, so they are compared as paths: a
        // string comparison would pin the platform's separator (card 114).
        let has = |args: &[String], path: &Path| args.iter().any(|arg| Path::new(arg) == path);

        // 1. curl downloads the pinned tarball.
        assert_eq!(steps[0].program, "curl");
        assert!(steps[0].display().contains(&tarball_url()));
        assert!(steps[0].args.contains(&"-LsSf".to_owned()));

        // 2. uv builds the venv with the pinned Python.
        assert_eq!(PathBuf::from(&steps[1].program), uv);
        assert_eq!(steps[1].args[0], "venv");
        assert!(steps[1].args.contains(&SEARXNG_PYTHON.to_owned()));
        assert!(has(&steps[1].args, &venv_dir(&root)));

        // 3. uv installs BOTH upstream requirement files into that venv.
        assert_eq!(steps[2].args[0], "pip");
        assert!(has(
            &steps[2].args,
            &src_dir(&root).join("requirements.txt")
        ));
        assert!(has(
            &steps[2].args,
            &src_dir(&root).join("requirements-server.txt")
        ));
        assert!(has(
            &steps[2].args,
            &uv::venv_tool(&venv_dir(&root), "python")
        ));
        // No docker, no git, no pip install of the project itself.
        let all = steps.iter().map(InstallStep::display).collect::<Vec<_>>();
        let all = all.join("\n");
        assert!(!all.contains("docker"), "steps were: {all}");
        assert!(!all.contains("git "), "steps were: {all}");
        assert!(!all.contains("pip install ."), "steps were: {all}");
    }

    #[test]
    fn display_quotes_arguments_with_spaces() {
        let step = InstallStep {
            label: "l".to_owned(),
            program: "curl".to_owned(),
            args: vec!["a b".to_owned(), "c".to_owned()],
        };
        assert_eq!(step.display(), "curl \"a b\" c");
    }

    #[test]
    fn server_command_is_granian_wsgi_on_the_given_port() {
        let root = PathBuf::from("/tmp/root");
        let (program, args) = server_command(&root, 45678);
        assert_eq!(program, granian_binary(&root));
        let joined = args.join(" ");
        // granian defaults to RSGI: the WSGI interface must be explicit.
        assert!(joined.contains("--interface wsgi"), "args: {joined}");
        assert!(joined.contains("--port 45678"), "args: {joined}");
        assert!(joined.contains("--workers 1"), "args: {joined}");
        assert!(joined.ends_with("searx.webapp:app"), "args: {joined}");
        assert!(joined.contains("--host 127.0.0.1"), "args: {joined}");
    }

    #[test]
    fn server_env_points_at_our_settings_and_source() {
        let root = PathBuf::from("/tmp/root");
        let env = server_env(&root);
        let find = |key: &str| {
            env.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        // Paths are compared as paths, not as display strings (card 114).
        assert_eq!(
            PathBuf::from(find("SEARXNG_SETTINGS_PATH")),
            settings_dir(&root)
        );
        assert_eq!(find("SEARXNG_DISABLE_ETC_SETTINGS"), "1");
        assert_eq!(PathBuf::from(find("PYTHONPATH")), src_dir(&root));
        assert_eq!(find("GRANIAN_PROCESS_NAME"), "searxng");
        assert_eq!(find("GRANIAN_WEBSOCKETS"), "false");
        // SearXNG's caches are hard-coded to the temp dir: keep them ours.
        // Unix reads TMPDIR, Windows reads TEMP/TMP — all three point at the
        // same private directory.
        assert_eq!(PathBuf::from(find("TMPDIR")), tmp_dir(&root));
        assert_eq!(PathBuf::from(find("TEMP")), tmp_dir(&root));
        assert_eq!(PathBuf::from(find("TMP")), tmp_dir(&root));
    }

    #[test]
    fn version_frozen_removes_the_git_dependency() {
        let source = version_frozen_source();
        for key in [
            "VERSION_STRING",
            "VERSION_TAG",
            "DOCKER_TAG",
            "GIT_URL",
            "GIT_BRANCH",
        ] {
            assert!(source.contains(key), "{key} missing from:\n{source}");
        }
        assert!(!source.contains("subprocess"), "must not shell out");
        assert!(source.contains(short_pin()));
    }

    #[test]
    fn settings_enable_the_json_api_without_a_limiter() {
        let yaml = settings_yaml("deadbeef");
        assert!(yaml.contains("use_default_settings:"));
        assert!(yaml.contains("    - json"));
        assert!(yaml.contains("    - html"));
        assert!(yaml.contains("limiter: false"));
        assert!(yaml.contains("public_instance: false"));
        assert!(yaml.contains("bind_address: \"127.0.0.1\""));
        assert!(yaml.contains("secret_key: \"deadbeef\""));
        assert!(!yaml.contains("redis"), "no limiter means no redis");
    }

    #[test]
    fn settings_curate_the_engine_set_for_an_agent() {
        let yaml = settings_yaml("s");
        assert!(
            yaml.contains("  engines:\n    keep_only:"),
            "an explicit allow-list:\n{yaml}"
        );
        for engine in [
            "brave",
            "duckduckgo",
            "wikipedia",
            "wikidata",
            "github",
            "stackoverflow",
            "mdn",
            "pypi",
            "arxiv",
        ] {
            assert!(
                yaml.contains(&format!("      - {engine}\n")),
                "keeps {engine}"
            );
        }
        // Engines that need Tor, an API key, or a public instance stay out.
        for dropped in ["ahmia", "torch", "kickass", "genius", "chefkoch", "google"] {
            assert!(
                !yaml.contains(&format!("      - {dropped}\n")),
                "drops {dropped}"
            );
        }
    }

    #[test]
    fn settings_bound_the_latency_and_drop_the_outbound_extras() {
        let yaml = settings_yaml("s");
        assert!(yaml.contains("request_timeout: 2.5"));
        assert!(yaml.contains("max_request_timeout: 5.0"));
        assert!(
            yaml.contains("enable_metrics: false"),
            "no /metrics endpoint"
        );
        assert!(
            yaml.contains("autocomplete: \"\""),
            "no external autocomplete calls"
        );
        assert!(yaml.contains("favicon_resolver: \"\""));
        assert!(yaml.contains("debug: false"));
        assert!(yaml.contains("safe_search: 0"));
        assert!(yaml.contains("ban_time_on_fail: 3"));
    }

    #[test]
    fn settings_never_replace_the_plugin_block() {
        // SearXNG *replaces* `plugins` instead of merging it, so a partial
        // block would silently unload every plugin it does not list.
        let yaml = settings_yaml("s");
        assert!(
            !yaml.lines().any(|line| line.starts_with("plugins:")),
            "the plugin block must stay inherited:\n{yaml}"
        );
    }

    #[test]
    fn existing_secret_is_carried_over_and_placeholders_are_not() {
        let dir = temp_dir("secret");
        let file = dir.join("settings.yml");
        assert_eq!(existing_secret(&file), None, "a missing file has no secret");

        std::fs::write(&file, "server:\n  secret_key: \"abc123\"\n").expect("write");
        assert_eq!(existing_secret(&file).as_deref(), Some("abc123"));

        std::fs::write(&file, "server:\n  secret_key: ultrasecretkey\n").expect("write");
        assert_eq!(
            existing_secret(&file),
            None,
            "the shipped placeholder is not a secret"
        );

        std::fs::write(&file, "server:\n  secret_key: \"\"\n").expect("write");
        assert_eq!(
            existing_secret(&file),
            None,
            "an empty secret is not a secret"
        );

        // The whole round trip: a refresh keeps the secret, a fresh file gets one.
        std::fs::write(&file, settings_yaml("keepme")).expect("write");
        assert_eq!(existing_secret(&file).as_deref(), Some("keepme"));
        assert_eq!(
            existing_secret(&dir.join("nope.yml")),
            None,
            "a new install generates its own"
        );
    }

    #[test]
    fn extract_tarball_unwraps_the_archive_directory() {
        let dir = temp_dir("extract");
        let tarball = dir.join("searxng.tar.gz");
        // A minimal archive shaped like GitHub's: one top-level directory.
        {
            let file = std::fs::File::create(&tarball).expect("create tarball");
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            let webapp = b"application = None\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(webapp.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    format!("searxng-{SEARXNG_PIN}/searx/webapp.py"),
                    &webapp[..],
                )
                .expect("append webapp");
            let readme = b"hi\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(readme.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    format!("searxng-{SEARXNG_PIN}/requirements.txt"),
                    &readme[..],
                )
                .expect("append requirements");
            builder
                .into_inner()
                .expect("finish tar")
                .finish()
                .expect("gzip");
        }

        extract_tarball(&tarball, &dir).expect("extract");
        assert!(dir.join("src").join("searx").join("webapp.py").is_file());
        assert!(dir.join("src").join("requirements.txt").is_file());
        // The staging directory is gone.
        assert!(!dir.join(".extract").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_tarball_rejects_a_wrong_archive() {
        let dir = temp_dir("extract-bad");
        let tarball = dir.join("bad.tar.gz");
        {
            let file = std::fs::File::create(&tarball).expect("create tarball");
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            let data = b"nope\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "other/file.txt", &data[..])
                .expect("append");
            builder
                .into_inner()
                .expect("finish tar")
                .finish()
                .expect("gzip");
        }
        assert!(extract_tarball(&tarball, &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_installed_requires_the_pin_marker_and_the_files() {
        let dir = temp_dir("installed");
        let root = dir.join("searxng");
        std::fs::create_dir_all(&root).expect("root");
        assert!(!is_installed(&root));

        std::fs::create_dir_all(src_dir(&root).join("searx")).expect("src");
        std::fs::write(src_dir(&root).join("searx").join("webapp.py"), "x").expect("webapp");
        std::fs::create_dir_all(
            granian_binary(&root)
                .parent()
                .expect("the venv's script directory"),
        )
        .expect("venv scripts");
        std::fs::write(granian_binary(&root), "x").expect("granian");
        std::fs::create_dir_all(settings_dir(&root)).expect("etc");
        std::fs::write(settings_path(&root), "x").expect("settings");
        // Still not installed: the pin marker is written last.
        assert!(!is_installed(&root));

        std::fs::write(pin_marker(&root), format!("{SEARXNG_PIN}\n")).expect("pin");
        assert!(is_installed(&root));

        // A stale pin is never reused.
        std::fs::write(
            pin_marker(&root),
            "0000000000000000000000000000000000000000\n",
        )
        .expect("pin");
        assert!(!is_installed(&root));
        assert_eq!(
            installed_pin(&root).as_deref(),
            Some("0000000000000000000000000000000000000000")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_reuse_only_when_healthy_and_pinned() {
        assert!(should_reuse(true, SEARXNG_PIN));
        assert!(!should_reuse(false, SEARXNG_PIN));
        assert!(!should_reuse(true, "deadbeef"));
    }

    #[test]
    fn resolved_base_url_follows_the_mode() {
        let mut cfg = Config::default();
        // Off.
        cfg.tools.searxng.enabled = false;
        assert_eq!(resolved_base_url(&cfg, None), None);

        // Connected: the configured URL, whatever the live sidecar says.
        cfg.tools.searxng.enabled = true;
        cfg.tools.searxng.managed = false;
        cfg.tools.searxng.base_url = Some("http://search.local:8888".to_owned());
        assert_eq!(
            resolved_base_url(&cfg, None).as_deref(),
            Some("http://search.local:8888")
        );

        // Managed without a live instance: no tool at all.
        cfg.tools.searxng.managed = true;
        assert_eq!(resolved_base_url(&cfg, None), None);

        // Managed with a live instance: its dynamic port.
        let info = SearxngInfo {
            pid: 1,
            port: 43111,
            version: SEARXNG_PIN.to_owned(),
        };
        assert_eq!(
            resolved_base_url(&cfg, Some(&info)).as_deref(),
            Some("http://127.0.0.1:43111")
        );
        assert_eq!(info.base_url(), "http://127.0.0.1:43111");
    }

    #[test]
    fn state_file_round_trip() {
        let (sidecar, dir) = test_sidecar("state-round-trip");
        let path = sidecar.paths().state_file.clone();
        let state = SearxngState {
            pid: 4242,
            port: 8123,
            version: SEARXNG_PIN.to_owned(),
            started_at: "2026-11-10T12:00:00+00:00".to_owned(),
        };
        save_state(&path, &state).expect("save");
        assert_eq!(load_state(&path).expect("load"), state);

        std::fs::write(&path, "{not json").expect("write");
        assert!(load_state(&path).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stub HTTP server answering every request with `200 OK` (enough for
    /// the `/healthz` liveness probe).
    fn http_stub() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = std::io::Read::read(&mut stream, &mut buffer);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        port
    }

    #[test]
    fn ensure_running_reports_ready_on_reuse() {
        let (sidecar, dir) = test_sidecar("reuse");
        let port = http_stub();
        save_state(
            &sidecar.paths().state_file,
            &SearxngState {
                pid: 1,
                port,
                version: SEARXNG_PIN.to_owned(),
                started_at: "now".to_owned(),
            },
        )
        .expect("save");

        let recorded: Arc<Mutex<Vec<(SearxngStage, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = recorded.clone();
        let report = |p: SearxngProgress| {
            if let Ok(mut entries) = sink.lock() {
                entries.push((p.stage, p.detail));
            }
        };
        let info = sidecar
            .ensure_running_with_progress(&report)
            .expect("ensure running");
        assert_eq!(info.port, port);
        assert_eq!(info.base_url(), format!("http://127.0.0.1:{port}"));

        let entries = recorded.lock().expect("not poisoned");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, SearxngStage::Ready);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn healthy_instance_is_none_without_a_healthy_state() {
        let (sidecar, dir) = test_sidecar("healthy-none");
        assert!(sidecar.healthy_instance().is_none());

        // A stale pin is not reused even when something answers on the port.
        save_state(
            &sidecar.paths().state_file,
            &SearxngState {
                pid: 1,
                port: http_stub(),
                version: "deadbeef".to_owned(),
                started_at: "now".to_owned(),
            },
        )
        .expect("save");
        assert!(sidecar.healthy_instance().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminate_removes_the_state_file() {
        let (sidecar, dir) = test_sidecar("terminate");
        // A pid that does not exist: `terminate_pid`/`terminate_group` treat
        // "no such process" as success, so the test process is never signalled.
        save_state(
            &sidecar.paths().state_file,
            &SearxngState {
                pid: i32::MAX as u32,
                port: 1,
                version: SEARXNG_PIN.to_owned(),
                started_at: "now".to_owned(),
            },
        )
        .expect("save");
        sidecar.terminate();
        assert!(!sidecar.paths().state_file.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_step_reports_a_missing_program() {
        let dir = temp_dir("run-step-missing");
        let step = InstallStep {
            label: "doing something…".to_owned(),
            program: "definitely-not-a-program-basher".to_owned(),
            args: vec![],
        };
        let err = run_step(&step, &dir).expect_err("must fail");
        let message = err.to_string();
        assert!(message.contains("was not found"), "message: {message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_step_quotes_the_failing_output() {
        let dir = temp_dir("run-step-fail");
        // The shell is the platform's: `sh` does not exist on Windows, so the
        // test asks `cmd` there. What is under test is `run_step` quoting a
        // failing program's output and exit code, not the shell's identity.
        #[cfg(windows)]
        let step = InstallStep {
            label: "failing…".to_owned(),
            program: "cmd".to_owned(),
            args: vec!["/C".to_owned(), "echo boom 1>&2 & exit 3".to_owned()],
        };
        #[cfg(not(windows))]
        let step = InstallStep {
            label: "failing…".to_owned(),
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), "echo boom >&2; exit 3".to_owned()],
        };
        let err = run_step(&step, &dir).expect_err("must fail");
        let message = err.to_string();
        assert!(message.contains("boom"), "message: {message}");
        // `ExitStatus` renders as "exit status: 3" on unix and
        // "exit code: 3" on Windows.
        #[cfg(windows)]
        assert!(message.contains("exit code: 3"), "message: {message}");
        #[cfg(not(windows))]
        assert!(message.contains("exit status: 3"), "message: {message}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real end-to-end install (network + ≈165 MB, no docker, no git, no
    /// root). Opt-in:
    ///
    /// ```text
    /// cargo test --bin basher searxng_real -- --ignored --nocapture
    /// ```
    ///
    /// It proves the whole recipe: `curl` + unpack + `uv venv` + upstream
    /// requirement files + `granian`, then `/healthz` and the JSON search
    /// API, then reuse of the healthy instance, then teardown.
    #[test]
    #[ignore = "downloads ~140 MB of packages and starts a real server"]
    fn searxng_real_install_and_search() {
        // The shared `uv` install (already present on any machine that ran
        // the Open Terminal sidecar); the SearXNG install goes to a
        // throwaway directory.
        let uv_dir = SearxngPaths::default_dirs().expect("home dir").uv_dir;
        let dir = temp_dir("searxng-real");
        let paths = SearxngPaths::for_dirs(
            uv_dir,
            dir.join("searxng"),
            dir.join("searxng.json"),
            dir.join("searxng.log"),
        );
        let sidecar = SearxngSidecar::with_paths(paths);

        let stages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = stages.clone();
        let report = move |p: SearxngProgress| {
            println!("[{:?}] {}", p.stage, p.detail);
            if let Ok(mut entries) = sink.lock() {
                entries.push(format!("{:?}", p.stage));
            }
        };
        let info = sidecar
            .ensure_running_with_progress(&report)
            .expect("the managed install must work");

        let http = reqwest::blocking::Client::new();
        let healthy = http
            .get(format!("{}/healthz", info.base_url()))
            .send()
            .expect("healthz request");
        assert_eq!(healthy.status().as_u16(), 200);
        assert_eq!(healthy.text().expect("body").trim(), "OK");

        // The JSON API — the thing the web_search tool speaks.
        let response = http
            .get(format!("{}/search", info.base_url()))
            .query(&[("q", "basher terminal"), ("format", "json")])
            .send()
            .expect("search request");
        assert_eq!(response.status().as_u16(), 200);
        let body: serde_json::Value = response.json().expect("search json");
        assert!(
            body.get("results").and_then(|v| v.as_array()).is_some(),
            "search must return a results array, got: {body}"
        );

        // A second call reuses the healthy instance (same port, no install).
        let again = sidecar.ensure_running().expect("reuse");
        assert_eq!(again.port, info.port);

        // And teardown really stops it. The listener is the honest check:
        // the spawned child is never reaped by this process, so it lingers
        // as a zombie and `pid_alive` keeps answering true.
        sidecar.terminate();
        assert!(!sidecar.paths().state_file.is_file());
        let start = Instant::now();
        while health_check(info.port, Duration::from_millis(300))
            && start.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        let still_serving = health_check(info.port, Duration::from_millis(300));
        // Clean up the install even when the assertion below fails.
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !still_serving,
            "the port must stop answering after terminate"
        );
    }
}
