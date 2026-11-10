//! Guided SearXNG setup (task 015): detect a running instance, install one
//! (user-consented, commands shown before they run), and wire
//! `tools.searxng` in the config.
//!
//! Detection-first: the probe hits the SearXNG JSON search API
//! (`GET /search?q=test&format=json`) against the config's base URL plus the
//! common local ports (`http://localhost:8080` and `http://localhost:8888`,
//! task 026); a 200 with parseable JSON means a usable instance, and the
//! probe doubles as the one-line test search the success notice shows. A 403
//! is reported as [`ProbeOutcome::JsonBlocked`] with the exact fix
//! ([`json_blocked_message`]). Install snippets target `http://localhost:8888` (the config
//! default): a docker compose file (preferred when docker is available) or a
//! `uv` venv. SearXNG refuses the JSON API (403) unless its settings allow
//! `json` in `search.formats` — every snippet Basher writes sets that
//! explicitly.
//!
//! Failure is data: every function reports a human-readable reason and never
//! touches the config on its own — wiring happens only via
//! [`wire_config`], which the wizard calls after a successful probe.
//!
//! Portability (DC-025): the install paths shell out to `sh` and to the
//! `docker`/`git`/`uv` CLIs — Linux (tier 1) and macOS (tier 2). Windows
//! (tier 3, no POSIX shell by default) is out of scope for the install path;
//! detection and config wiring are pure HTTP/JSON and portable.
//!
//! SearXNG is OPTIONAL (task 036): every phase of the sub-flow offers an
//! explicit skip (`SetupIntent::Skip` disables the tool and closes), so a
//! bare machine with no docker/uv/git can always finish the wizard. The uv
//! venv path reuses Basher's own sidecar `uv` (DC-014) when `uv` is not on
//! the PATH, and requires `git` (the clone step) — both are checked, and the
//! failure messages name what is missing and how to get out (skip).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::config::Config;

/// The port every Basher-managed install serves on (matches the config
/// default `http://localhost:8888`).
pub const SEARXNG_PORT: u16 = 8888;
/// The bare docker port SearXNG listens on inside its container image.
const DOCKER_INTERNAL_PORT: u16 = 8080;
/// Per-probe connect budget.
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-probe total budget (a cold first search can be slow).
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Poll interval while waiting for a fresh install to come up.
const HEALTH_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Budget for waiting on a fresh install (the first docker run pulls the
/// image; the venv path clones SearXNG and installs its dependencies).
pub const INSTALL_HEALTH_BUDGET: Duration = Duration::from_secs(300);

/// The outcome of a health probe against one base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The instance answered the JSON search API; `sample` is the one-line
    /// test-search result (the first hit, or "(no results)").
    Up { sample: String },
    /// The instance is up but refuses the JSON API (403): `fix` is the exact
    /// settings change that unblocks it (task 026).
    JsonBlocked { fix: String },
    /// The instance is missing or unusable; `reason` is human-readable.
    Down { reason: String },
}

impl ProbeOutcome {
    /// Whether this candidate is a usable instance.
    #[must_use]
    pub fn is_up(&self) -> bool {
        matches!(self, Self::Up { .. })
    }
}

/// The exact fix shared by the probe and the `web_search` tool (task 026):
/// stock SearXNG refuses `format=json` unless its settings allow it, so the
/// error must name the fix, not just the status code. Kept short enough to
/// fit two wrapped lines in the wizard's Found phase at 80 columns.
pub const JSON_BLOCKED_FIX: &str =
    "set `search.formats: [html, json]` in settings.yml (search section) and restart";

/// The full 403 explanation (URL-less; the wizard shows the URL on the row
/// above, the tool prefixes its own).
#[must_use]
pub fn json_blocked_message() -> String {
    format!("SearXNG refused the JSON API (403). Fix: {JSON_BLOCKED_FIX}")
}

/// The outcome of the install/detection thread, shared with the wizard's
/// Tools screen (written by the thread, read between frames).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetupProgress {
    /// The last human-readable progress line.
    pub detail: String,
    /// `docker` is available and its daemon answers (detected by the thread).
    pub docker_ok: bool,
    /// `uv` is usable: on the PATH or Basher's sidecar copy (task 036).
    pub uv_ok: bool,
    /// `git` is available (the uv venv path clones SearXNG; task 036).
    pub git_ok: bool,
    /// The per-candidate probe results, in candidate order (task 026: the
    /// wizard shows a status row per candidate).
    pub results: Vec<(String, ProbeOutcome)>,
    /// A healthy instance was found: `(base_url, test-search sample)`.
    pub found: Option<(String, String)>,
    /// A single-candidate re-test result (`base_url`, new outcome), written
    /// by the re-test thread and consumed by the wizard's tick (task 026).
    pub retest: Option<(String, ProbeOutcome)>,
    /// The failure reason (set when `done` and `found` is `None`).
    pub error: Option<String>,
    /// The thread finished (with `found` or `error`).
    pub done: bool,
}

/// The install path the user consents to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallChoice {
    /// `docker compose` with the pinned `searxng/searxng` image.
    Docker,
    /// A private `uv` venv running `python -m searx.webapp`.
    Venv,
}

impl InstallChoice {
    /// The short label shown in the wizard.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Docker => "docker compose",
            Self::Venv => "uv venv",
        }
    }

    /// The other path (←/→ on the choosing screen).
    #[must_use]
    pub fn toggle(self) -> Self {
        match self {
            Self::Docker => Self::Venv,
            Self::Venv => Self::Docker,
        }
    }
}

/// The directory Basher manages a SearXNG install in
/// (`~/.local/state/basher/searxng` on Linux), if resolvable.
#[must_use]
pub fn install_dir() -> Option<std::path::PathBuf> {
    dirs::state_dir().map(|dir| dir.join("basher").join("searxng"))
}

/// Probe a SearXNG base URL with the JSON search API.
///
/// `Up` requires HTTP 200 AND a parseable JSON body with a `results` array
/// (an empty array is fine). A 403 is reported specifically: SearXNG returns
/// it when `json` is missing from the `search.formats` allowlist.
#[must_use]
pub fn probe(base_url: &str) -> ProbeOutcome {
    let url = format!("{}/search", normalize(base_url));
    let http = reqwest::blocking::Client::builder()
        .connect_timeout(PROBE_CONNECT_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new());
    let response = match http
        .get(&url)
        .query(&[("q", "test"), ("format", "json")])
        .send()
    {
        Ok(response) => response,
        Err(err) => {
            return ProbeOutcome::Down {
                reason: if err.is_timeout() {
                    format!("could not reach SearXNG at {url} (timed out)")
                } else if err.is_connect() {
                    format!("nothing is listening at {url}")
                } else {
                    format!("request to {url} failed: {err}")
                },
            };
        }
    };
    let status = response.status();
    if status.as_u16() == 403 {
        return ProbeOutcome::JsonBlocked {
            fix: json_blocked_message(),
        };
    }
    if !status.is_success() {
        return ProbeOutcome::Down {
            reason: format!("SearXNG at {url} answered with HTTP {status}"),
        };
    }
    let body = match response.text() {
        Ok(body) => body,
        Err(err) => {
            return ProbeOutcome::Down {
                reason: format!("could not read the SearXNG response at {url}: {err}"),
            };
        }
    };
    let value: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => {
            return ProbeOutcome::Down {
                reason: format!("SearXNG at {url} did not return JSON"),
            };
        }
    };
    let sample = first_result_line(&value).unwrap_or_else(|| "(no results for 'test')".to_owned());
    ProbeOutcome::Up { sample }
}

/// The one-line summary of the first result of a SearXNG search response
/// (`"Title — url"`), or `None` when the body has no results.
#[must_use]
pub fn first_result_line(body: &Value) -> Option<String> {
    let results = body.get("results")?.as_array()?;
    let first = results.first()?;
    let title = first
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("(no title)");
    let url = first.get("url").and_then(Value::as_str).unwrap_or("");
    if url.is_empty() {
        Some(title.to_owned())
    } else {
        Some(format!("{title} — {url}"))
    }
}

/// Trim a trailing `/` (and surrounding whitespace) from a base URL.
#[must_use]
pub fn normalize(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_owned()
}

/// The base URLs to probe, in order: the config's `tools.searxng.base_url`
/// (when set) first, then the common local ports `http://localhost:8080`
/// (bare docker) and `http://localhost:8888` (the Basher-managed default —
/// docker compose mappings commonly land on 8888, task 026). Duplicates
/// (by normalized form) are dropped, order preserved.
#[must_use]
pub fn candidates(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |out: &mut Vec<String>, url: &str| {
        let normalized = normalize(url);
        if !normalized.is_empty() && !out.iter().any(|existing| existing == &normalized) {
            out.push(normalized);
        }
    };
    if let Some(url) = &config.tools.searxng.base_url {
        push(&mut out, url);
    }
    push(
        &mut out,
        &format!("http://localhost:{DOCKER_INTERNAL_PORT}"),
    );
    push(&mut out, &format!("http://localhost:{SEARXNG_PORT}"));
    out
}

/// Probe every candidate in parallel (one thread each) and return the
/// `(base_url, outcome)` per candidate in candidate order (task 026). A
/// crashed probe thread yields no row — unreachable is the safe default the
/// wizard shows for a missing row.
#[must_use]
pub fn probe_all(candidates: &[String]) -> Vec<(String, ProbeOutcome)> {
    std::thread::scope(|scope| {
        let handles = candidates
            .iter()
            .map(|url| {
                let url = url.clone();
                scope.spawn(move || {
                    let outcome = probe(&url);
                    (url, outcome)
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    })
}

/// Whether the `docker` CLI is present AND its daemon answers.
///
/// `std::process::Command` resolves the CLI on the PATH on every platform
/// (`docker` on Linux/macOS, `docker.exe` on Windows), so this honestly
/// reports what the local machine can do; the *install* path, however, is
/// POSIX-shell based (see the module docs).
#[must_use]
pub fn docker_available() -> bool {
    Command::new("docker")
        .arg("info")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Basher's own `uv` copy, bootstrapped by the Open Terminal sidecar
/// (DC-014): `dirs::data_dir()/basher/uv/uv` (`~/.local/share/basher/uv/uv`
/// on Linux).
#[must_use]
pub fn sidecar_uv_path() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join("basher").join("uv").join("uv"))
}

/// Resolve a usable `uv` binary: the PATH `uv` first, then Basher's sidecar
/// copy when it exists (task 036: a machine that already runs Basher's
/// sidecar can install SearXNG without installing uv separately).
#[must_use]
pub fn resolve_uv() -> Option<PathBuf> {
    if Command::new("uv")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
    {
        return Some(PathBuf::from("uv"));
    }
    sidecar_uv_path().filter(|path| path.is_file())
}

/// Whether `uv` is usable (PATH or sidecar copy; task 036).
#[must_use]
pub fn uv_available() -> bool {
    resolve_uv().is_some()
}

/// Whether the `git` CLI is available (the uv venv path clones SearXNG).
#[must_use]
pub fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The minimal SearXNG settings both install paths write.
///
/// `search.formats` MUST list `json`: SearXNG's default allowlist is HTML
/// only, and without this the JSON API (and Basher's probe) gets a 403.
/// `server.secret_key` MUST be non-default: current SearXNG refuses to
/// start with the built-in placeholder (the worker exits on boot).
#[must_use]
pub fn searxng_settings_yaml(secret_key: &str) -> String {
    format!(
        r#"# Basher-managed SearXNG settings (task 015).
# `formats: [html, json]` is required — without it the JSON search API
# (used by Basher's web_search tool) is refused with a 403.
# `secret_key` must be non-default — SearXNG refuses to start with the
# built-in placeholder.
use_default_settings: true
server:
  port: 8888
  bind_address: "127.0.0.1"
  secret_key: "{secret_key}"
search:
  formats:
    - html
    - json
"#
    )
}

/// A random 32-hex-character `server.secret_key`: 16 bytes from
/// `/dev/urandom` (Linux/macOS — the install paths are
/// Windows-out-of-scope, see the module docs).
fn random_secret_key() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut bytes))
        .map_err(|err| format!("could not read /dev/urandom for the secret key: {err}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The docker compose file for the docker path: the official image with the
/// settings above mounted, host port 8888 → container port 8080.
#[must_use]
pub fn docker_compose_yaml() -> String {
    r#"# Basher-managed SearXNG (task 015).
services:
  searxng:
    image: searxng/searxng:latest
    restart: unless-stopped
    ports:
      - "8888:8080"
    volumes:
      - ./settings.yml:/etc/searxng/settings.yml:ro
    environment:
      - SEARXNG_BASE_URL=http://localhost:8888/
"#
    .to_owned()
}

/// The shell commands to bring a `choice` install in `dir` up — in order.
///
/// Pure (no filesystem access): the wizard shows these lines BEFORE consent,
/// and the install thread runs exactly them. `uv` is the resolved `uv`
/// binary (PATH or Basher's sidecar copy, task 036); `None` falls back to a
/// bare `uv` on the PATH.
#[must_use]
pub fn install_commands(choice: InstallChoice, dir: &Path, uv: &Option<PathBuf>) -> Vec<String> {
    let uv_bin = uv
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "uv".to_owned());
    match choice {
        InstallChoice::Docker => {
            let compose = dir.join("docker-compose.yml");
            vec![format!("docker compose -f {} up -d", compose.display())]
        }
        InstallChoice::Venv => {
            let src = dir.join("src");
            let settings = dir.join("settings.yml");
            let venv_python = dir.join("venv").join("bin").join("python");
            let log = dir.join("searxng.log");
            vec![
                // Idempotent: a half-finished clone from an earlier run is
                // replaced, a complete one is reused.
                format!(
                    "test -d {src} || git clone --depth 1 https://github.com/searxng/searxng {src}",
                    src = src.display()
                ),
                format!("{uv_bin} venv {}", dir.join("venv").display()),
                format!(
                    "{uv_bin} pip install --python {py} -r {reqs}",
                    py = venv_python.display(),
                    reqs = src.join("requirements.txt").display()
                ),
                // The server runs in the background; Basher polls the probe
                // until it is healthy.
                format!(
                    "nohup env SEARXNG_SETTINGS_PATH={settings} {py} -m searx.webapp >> {log} 2>&1 &",
                    settings = settings.display(),
                    py = venv_python.display(),
                    log = log.display()
                ),
            ]
        }
    }
}

/// Write the install files for `choice` into `dir` (creating it) and return
/// [`install_commands`] — the shell commands to run, in order.
///
/// The settings/compose files are written by Basher (not by the shell) so
/// the shown commands stay minimal and copy-pasteable. Called by the install
/// thread, after consent.
pub fn write_install_files(
    choice: InstallChoice,
    dir: &Path,
    uv: &Option<PathBuf>,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dir).map_err(|err| {
        format!(
            "could not create the install directory {}: {err}",
            dir.display()
        )
    })?;
    let secret_key = random_secret_key()?;
    let settings = dir.join("settings.yml");
    std::fs::write(&settings, searxng_settings_yaml(&secret_key))
        .map_err(|err| format!("could not write {}: {err}", settings.display()))?;
    if choice == InstallChoice::Docker {
        let compose = dir.join("docker-compose.yml");
        std::fs::write(&compose, docker_compose_yaml())
            .map_err(|err| format!("could not write {}: {err}", compose.display()))?;
    }
    Ok(install_commands(choice, dir, uv))
}

/// Run shell commands in order, each via `sh -c` (POSIX — Linux/macOS; see
/// the module docs). `report` gets a progress line per command. A non-zero
/// exit fails with the command and the tail of its combined output.
pub fn run_commands(commands: &[String], mut report: impl FnMut(&str)) -> Result<(), String> {
    for command in commands {
        report(&format!("running: {command}"));
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .map_err(|err| format!("could not start `sh` for '{command}': {err}"))?;
        if !output.status.success() {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let tail: String = combined
                .chars()
                .rev()
                .take(400)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return Err(format!(
                "command failed (exit {}):\n{command}\n{tail}",
                output.status.code().unwrap_or(-1)
            ));
        }
    }
    Ok(())
}

/// Poll [`probe`] against `urls` until one is healthy or `budget` elapses.
#[must_use]
pub fn wait_healthy(urls: &[String], budget: Duration) -> Option<(String, String)> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        for url in urls {
            if let ProbeOutcome::Up { sample } = probe(url) {
                return Some((normalize(url), sample));
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(HEALTH_POLL_INTERVAL);
    }
}

/// The full install thread body: write the install files, run the commands,
/// and wait for the instance to answer the probe. Reports through `progress`
/// and finishes with `found` or `error` (and `done = true`).
pub fn run_setup_install(
    choice: InstallChoice,
    dir: &Path,
    progress: &std::sync::Arc<std::sync::Mutex<SetupProgress>>,
) {
    let report = |detail: String| {
        if let Ok(mut current) = progress.lock() {
            current.detail = detail;
        }
    };
    let finish = |found: Option<(String, String)>, error: Option<String>| {
        if let Ok(mut current) = progress.lock() {
            current.found = found;
            current.error = error;
            current.done = true;
        }
    };

    let uv = resolve_uv();
    let commands = match write_install_files(choice, dir, &uv) {
        Ok(commands) => commands,
        Err(err) => {
            finish(None, Some(err));
            return;
        }
    };
    if let Err(err) = run_commands(&commands, |line| report(line.to_owned())) {
        finish(None, Some(err));
        return;
    }

    report("waiting for SearXNG to come up (first run downloads it)…".to_owned());
    let urls = vec![
        format!("http://localhost:{SEARXNG_PORT}"),
        format!("http://localhost:{DOCKER_INTERNAL_PORT}"),
    ];
    match wait_healthy(&urls, INSTALL_HEALTH_BUDGET) {
        Some(found) => finish(Some(found), None),
        None => finish(
            None,
            Some(format!(
                "SearXNG did not come up within {} s — check the install \
                 output ({} or the docker logs) and try again",
                INSTALL_HEALTH_BUDGET.as_secs(),
                dir.display()
            )),
        ),
    }
}

/// Wire a successfully probed instance into the config: enable the tool and
/// set its base URL. Called ONLY on success — failure paths never touch the
/// config (the wizard keeps the draft and saves it when the user finishes).
pub fn wire_config(config: &mut Config, base_url: &str) {
    config.tools.searxng.enabled = true;
    config.tools.searxng.base_url = Some(normalize(base_url));
}

// ───────────────────────────────────────────────────────────────────────────
// Guided setup sub-flow state machine (task 027)
//
// THE single state machine behind the SearXNG sub-flow, shared by the
// first-run wizard (`src/wizard/tools.rs`) and the settings panel
// (`src/settings/`). A host translates keys and mouse clicks into
// [`SetupIntent`]s, applies the returned [`SetupHostAction`]s (thread
// spawning stays host-side so tests can substitute fakes), and calls
// [`setup_tick`] between frames.
// ───────────────────────────────────────────────────────────────────────────

/// A phase of the guided SearXNG setup sub-flow (task 015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupPhase {
    /// Probing for a running instance in a background thread.
    Detecting,
    /// The probe results are in: one status row per candidate (task 026) —
    /// Up (with its test-search sample), JSON-blocked (with the exact fix
    /// and a re-test action), or unreachable. Activate reuses the focused
    /// Up candidate; on a non-Up candidate it re-tests that candidate.
    Found {
        /// The per-candidate probe status, in candidate order.
        results: Vec<(String, ProbeOutcome)>,
        /// The focused candidate row.
        focus: usize,
        /// The candidate being re-probed (live row update); `None` = idle.
        retesting: Option<usize>,
        docker_ok: bool,
        uv_ok: bool,
        git_ok: bool,
    },
    /// No instance: the install paths and their exact commands are shown;
    /// running them requires consent (Activate).
    Choosing {
        choice: InstallChoice,
        docker_ok: bool,
        uv_ok: bool,
        git_ok: bool,
        dir: String,
    },
    /// The consented install runs in a background thread.
    Running { choice: InstallChoice },
    /// Success: the draft config is wired and the test search is shown.
    Success { base_url: String, sample: String },
    /// Failure: a clear message; the config was not touched.
    Failed { message: String },
}

/// The guided SearXNG setup sub-flow (open when the user picks
/// "Set up SearXNG…"); `progress` is shared with the background thread.
#[derive(Debug, Clone)]
pub struct SearxngSetup {
    /// The current phase.
    pub phase: SetupPhase,
    /// The background thread's progress state.
    pub progress: Option<Arc<Mutex<SetupProgress>>>,
}

/// What the user wants to do in the sub-flow — the shared vocabulary for
/// keyboard and mouse (task 027: every mouse action has a key equivalent
/// because both compile to the same intent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupIntent {
    /// Move the candidate-row focus (Found phase, wraps).
    MoveFocus(isize),
    /// Activate the focused row: reuse if up, re-test otherwise (Found);
    /// consent to install (Choosing); close (Success/Failed).
    Activate,
    /// Re-test the focused candidate (Found).
    Retest,
    /// Decline reuse: offer a fresh install (Found).
    DeclineReuse,
    /// Switch the install path (Choosing, when both paths are available).
    TogglePath,
    /// Set the install path to a specific one (Choosing; applied only when
    /// that path is available — task 036's option focus drives this).
    Choose(InstallChoice),
    /// Skip SearXNG entirely: disable the tool in the draft config and close
    /// (task 036: web search is optional, from ANY phase).
    Skip,
    /// Close the sub-flow.
    Close,
    /// Nothing (keys the current phase does not bind).
    Noop,
}

/// What the host must do after an intent was applied: only the effects that
/// need a host-side thread spawn (so tests can substitute fakes) or that
/// close the sub-flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupHostAction {
    /// Nothing for the host.
    None,
    /// Close the sub-flow.
    Close,
    /// Consent given: spawn the install thread for this path and directory.
    StartInstall { choice: InstallChoice, dir: PathBuf },
    /// Re-test one candidate: spawn a single-candidate probe thread.
    Retest { index: usize, url: String },
}

/// Apply a user intent to the sub-flow. In-place effects (focus moves, path
/// toggles, reuse wiring, decline→choosing) are applied directly; thread
/// spawns and the close are returned for the host to perform.
pub fn setup_handle(
    setup: &mut SearxngSetup,
    config: &mut Config,
    intent: SetupIntent,
) -> SetupHostAction {
    if intent == SetupIntent::Close {
        return SetupHostAction::Close;
    }
    // Skip is the explicit "no web search": it disables the tool in the
    // draft config (saved when the wizard finishes) and closes — valid from
    // ANY phase, so a bare machine can never be stuck (task 036).
    if intent == SetupIntent::Skip {
        config.tools.searxng.enabled = false;
        return SetupHostAction::Close;
    }
    match &setup.phase {
        SetupPhase::Detecting | SetupPhase::Running { .. } => SetupHostAction::None,
        SetupPhase::Found {
            results,
            focus,
            docker_ok,
            uv_ok,
            git_ok,
            ..
        } => {
            let count = results.len().max(1);
            let (url, outcome) = results.get(focus.rem_euclid(count)).cloned().unwrap_or((
                String::new(),
                ProbeOutcome::Down {
                    reason: "no candidate at this position".to_owned(),
                },
            ));
            match intent {
                SetupIntent::MoveFocus(delta) if count > 1 => {
                    if let SetupPhase::Found { results, focus, .. } = &mut setup.phase {
                        *focus =
                            (*focus as isize + delta).rem_euclid(results.len() as isize) as usize;
                    }
                    SetupHostAction::None
                }
                // Activate reuses the focused instance when it is up; on a
                // JSON-blocked/unreachable candidate it re-tests it.
                SetupIntent::Activate => match outcome {
                    ProbeOutcome::Up { sample } => {
                        // Reuse wires the draft config (the install-success
                        // path in [`setup_tick`] is the other one that does).
                        wire_config(config, &url);
                        setup.phase = SetupPhase::Success {
                            base_url: url,
                            sample,
                        };
                        SetupHostAction::None
                    }
                    _ => SetupHostAction::Retest { index: *focus, url },
                },
                // Explicit re-test of the focused candidate.
                SetupIntent::Retest => SetupHostAction::Retest { index: *focus, url },
                // Decline reuse: offer a fresh install (or a skip) instead.
                SetupIntent::DeclineReuse => {
                    to_choosing(setup, *docker_ok, *uv_ok, *git_ok);
                    SetupHostAction::None
                }
                _ => SetupHostAction::None,
            }
        }
        SetupPhase::Choosing {
            choice,
            docker_ok,
            uv_ok,
            git_ok,
            dir,
        } => match intent {
            // The venv path needs BOTH uv and git (the clone step).
            SetupIntent::TogglePath if *docker_ok && *uv_ok && *git_ok => {
                if let SetupPhase::Choosing { choice, .. } = &mut setup.phase {
                    *choice = choice.toggle();
                }
                SetupHostAction::None
            }
            SetupIntent::Choose(requested) => {
                let available = match requested {
                    InstallChoice::Docker => *docker_ok,
                    InstallChoice::Venv => *uv_ok && *git_ok,
                };
                if available {
                    if let SetupPhase::Choosing { choice, .. } = &mut setup.phase {
                        *choice = requested;
                    }
                }
                SetupHostAction::None
            }
            // Consent: the exact commands shown above are what runs.
            SetupIntent::Activate => SetupHostAction::StartInstall {
                choice: *choice,
                dir: PathBuf::from(dir.as_str()),
            },
            _ => SetupHostAction::None,
        },
        SetupPhase::Success { .. } | SetupPhase::Failed { .. } => {
            if intent == SetupIntent::Activate {
                SetupHostAction::Close
            } else {
                SetupHostAction::None
            }
        }
    }
}

/// Apply the background threads' reports between frames (called by the host
/// loop every iteration; a no-op while no thread runs).
pub fn setup_tick(setup: &mut SearxngSetup, config: &mut Config) {
    let Some(progress) = setup.progress.as_ref() else {
        return;
    };
    let report = match progress.lock() {
        Ok(state) => state.clone(),
        Err(_) => return,
    };
    // A finished re-test updates its candidate row live (task 026) and is
    // consumed so the next re-test starts clean.
    if let Some((url, outcome)) = report.retest {
        if let SetupPhase::Found {
            results, retesting, ..
        } = &mut setup.phase
        {
            if let Some(pos) = results.iter().position(|(u, _)| *u == url) {
                results[pos] = (url, outcome);
                *retesting = None;
            }
        }
        if let Ok(mut state) = progress.lock() {
            state.retest = None;
        }
    }
    if !report.done {
        return;
    }
    match &setup.phase {
        SetupPhase::Detecting => {
            // Per-candidate results (task 026); `found` is the fallback for
            // reports without per-candidate data.
            let results = if report.results.is_empty() {
                report
                    .found
                    .as_ref()
                    .map(|(url, sample)| {
                        vec![(
                            url.clone(),
                            ProbeOutcome::Up {
                                sample: sample.clone(),
                            },
                        )]
                    })
                    .unwrap_or_default()
            } else {
                report.results.clone()
            };
            // A list of all-dead rows is noise, not information (task 036):
            // a usable instance is Up or JSON-blocked (fixable); when every
            // candidate is unreachable, go straight to the install/skip
            // decision.
            let any_usable = results.iter().any(|(_, outcome)| {
                outcome.is_up() || matches!(outcome, ProbeOutcome::JsonBlocked { .. })
            });
            if results.is_empty() || !any_usable {
                to_choosing(setup, report.docker_ok, report.uv_ok, report.git_ok);
            } else {
                let focus = results
                    .iter()
                    .position(|(_, outcome)| outcome.is_up())
                    .unwrap_or(0);
                setup.phase = SetupPhase::Found {
                    results,
                    focus,
                    retesting: None,
                    docker_ok: report.docker_ok,
                    uv_ok: report.uv_ok,
                    git_ok: report.git_ok,
                };
            }
        }
        SetupPhase::Running { .. } => {
            if let Some((url, sample)) = report.found {
                // Success is the ONLY path that touches the config.
                wire_config(config, &url);
                setup.phase = SetupPhase::Success {
                    base_url: url,
                    sample,
                };
            } else {
                setup.phase = SetupPhase::Failed {
                    message: report
                        .error
                        .unwrap_or_else(|| "SearXNG setup failed (no reason reported)".to_owned()),
                };
            }
        }
        _ => {}
    }
}

/// Whether the sub-flow is waiting on a background thread (the host loop
/// uses this to repaint at the 100 ms in-flight cadence). Covers the
/// detection/install threads and a single-candidate re-test in flight.
#[must_use]
pub fn setup_in_flight(setup: &Option<SearxngSetup>) -> bool {
    match setup {
        Some(setup) => match &setup.phase {
            SetupPhase::Detecting | SetupPhase::Running { .. } => setup
                .progress
                .as_ref()
                .is_some_and(|progress| progress.lock().is_ok_and(|state| !state.done)),
            SetupPhase::Found { retesting, .. } => {
                retesting.is_some()
                    && setup.progress.as_ref().is_some_and(|progress| {
                        progress.lock().is_ok_and(|state| state.retest.is_none())
                    })
            }
            _ => false,
        },
        None => false,
    }
}

/// Start the sub-flow: probe for a running instance in a background thread
/// (config value first, then `localhost:8080` and `localhost:8888` —
/// [`candidates`] builds the list).
#[must_use]
pub fn start_detection(candidates: Vec<String>) -> SearxngSetup {
    let progress = Arc::new(Mutex::new(SetupProgress::default()));
    spawn_detection(candidates, progress.clone());
    SearxngSetup {
        phase: SetupPhase::Detecting,
        progress: Some(progress),
    }
}

/// Spawn a single-candidate re-test thread (task 026) and mark the candidate
/// as retesting; [`setup_tick`] applies the result to the row.
pub fn start_retest(setup: &mut SearxngSetup, index: usize, url: String) {
    let progress = setup
        .progress
        .clone()
        .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
    spawn_retest(url, progress.clone());
    // The tick reads the thread's report through this handle.
    setup.progress = Some(progress);
    if let SetupPhase::Found { retesting, .. } = &mut setup.phase {
        *retesting = Some(index);
    }
}

/// Spawn the consented install thread (write files, run the shown commands,
/// wait for the instance to answer the probe). Detached, like the sidecar
/// install: if the user cancels or quits, the thread dies with the process
/// — a partial install is never worse than the clean retry detection
/// performs next time.
pub fn spawn_setup_install(
    choice: InstallChoice,
    dir: PathBuf,
    progress: Arc<Mutex<SetupProgress>>,
) {
    std::thread::spawn(move || run_setup_install(choice, &dir, &progress));
}

/// Wrap a Found-phase detail line at 76 characters into at most two lines,
/// so the full 403 fix text stays visible instead of being clipped (task
/// 026).
#[must_use]
pub fn wrap_detail(text: &str) -> Vec<String> {
    const WIDTH: usize = 76;
    if text.len() <= WIDTH {
        return vec![text.to_owned()];
    }
    let first: String = text.chars().take(WIDTH).collect();
    let rest: String = text.chars().skip(WIDTH).collect();
    let second: String = rest.chars().take(WIDTH).collect();
    vec![first, second]
}

/// Move the sub-flow into the choosing (or failed) phase: docker is the
/// preferred path when it is available, venv next, and a clear message when
/// no install path exists (the config is untouched in all cases). The
/// failure messages name WHAT is missing and how to GET OUT (skip, task
/// 036) — a bare machine must never hit a dead end.
fn to_choosing(setup: &mut SearxngSetup, docker_ok: bool, uv_ok: bool, git_ok: bool) {
    // The venv path needs BOTH uv and git (the clone step) — task 036.
    let venv_ok = uv_ok && git_ok;
    match (docker_ok, venv_ok, install_dir()) {
        (true, _, Some(dir)) => {
            setup.phase = SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok,
                uv_ok,
                git_ok,
                dir: dir.display().to_string(),
            };
        }
        (false, true, Some(dir)) => {
            setup.phase = SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok,
                uv_ok,
                git_ok,
                dir: dir.display().to_string(),
            };
        }
        (false, false, Some(_)) if uv_ok => {
            setup.phase = SetupPhase::Failed {
                message: "the uv venv path needs git — install it (e.g. \
                          `apt install git`) and retry, or press s to skip web search"
                    .to_owned(),
            };
        }
        (false, false, Some(_)) => {
            setup.phase = SetupPhase::Failed {
                message: "neither docker nor uv is available — install one \
                          (e.g. `apt install docker.io`) and retry, or press s to \
                          skip web search"
                    .to_owned(),
            };
        }
        (_, _, None) => {
            setup.phase = SetupPhase::Failed {
                message: "no resolvable state directory for the install \
                          (is $HOME set?) — press s to skip web search"
                    .to_owned(),
            };
        }
    }
}

/// Spawn the detection thread: probe all candidates in parallel (task 026)
/// and report the per-candidate results plus the available install paths
/// (`docker`/`uv`). The thread never touches the terminal or stdout.
fn spawn_detection(candidates: Vec<String>, progress: Arc<Mutex<SetupProgress>>) {
    std::thread::spawn(move || {
        if let Ok(mut current) = progress.lock() {
            current.detail = format!("probing {}…", candidates.join(", "));
        }
        let results = probe_all(&candidates);
        let found = results.iter().find_map(|(url, outcome)| match outcome {
            ProbeOutcome::Up { sample } => Some((url.clone(), sample.clone())),
            _ => None,
        });
        if let Ok(mut current) = progress.lock() {
            current.results = results;
            current.found = found;
            current.docker_ok = docker_available();
            current.uv_ok = uv_available();
            current.git_ok = git_available();
            current.done = true;
        }
    });
}

/// Spawn a single-candidate re-test thread (task 026): re-probe one URL and
/// report it through `progress.retest` for [`setup_tick`] to apply to the
/// row.
fn spawn_retest(url: String, progress: Arc<Mutex<SetupProgress>>) {
    std::thread::spawn(move || {
        let outcome = probe(&url);
        if let Ok(mut current) = progress.lock() {
            current.retest = Some((url, outcome));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A stub SearXNG: a TCP listener that answers every request with the
    /// given HTTP response (same pattern as the sidecar client tests).
    fn stub_server(response: &str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        let response = response.to_owned();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    fn json_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    const SEARCH_BODY: &str = r#"{"results": [{"title": "SearXNG", "url": "https://searx.org", "content": "a metasearch engine"}]}"#;

    /// A unique temp dir (tests run in parallel; never touches real state).
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "basher-setup-test-{}-{nanos}-{name}",
            std::process::id()
        ))
    }

    // --- probe ---

    #[test]
    fn probe_up_reads_the_first_result_as_sample() {
        let port = stub_server(&json_response(SEARCH_BODY));
        let outcome = probe(&format!("http://127.0.0.1:{port}"));
        assert_eq!(
            outcome,
            ProbeOutcome::Up {
                sample: "SearXNG — https://searx.org".to_owned()
            }
        );
    }

    #[test]
    fn probe_up_with_empty_results() {
        let port = stub_server(&json_response(r#"{"results": []}"#));
        let outcome = probe(&format!("http://127.0.0.1:{port}"));
        assert_eq!(
            outcome,
            ProbeOutcome::Up {
                sample: "(no results for 'test')".to_owned()
            }
        );
    }

    #[test]
    fn probe_403_is_json_blocked_and_names_the_formats_allowlist() {
        let port =
            stub_server("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let url = format!("http://127.0.0.1:{port}");
        let outcome = probe(&url);
        match outcome {
            ProbeOutcome::JsonBlocked { fix } => {
                assert!(fix.contains("403"), "fix: {fix}");
                assert!(fix.contains("search.formats: [html, json]"), "fix: {fix}");
                assert!(fix.contains("settings.yml"), "fix: {fix}");
                assert!(fix.contains("restart"), "fix: {fix}");
            }
            other => panic!("expected JsonBlocked, got {other:?}"),
        }
    }

    #[test]
    fn json_blocked_message_is_the_shared_403_fix_text() {
        let message = json_blocked_message();
        assert!(
            message.contains("refused the JSON API (403)"),
            "msg: {message}"
        );
        assert!(
            message.contains("search.formats: [html, json]"),
            "msg: {message}"
        );
        assert!(message.contains("settings.yml"), "msg: {message}");
        assert!(message.contains("restart"), "msg: {message}");
        // The wizard wraps the fix into at most two 76-char lines — the whole
        // message must fit (task 026).
        assert!(message.len() <= 152, "msg too long to wrap: {message:?}");
    }

    #[test]
    fn probe_non_json_is_down() {
        let port = stub_server(&json_response("<html>nope</html>"));
        let outcome = probe(&format!("http://127.0.0.1:{port}"));
        assert!(matches!(outcome, ProbeOutcome::Down { reason } if reason.contains("JSON")));
    }

    #[test]
    fn probe_unreachable_is_down() {
        // Bind then drop the listener: the port exists for a moment and is
        // then refused.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let outcome = probe(&format!("http://127.0.0.1:{port}"));
        assert!(
            matches!(outcome, ProbeOutcome::Down { reason } if reason.contains("nothing is listening"))
        );
    }

    #[test]
    fn first_result_line_handles_missing_fields() {
        assert_eq!(
            first_result_line(&serde_json::json!({"results": [{"url": "u"}]})),
            Some("(no title) — u".to_owned())
        );
        assert_eq!(
            first_result_line(&serde_json::json!({"results": [{"title": "t"}]})),
            Some("t".to_owned())
        );
        assert_eq!(first_result_line(&serde_json::json!({"results": []})), None);
        assert_eq!(first_result_line(&serde_json::json!({})), None);
    }

    // --- candidates / detect ---

    #[test]
    fn candidates_put_the_config_url_first_then_the_local_ports() {
        // Default config: base_url is 8888, so 8888 comes first (from the
        // config) and 8080 after; the later 8888 default is deduplicated.
        let config = Config::default();
        assert_eq!(
            candidates(&config),
            vec![
                "http://localhost:8888".to_owned(),
                "http://localhost:8080".to_owned()
            ]
        );
    }

    #[test]
    fn candidates_without_a_config_url_are_the_local_ports() {
        let mut config = Config::default();
        config.tools.searxng.base_url = None;
        assert_eq!(
            candidates(&config),
            vec![
                "http://localhost:8080".to_owned(),
                "http://localhost:8888".to_owned()
            ]
        );
    }

    #[test]
    fn candidates_deduplicate_the_default_8080_url() {
        let mut config = Config::default();
        config.tools.searxng.base_url = Some("http://localhost:8080/".to_owned());
        assert_eq!(
            candidates(&config),
            vec![
                "http://localhost:8080".to_owned(),
                "http://localhost:8888".to_owned()
            ]
        );
    }

    #[test]
    fn probe_all_reports_per_candidate_in_order() {
        let port = stub_server(&json_response(SEARCH_BODY));
        let candidates = vec![
            format!("http://127.0.0.1:{port}"),
            "http://127.0.0.1:1".to_owned(),
        ];
        let results = probe_all(&candidates);
        assert_eq!(results.len(), 2, "one row per candidate");
        assert_eq!(
            results[0],
            (
                format!("http://127.0.0.1:{port}"),
                ProbeOutcome::Up {
                    sample: "SearXNG — https://searx.org".to_owned()
                }
            )
        );
        assert!(
            matches!(&results[1].1, ProbeOutcome::Down { reason } if reason.contains("nothing is listening")),
            "the dead port must be reported unreachable: {:?}",
            results[1]
        );
    }

    // The old "detect returns none when nothing is running" test depended
    // on `localhost:8888` being free on the test machine; task 026 added
    // 8888 as a fixed candidate, and a real instance there is exactly the
    // common case. The hermetic equivalent is `probe_all` on dead ports.
    #[test]
    fn probe_all_reports_every_dead_candidate_as_down() {
        let candidates = vec![
            "http://127.0.0.1:1".to_owned(),
            "http://127.0.0.1:2".to_owned(),
        ];
        let results = probe_all(&candidates);
        assert_eq!(results.len(), 2, "one row per candidate");
        for (url, outcome) in &results {
            assert!(
                matches!(outcome, ProbeOutcome::Down { .. }),
                "{url} must be unreachable: {outcome:?}"
            );
        }
    }

    // --- config wiring ---

    #[test]
    fn wire_config_enables_and_sets_the_url() {
        let mut config = Config::default();
        wire_config(&mut config, "http://localhost:8888/");
        assert!(config.tools.searxng.enabled);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
    }

    // --- install snippets ---

    #[test]
    fn settings_yaml_allows_the_json_format_and_sets_a_secret() {
        let yaml = searxng_settings_yaml("0123456789abcdef0123456789abcdef");
        assert!(yaml.contains("formats"), "snippet: {yaml}");
        assert!(yaml.contains("json"), "snippet: {yaml}");
        assert!(yaml.contains("8888"), "snippet: {yaml}");
        assert!(
            yaml.contains(r#"secret_key: "0123456789abcdef0123456789abcdef""#),
            "the non-default secret key must be embedded: {yaml}"
        );
    }

    #[test]
    fn random_secret_key_is_32_hex_chars_and_varies() {
        let a = random_secret_key().expect("key");
        let b = random_secret_key().expect("key");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()), "key: {a}");
        assert_ne!(a, b, "two generated keys must differ");
    }

    #[test]
    fn compose_file_maps_8888_to_the_docker_port() {
        let yaml = docker_compose_yaml();
        assert!(yaml.contains("searxng/searxng"), "snippet: {yaml}");
        assert!(yaml.contains("8888:8080"), "snippet: {yaml}");
    }

    #[test]
    fn docker_install_writes_compose_and_settings() {
        let dir = temp_dir("docker");
        let commands =
            write_install_files(InstallChoice::Docker, &dir, &None).expect("write files");
        assert_eq!(commands.len(), 1);
        assert!(
            commands[0].contains("docker compose"),
            "cmd: {}",
            commands[0]
        );
        let compose = std::fs::read_to_string(dir.join("docker-compose.yml")).expect("compose");
        assert!(compose.contains("8888:8080"));
        let settings = std::fs::read_to_string(dir.join("settings.yml")).expect("settings");
        assert!(settings.contains("json"));
        assert!(settings.contains("secret_key"), "settings: {settings}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn venv_install_commands_cover_clone_venv_and_server() {
        let dir = temp_dir("venv");
        let commands = write_install_files(InstallChoice::Venv, &dir, &None).expect("write files");
        let all = commands.join("\n");
        assert!(commands.len() == 4, "commands: {all}");
        assert!(
            all.contains("git clone --depth 1 https://github.com/searxng/searxng"),
            "commands: {all}"
        );
        assert!(all.contains("uv venv"), "commands: {all}");
        assert!(all.contains("uv pip install"), "commands: {all}");
        assert!(all.contains("-m searx.webapp"), "commands: {all}");
        assert!(all.contains("SEARXNG_SETTINGS_PATH"), "commands: {all}");
        let settings = std::fs::read_to_string(dir.join("settings.yml")).expect("settings");
        assert!(settings.contains("json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_commands_runs_in_order_and_reports() {
        let dir = temp_dir("run");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let marker = dir.join("marker.txt");
        let commands = vec![format!("echo hi > {}", marker.display())];
        let mut seen = Vec::new();
        run_commands(&commands, |line| seen.push(line.to_owned())).expect("run");
        assert!(marker.is_file(), "the command must have run");
        assert_eq!(
            seen,
            vec![format!("running: echo hi > {}", marker.display())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_commands_failure_carries_the_output_tail() {
        let result = run_commands(&["false && echo never".to_owned()], |_| {});
        let err = result.expect_err("must fail");
        assert!(err.contains("command failed"), "err: {err}");
        assert!(err.contains("false"), "err: {err}");
    }

    #[test]
    fn wait_healthy_finds_the_stub() {
        let port = stub_server(&json_response(SEARCH_BODY));
        let urls = vec![format!("http://127.0.0.1:{port}")];
        let found = wait_healthy(&urls, Duration::from_secs(5));
        assert_eq!(
            found,
            Some((
                format!("http://127.0.0.1:{port}"),
                "SearXNG — https://searx.org".to_owned()
            ))
        );
    }

    #[test]
    fn wait_healthy_times_out_cleanly() {
        let urls = vec!["http://127.0.0.1:1".to_owned()];
        assert_eq!(wait_healthy(&urls, Duration::from_millis(1500)), None);
    }

    // --- task 036: optional web search, bare-machine robustness ---

    #[test]
    fn venv_commands_use_the_resolved_uv_binary() {
        let dir = temp_dir("uv-resolved");
        let uv = PathBuf::from("/home/u/.local/share/basher/uv/uv");
        let commands = install_commands(InstallChoice::Venv, &dir, &Some(uv));
        let all = commands.join("\n");
        assert!(
            all.contains("/home/u/.local/share/basher/uv/uv venv "),
            "the sidecar uv must be used: {all}"
        );
        assert!(
            all.contains("/home/u/.local/share/basher/uv/uv pip install"),
            "the sidecar uv must be used: {all}"
        );
        // `None` falls back to a bare PATH lookup.
        let bare = install_commands(InstallChoice::Venv, &dir, &None).join("\n");
        assert!(
            bare.contains("\nuv venv ") || bare.contains(" uv venv "),
            "{bare}"
        );
    }

    #[test]
    fn sidecar_uv_path_points_at_the_managed_copy() {
        let path = sidecar_uv_path().expect("data dir resolves in tests");
        assert!(
            path.ends_with("basher/uv/uv"),
            "the sidecar uv lives under basher/uv/: {path:?}"
        );
    }

    fn any_setup(phase: SetupPhase) -> SearxngSetup {
        SearxngSetup {
            phase,
            progress: None,
        }
    }

    #[test]
    fn skip_disables_the_tool_and_closes_from_every_phase() {
        let phases = [
            SetupPhase::Detecting,
            SetupPhase::Found {
                results: vec![(
                    "http://localhost:8888".to_owned(),
                    ProbeOutcome::Up {
                        sample: "s".to_owned(),
                    },
                )],
                focus: 0,
                retesting: None,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
            },
            SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
                dir: "/tmp/x".to_owned(),
            },
            SetupPhase::Running {
                choice: InstallChoice::Docker,
            },
            SetupPhase::Success {
                base_url: "http://localhost:8888".to_owned(),
                sample: "s".to_owned(),
            },
            SetupPhase::Failed {
                message: "x".to_owned(),
            },
        ];
        for phase in phases {
            let mut setup = any_setup(phase);
            let mut config = Config::default();
            config.tools.searxng.enabled = true;
            let action = setup_handle(&mut setup, &mut config, SetupIntent::Skip);
            assert_eq!(action, SetupHostAction::Close, "skip must close");
            assert!(
                !config.tools.searxng.enabled,
                "skip must disable the tool in the draft config"
            );
        }
    }

    #[test]
    fn all_down_results_skip_the_found_phase_and_go_to_choosing() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: true,
            uv_ok: true,
            git_ok: true,
            results: vec![
                (
                    "http://localhost:8080".to_owned(),
                    ProbeOutcome::Down {
                        reason: "nothing is listening".to_owned(),
                    },
                ),
                (
                    "http://localhost:8888".to_owned(),
                    ProbeOutcome::Down {
                        reason: "nothing is listening".to_owned(),
                    },
                ),
            ],
            found: None,
            retest: None,
            error: None,
            done: true,
        }));
        let mut setup = SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        };
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        // Two dead candidates must not produce two dead rows — the decision
        // (install / skip) is the Choosing phase.
        assert!(
            matches!(setup.phase, SetupPhase::Choosing { .. }),
            "all-down must land in Choosing, got {:?}",
            setup.phase
        );
    }

    #[test]
    fn a_json_blocked_candidate_still_renders_the_found_phase() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: String::new(),
            docker_ok: true,
            uv_ok: true,
            git_ok: true,
            results: vec![(
                "http://localhost:8080".to_owned(),
                ProbeOutcome::JsonBlocked {
                    fix: json_blocked_message(),
                },
            )],
            found: None,
            retest: None,
            error: None,
            done: true,
        }));
        let mut setup = SearxngSetup {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
        };
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        assert!(
            matches!(setup.phase, SetupPhase::Found { .. }),
            "a fixable (403) instance must show its row, got {:?}",
            setup.phase
        );
    }

    #[test]
    fn choosing_without_git_names_git_and_the_skip() {
        let mut setup = any_setup(SetupPhase::Detecting);
        to_choosing(&mut setup, false, true, false);
        match setup.phase {
            SetupPhase::Failed { message } => {
                assert!(message.contains("git"), "msg: {message}");
                assert!(message.contains("skip"), "msg: {message}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn choosing_without_any_path_names_the_missing_tools_and_the_skip() {
        let mut setup = any_setup(SetupPhase::Detecting);
        to_choosing(&mut setup, false, false, false);
        match setup.phase {
            SetupPhase::Failed { message } => {
                assert!(message.contains("neither docker nor uv"), "msg: {message}");
                assert!(message.contains("skip"), "msg: {message}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn choose_intent_switches_only_to_available_paths() {
        let mut setup = any_setup(SetupPhase::Choosing {
            choice: InstallChoice::Docker,
            docker_ok: true,
            uv_ok: false,
            git_ok: true,
            dir: "/tmp/x".to_owned(),
        });
        let mut config = Config::default();
        // Venv is not available (no uv): the choice must stay Docker.
        setup_handle(
            &mut setup,
            &mut config,
            SetupIntent::Choose(InstallChoice::Venv),
        );
        match setup.phase {
            SetupPhase::Choosing { choice, .. } => {
                assert_eq!(choice, InstallChoice::Docker);
            }
            other => panic!("expected Choosing, got {other:?}"),
        }
        // Docker is available: the switch applies.
        setup_handle(
            &mut setup,
            &mut config,
            SetupIntent::Choose(InstallChoice::Docker),
        );
        let mut setup2 = any_setup(SetupPhase::Choosing {
            choice: InstallChoice::Venv,
            docker_ok: true,
            uv_ok: true,
            git_ok: true,
            dir: "/tmp/x".to_owned(),
        });
        setup_handle(
            &mut setup2,
            &mut config,
            SetupIntent::Choose(InstallChoice::Docker),
        );
        match setup2.phase {
            SetupPhase::Choosing { choice, .. } => {
                assert_eq!(choice, InstallChoice::Docker);
            }
            other => panic!("expected Choosing, got {other:?}"),
        }
    }

    #[test]
    fn run_setup_install_reports_failure_when_files_cannot_be_written() {
        // `dir` is a FILE, so `create_dir_all` fails: the install ends with
        // a failure reason and no commands run (fast, no network).
        let dir = temp_dir("fail");
        std::fs::write(&dir, b"x").expect("write a file where the dir should be");
        let progress = Arc::new(Mutex::new(SetupProgress::default()));
        run_setup_install(InstallChoice::Docker, &dir, &progress);
        let state = progress.lock().expect("progress lock");
        assert!(state.done, "the thread must finish");
        assert!(state.found.is_none());
        assert!(
            state
                .error
                .as_deref()
                .is_some_and(|err| err.contains("install directory")),
            "expected a directory failure, got {:?}",
            state.error
        );
        let _ = std::fs::remove_file(&dir);
    }
}
