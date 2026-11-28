//! Web-search setup (task 039, DC-036 + DC-037): three ways to end up with
//! working web search — **use** an instance that is already running,
//! **connect** to one at an address the user types, or let Basher **install
//! and manage its own** — plus the always-available **off**.
//!
//! THE single state machine behind the sub-flow, shared by the first-run
//! wizard (`src/wizard/tools.rs`) and the settings panel
//! (`src/settings/subflow.rs`). A host translates keys and mouse clicks into
//! [`SetupIntent`]s, applies the returned [`SetupHostAction`]s (thread
//! spawning stays host-side so tests can substitute fakes), and calls
//! [`setup_tick`] between frames.
//!
//! Two rules from the owner shape everything:
//!
//! * **A configured instance must work — but the check is advisory.** `Enter`
//!   in the connect screen saves the address the user typed; the reachability
//!   check runs in the background and its result is shown, never required
//!   (DC-114). `s` is the explicit way to leave web search off.
//! * **Web search is optional.** `s` skips it from every phase (DC-035), and
//!   the private install is one path only — no docker-vs-pip question
//!   (DC-037 owns the recipe).
//!
//! Failure is data: every function reports a human-readable reason and never
//! touches the config on its own — wiring happens only through
//! [`wire_connected`] / [`wire_managed`].
//!
//! Portability (DC-025): detection and the connect test are pure HTTP/JSON;
//! the private install is the sidecar's business (DC-037), not this module's.

use crate::i18n::{t, ta};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::config::Config;
use crate::sidecar::searxng::{SearxngInfo, SearxngSidecar, SearxngStage};

/// The local ports detection probes besides the configured URL: 8888 (the
/// classic SearXNG port, and what Basher's own docs suggest) and 8080 (the
/// port the official container listens on inside the image).
pub const COMMON_LOCAL_PORTS: [u16; 2] = [8888, 8080];

/// The address a fresh connect screen starts from (the classic SearXNG URL).
pub const DEFAULT_LOCAL_URL: &str = "http://localhost:8888";

/// Per-probe connect budget.
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-probe total budget (a cold first search can be slow).
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The outcome of a probe against one base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The instance answered the JSON search API; `sample` is the one-line
    /// test-search result (the first hit, or "(no results)").
    Up { sample: String },
    /// The instance is up but refuses the JSON API (403): `fix` is the exact
    /// settings change that unblocks it.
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

/// The exact fix shared by the probe and the `web_search` tool: stock
/// SearXNG refuses `format=json` unless its settings allow it, so the error
/// must name the fix, not just the status code.
pub const JSON_BLOCKED_FIX: &str =
    "set `search.formats: [html, json]` in settings.yml (search section) and restart"; // i18n-exempt: the AI reads this (web_search tool), not the user

/// The full 403 explanation (URL-less; the caller shows the URL).
#[must_use]
pub fn json_blocked_message() -> String {
    ta(
        "setup-searxng-json-blocked",
        &[("fix", JSON_BLOCKED_FIX.to_string())],
    )
}

/// Probe a SearXNG base URL with the JSON search API.
///
/// `Up` requires HTTP 200 AND a parseable JSON body with a `results` array
/// (an empty array is fine). A 403 is reported specifically: SearXNG returns
/// it when `json` is missing from the `search.formats` allowlist.
#[must_use]
pub fn probe(base_url: &str) -> ProbeOutcome {
    let base = normalize(base_url);
    let url = format!("{base}/search");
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
                    ta("setup-searxng-timeout", &[("base", base.to_string())])
                } else if err.is_connect() {
                    ta(
                        "setup-searxng-nothing-listening",
                        &[("base", base.to_string())],
                    )
                } else {
                    ta(
                        "setup-searxng-request-failed",
                        &[("base", base.to_string()), ("err", err.to_string())],
                    )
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
            reason: ta(
                "setup-searxng-http-status",
                &[("base", base.to_string()), ("status", status.to_string())],
            ),
        };
    }
    let body = match response.text() {
        Ok(body) => body,
        Err(err) => {
            return ProbeOutcome::Down {
                reason: ta(
                    "setup-searxng-read-failed",
                    &[("base", base.to_string()), ("err", err.to_string())],
                ),
            };
        }
    };
    let value: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => {
            return ProbeOutcome::Down {
                reason: ta("setup-searxng-not-json", &[("base", base.to_string())]),
            };
        }
    };
    let sample = first_result_line(&value).unwrap_or_else(|| t("setup-searxng-no-results"));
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
        .map_or_else(|| t("setup-searxng-no-title"), str::to_owned);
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

/// The connect screen's one address field, as a base URL.
///
/// The user types or pastes a single address — `http://192.0.2.1:3000`,
/// `https://search.example.com/searxng`, or the browser URL of a search page
/// (`http://box:8888/search`). A missing scheme becomes `http://`, trailing
/// `/` characters go, and a pasted `/search` suffix goes too: the JSON
/// search endpoint is appended by the probe itself and is never stored or
/// shown. An explicit port, an `https` scheme, and a path prefix survive.
/// `None` when there is nothing to test (empty, or nothing but a scheme).
#[must_use]
pub fn base_url(address: &str) -> Option<String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    // Only a scheme (`http://`) is nothing to test.
    let after_scheme = with_scheme
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(&with_scheme);
    if after_scheme.is_empty() || after_scheme.chars().all(|c| c == '/') {
        return None;
    }
    Some(strip_endpoint_suffix(&with_scheme, "/search"))
}

/// Drop trailing `/` characters and a pasted internal endpoint suffix from a
/// URL. The suffix is only stripped while an authority remains, so a host
/// literally named like the suffix (`http://search`) is never mangled.
fn strip_endpoint_suffix(url: &str, suffix: &str) -> String {
    let mut current = url.to_owned();
    loop {
        let trimmed = current.trim_end_matches('/');
        let stripped = trimmed
            .strip_suffix(suffix)
            .filter(|rest| rest.contains("://"))
            .map_or_else(|| trimmed.to_owned(), str::to_owned);
        if stripped == current {
            return stripped;
        }
        current = stripped;
    }
}

/// The base URLs detection probes, in order: the config's
/// `tools.searxng.base_url` (when set), a running private instance from the
/// sidecar's state file, then the common local ports. Duplicates (by
/// normalized form) are dropped, order preserved.
#[must_use]
pub fn candidates(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |out: &mut Vec<String>, url: &str| {
        let normalized = normalize(url);
        if !normalized.is_empty() && !out.iter().any(|existing| existing == &normalized) {
            out.push(normalized);
        }
    };
    if config.tools.searxng.enabled && !config.tools.searxng.managed {
        if let Some(url) = &config.tools.searxng.base_url {
            push(&mut out, url);
        }
    }
    if let Some(live) = running_managed_instance() {
        push(&mut out, &live);
    }
    for port in COMMON_LOCAL_PORTS {
        push(&mut out, &format!("http://localhost:{port}"));
    }
    out
}

/// A recorded private instance's base URL, when one is in the state file.
///
/// Deliberately **no HTTP probe** (task 047): this is called on the UI thread
/// when the setup screen opens, and a health probe there meant a full
/// `REUSE_PROBE_TIMEOUT` (1 s) freeze whenever the recorded port was filtered
/// (a VPN or a firewall). The background detection probes the URL properly a
/// moment later — it is just another candidate then.
#[must_use]
pub fn running_managed_instance() -> Option<String> {
    let sidecar = SearxngSidecar::new()?;
    sidecar.recorded_instance().map(|info| info.base_url())
}

/// Where Basher installs its private instance, when a home directory exists.
#[must_use]
pub fn managed_install_dir() -> Option<PathBuf> {
    crate::sidecar::searxng::SearxngPaths::default_dirs().map(|paths| paths.install_root)
}

/// Whether a complete private install already exists on this machine.
#[must_use]
pub fn managed_installed() -> bool {
    managed_install_dir().is_some_and(|dir| crate::sidecar::searxng::is_installed(&dir))
}

/// Probe every candidate in parallel (one thread each) and return the
/// `(base_url, outcome)` per candidate in candidate order. A crashed probe
/// thread yields no row — unreachable is the safe default.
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

/// Wrap a detail line at 76 characters into at most two lines, so a long
/// 403 fix or failure reason stays visible instead of being clipped.
#[must_use]
pub fn wrap_detail(text: &str) -> Vec<String> {
    const WIDTH: usize = 76;
    if text.len() <= WIDTH {
        return vec![text.to_owned()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split(' ') {
        if current.is_empty() {
            current.push_str(word);
        } else if current.len() + 1 + word.len() <= WIDTH {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(current.clone());
            current.clear();
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

// ───────────────────────────────────────────────────────────────────────────
// The sub-flow state machine
// ───────────────────────────────────────────────────────────────────────────

/// The outcome of a background detection/install thread, shared with the
/// view (written by the thread, read between frames).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetupProgress {
    /// The last human-readable progress line.
    pub detail: String,
    /// The private install's last reported sidecar stage.
    pub stage: Option<SearxngStage>,
    /// The per-candidate probe results, in candidate order.
    pub results: Vec<(String, ProbeOutcome)>,
    /// A usable instance was found: `(base_url, test-search sample)`.
    pub found: Option<(String, String)>,
    /// A connect-test result (`base_url`, outcome), consumed by the tick.
    pub test: Option<(String, ProbeOutcome)>,
    /// The private install's outcome: the instance URL plus its test-search
    /// sample, or the failure reason.
    pub outcome: Option<Result<(String, String), String>>,
    /// The thread finished.
    pub done: bool,
}

/// One option on the mode screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeOption {
    /// Use the instance detection found at this URL.
    UseFound(String),
    /// Type an address and test it.
    Connect,
    /// Let Basher install and run its own instance.
    InstallPrivate,
    /// No web search.
    Off,
}

/// The mode screen's options, given what detection found. Pure.
#[must_use]
pub fn mode_options(found: Option<&(String, String)>) -> Vec<ModeOption> {
    let mut options = Vec::new();
    if let Some((url, _)) = found {
        options.push(ModeOption::UseFound(url.clone()));
    }
    options.push(ModeOption::Connect);
    options.push(ModeOption::InstallPrivate);
    options.push(ModeOption::Off);
    options
}

/// The `(label, note)` of a mode option.
#[must_use]
pub fn mode_line(option: &ModeOption) -> (String, String) {
    match option {
        ModeOption::UseFound(url) => (
            ta("setup-searxng-mode-found", &[("url", url.to_string())]),
            t("setup-searxng-mode-found-note"),
        ),
        ModeOption::Connect => (
            t("setup-searxng-mode-connect"),
            t("setup-searxng-mode-connect-note"),
        ),
        ModeOption::InstallPrivate => (
            t("setup-searxng-mode-install"),
            t("setup-searxng-mode-install-note"),
        ),
        ModeOption::Off => (
            t("setup-searxng-mode-off"),
            t("setup-searxng-mode-off-note"),
        ),
    }
}

/// A phase of the web-search setup sub-flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupPhase {
    /// Probing for a running instance in a background thread.
    Detecting,
    /// The decision screen: use what was found, connect, install, or off.
    Mode {
        /// The usable instance detection found, if any.
        found: Option<(String, String)>,
        /// An instance that answered but refuses the JSON API (403): its fix
        /// is shown as a warning.
        warning: Option<String>,
        /// The focused option index.
        focus: usize,
    },
    /// Type an address and test it (the LLM-endpoint-style screen).
    Connect {
        /// Carried so `Esc` can go back to the mode screen with its options.
        found: Option<(String, String)>,
        address: String,
        /// The last test outcome (`None` = never tested).
        test: Option<ProbeOutcome>,
        /// A test is in flight.
        testing: bool,
    },
    /// Consent to download the private instance.
    Consent { dir: String },
    /// The consented install runs; the sidecar reports stages.
    Installing {
        stage: Option<SearxngStage>,
        detail: String,
    },
    /// Success: the draft config is wired and the test search is shown.
    Success {
        base_url: String,
        managed: bool,
        sample: String,
    },
    /// Failure: a clear message; the config was not touched.
    Failed { message: String, dir: String },
}

/// The setup sub-flow: the phase, the background thread's handle, and the
/// install facts the pure logic needs (injected so tests never touch the
/// real home directory).
#[derive(Debug, Clone)]
pub struct SearxngSetup {
    /// The current phase.
    pub phase: SetupPhase,
    /// The background thread's progress state.
    pub progress: Option<Arc<Mutex<SetupProgress>>>,
    /// Where the private instance is (or would be) installed.
    pub install_dir: Option<PathBuf>,
    /// Whether a complete private install already exists (snapshot).
    pub installed: bool,
}

impl SearxngSetup {
    /// Open the sub-flow on the mode screen with everything detected, using
    /// the real machine's install facts.
    #[must_use]
    pub fn starting_detection(candidates: Vec<String>) -> Self {
        let install_dir = managed_install_dir();
        let installed = managed_installed();
        let progress = Arc::new(Mutex::new(SetupProgress::default()));
        spawn_detection(candidates, progress.clone());
        Self {
            phase: SetupPhase::Detecting,
            progress: Some(progress),
            install_dir,
            installed,
        }
    }

    /// A sub-flow in `phase` with explicit install facts (tests: the real
    /// `starting_detection` resolves the machine's own paths).
    #[cfg(test)]
    #[must_use]
    pub fn with_paths(phase: SetupPhase, install_dir: Option<PathBuf>, installed: bool) -> Self {
        Self {
            phase,
            progress: None,
            install_dir,
            installed,
        }
    }
}

/// What the user wants to do in the sub-flow — the shared vocabulary for
/// keyboard and mouse (every mouse action has a key equivalent because both
/// compile to the same intent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupIntent {
    /// Move the option/field focus.
    MoveFocus(isize),
    /// Confirm the focused thing: run a mode option, save the connect screen's
    /// address (the reachability check is advisory — DC-114), consent to the
    /// install, or close a terminal phase.
    Activate,
    /// Run the connect test (host spawns the probe thread).
    Test,
    /// Type a character into the focused connect field.
    Input(char),
    /// Delete the last character of the focused connect field.
    Backspace,
    /// Go back one screen (connect → mode).
    Back,
    /// From the failure screen: go to the connect screen instead of retrying.
    ConnectInstead,
    /// Skip web search entirely: disable the tool in the draft config and
    /// close (a bare machine can never be stuck).
    Skip,
    /// Close the sub-flow without changing anything.
    Close,
    /// Nothing (keys the current phase does not bind).
    Noop,
}

/// What the host must do after an intent was applied: only the effects that
/// need a host-side thread spawn, plus the close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupHostAction {
    /// Nothing for the host.
    None,
    /// Close the sub-flow.
    Close,
    /// Start (or install) the private instance in this directory: the host
    /// spawns the sidecar thread.
    StartPrivate { dir: PathBuf },
    /// Probe this URL: the host spawns the connect-test thread.
    TestConnect { url: String },
}

/// Apply a user intent to the sub-flow.
pub fn setup_handle(
    setup: &mut SearxngSetup,
    config: &mut Config,
    intent: SetupIntent,
) -> SetupHostAction {
    if intent == SetupIntent::Close {
        return SetupHostAction::Close;
    }
    // Skip is the explicit "no web search": it disables the tool in the
    // draft config (saved when the host finishes) and closes — valid from
    // ANY phase.
    if intent == SetupIntent::Skip {
        config.tools.searxng.enabled = false;
        return SetupHostAction::Close;
    }
    match setup.phase.clone() {
        SetupPhase::Detecting | SetupPhase::Installing { .. } => SetupHostAction::None,
        SetupPhase::Mode {
            found,
            warning,
            focus,
        } => handle_mode(setup, config, &found, warning, focus, intent),
        SetupPhase::Connect {
            found,
            address,
            test,
            testing,
        } => handle_connect(setup, config, found, address, test, testing, intent),
        SetupPhase::Consent { dir } => match intent {
            SetupIntent::Activate => SetupHostAction::StartPrivate {
                dir: PathBuf::from(dir),
            },
            _ => SetupHostAction::None,
        },
        // Success/Failed: Enter closes (retrying an install failure first).
        SetupPhase::Success { .. } => match intent {
            SetupIntent::Activate => SetupHostAction::Close,
            _ => SetupHostAction::None,
        },
        SetupPhase::Failed { dir, .. } => match intent {
            // Retry the install (idempotent: it resumes where it stopped).
            SetupIntent::Activate => SetupHostAction::StartPrivate {
                dir: PathBuf::from(dir),
            },
            // "connect instead" — the other way to get web search.
            SetupIntent::ConnectInstead => {
                let address = config
                    .tools
                    .searxng
                    .base_url
                    .as_deref()
                    .and_then(base_url)
                    .unwrap_or_else(|| DEFAULT_LOCAL_URL.to_owned());
                setup.phase = SetupPhase::Connect {
                    found: None,
                    address,
                    test: None,
                    testing: false,
                };
                SetupHostAction::None
            }
            _ => SetupHostAction::None,
        },
    }
}

/// The mode screen's intent handling.
fn handle_mode(
    setup: &mut SearxngSetup,
    config: &mut Config,
    found: &Option<(String, String)>,
    warning: Option<String>,
    focus: usize,
    intent: SetupIntent,
) -> SetupHostAction {
    let options = mode_options(found.as_ref());
    let set_focus = |setup: &mut SearxngSetup, focus: usize| {
        if let SetupPhase::Mode { focus: current, .. } = &mut setup.phase {
            *current = focus;
        }
    };
    match intent {
        SetupIntent::MoveFocus(delta) => {
            let count = options.len().max(1) as isize;
            let next = (focus as isize + delta).rem_euclid(count) as usize;
            set_focus(setup, next);
            SetupHostAction::None
        }
        SetupIntent::Back => SetupHostAction::Close,
        SetupIntent::Activate => {
            let Some(option) = options.get(focus).cloned() else {
                return SetupHostAction::None;
            };
            match option {
                ModeOption::UseFound(url) => {
                    // Already probed: the sample comes from detection.
                    let sample = found
                        .as_ref()
                        .map(|(_, sample)| sample.clone())
                        .unwrap_or_default();
                    wire_connected(config, &url);
                    setup.phase = SetupPhase::Success {
                        base_url: normalize(&url),
                        managed: false,
                        sample,
                    };
                    SetupHostAction::None
                }
                ModeOption::Connect => {
                    let address = match found {
                        Some((url, _)) => {
                            base_url(&url).unwrap_or_else(|| DEFAULT_LOCAL_URL.to_owned())
                        }
                        None => DEFAULT_LOCAL_URL.to_owned(),
                    };
                    setup.phase = SetupPhase::Connect {
                        found: found.clone(),
                        address,
                        test: None,
                        testing: false,
                    };
                    SetupHostAction::None
                }
                ModeOption::InstallPrivate => match setup.install_dir.clone() {
                    Some(dir) => {
                        if setup.installed {
                            // Already on disk: just start it, no consent
                            // screen for a download that will not happen.
                            SetupHostAction::StartPrivate { dir }
                        } else {
                            setup.phase = SetupPhase::Consent {
                                dir: dir.display().to_string(),
                            };
                            SetupHostAction::None
                        }
                    }
                    None => {
                        // No home directory: honest, and still no trap.
                        let _ = warning;
                        config.tools.searxng.enabled = false;
                        SetupHostAction::Close
                    }
                },
                ModeOption::Off => {
                    config.tools.searxng.enabled = false;
                    SetupHostAction::Close
                }
            }
        }
        _ => SetupHostAction::None,
    }
}

/// The connect screen's intent handling. One field: the keyboard always
/// edits the address.
fn handle_connect(
    setup: &mut SearxngSetup,
    config: &mut Config,
    found: Option<(String, String)>,
    address: String,
    test: Option<ProbeOutcome>,
    testing: bool,
    intent: SetupIntent,
) -> SetupHostAction {
    let compose = || base_url(&address);
    match intent {
        // The test runs against whatever the address currently says.
        SetupIntent::Test => {
            if testing {
                return SetupHostAction::None;
            }
            let Some(url) = compose() else {
                set_connect(setup, &|phase| {
                    if let SetupPhase::Connect { test, .. } = phase {
                        *test = Some(ProbeOutcome::Down {
                            reason: t("setup-type-address-first"),
                        });
                    }
                });
                return SetupHostAction::None;
            };
            if let SetupPhase::Connect { testing, test, .. } = &mut setup.phase {
                *testing = true;
                *test = None;
            }
            SetupHostAction::TestConnect { url }
        }
        // One field only: there is nothing to move the focus between.
        SetupIntent::MoveFocus(_) => SetupHostAction::None,
        SetupIntent::Input(c) => {
            if let SetupPhase::Connect { address, test, .. } = &mut setup.phase {
                address.push(c);
                *test = None;
            }
            SetupHostAction::None
        }
        SetupIntent::Backspace => {
            if let SetupPhase::Connect { address, test, .. } = &mut setup.phase {
                address.pop();
                *test = None;
            }
            SetupHostAction::None
        }
        SetupIntent::Back => {
            setup.phase = SetupPhase::Mode {
                found,
                warning: None,
                focus: 1,
            };
            SetupHostAction::None
        }
        // DC-114: the reachability check is ADVISORY, never a gate. Enter saves
        // the address the user typed — carrying the test's sample when the
        // probe happened to pass, or a plain "saved, not tested" note
        // otherwise. A failed or absent test never blocks the save; the
        // explicit "skip" (`s`) stays the way to leave web search off.
        SetupIntent::Activate => {
            let Some(url) = compose() else {
                // Nothing to save yet: report and stay.
                set_connect(setup, &|phase| {
                    if let SetupPhase::Connect { test, .. } = phase {
                        *test = Some(ProbeOutcome::Down {
                            reason: t("setup-type-address-first"),
                        });
                    }
                });
                return SetupHostAction::None;
            };
            let sample = match test {
                Some(ProbeOutcome::Up { sample }) => sample,
                _ => t("setup-searxng-saved-untested"),
            };
            wire_connected(config, &url);
            setup.phase = SetupPhase::Success {
                base_url: normalize(&url),
                managed: false,
                sample,
            };
            SetupHostAction::None
        }
        _ => SetupHostAction::None,
    }
}

/// Mutate the connect phase in place (helper for the early-return paths).
fn set_connect(setup: &mut SearxngSetup, update: &dyn Fn(&mut SetupPhase)) {
    update(&mut setup.phase);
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

    // A live install streams its stage + detail into the phase.
    if let SetupPhase::Installing { stage, detail } = &mut setup.phase {
        *stage = report.stage;
        if !report.detail.is_empty() {
            detail.clone_from(&report.detail);
        }
    }

    // A finished connect test lands on the connect screen (and is consumed so
    // the next test starts clean).
    if let Some((url, outcome)) = report.test.clone() {
        let current = match &setup.phase {
            SetupPhase::Connect { address, .. } => base_url(address),
            _ => None,
        };
        if current.as_deref() == Some(url.as_str()) {
            if let SetupPhase::Connect { test, testing, .. } = &mut setup.phase {
                *test = Some(outcome);
                *testing = false;
            }
        }
        if let Ok(mut state) = progress.lock() {
            state.test = None;
        }
    }

    if !report.done {
        return;
    }

    match &setup.phase {
        SetupPhase::Detecting => {
            let results = report.results.clone();
            let usable =
                results
                    .iter()
                    .find(|(_, outcome)| outcome.is_up())
                    .map(|(url, outcome)| match outcome {
                        ProbeOutcome::Up { sample } => (url.clone(), sample.clone()),
                        _ => (url.clone(), String::new()),
                    });
            // An instance that answered 403 is worth naming: the fix is one
            // settings line away.
            let warning = results.iter().find_map(|(url, outcome)| match outcome {
                ProbeOutcome::JsonBlocked { fix } => Some(ta(
                    "setup-searxng-blocks-json",
                    &[("url", url.to_string()), ("fix", fix.clone())],
                )),
                _ => None,
            });
            setup.phase = SetupPhase::Mode {
                found: usable,
                warning,
                focus: 0,
            };
        }
        SetupPhase::Installing { .. } => {
            let dir = setup
                .install_dir
                .as_ref()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default();
            match report.outcome.clone() {
                Some(Ok((base_url, sample))) => {
                    // Success is the ONLY path that enables a managed instance.
                    wire_managed(config);
                    setup.phase = SetupPhase::Success {
                        base_url,
                        managed: true,
                        sample,
                    };
                }
                Some(Err(message)) => {
                    setup.phase = SetupPhase::Failed { message, dir };
                }
                // A thread that ends without a result must never leave the
                // wizard on "installing…" forever.
                None => {
                    setup.phase = SetupPhase::Failed {
                        message: t("setup-searxng-install-no-result"),
                        dir,
                    };
                }
            }
        }
        _ => {}
    }
}

/// Whether the sub-flow is waiting on a background thread (the host loop
/// uses this to repaint at the in-flight cadence).
///
/// A `Detecting`/`Installing` phase counts as in flight for as long as its
/// progress handle exists — **not** only until the thread reports `done`.
/// The report is consumed by [`setup_tick`], which is what moves the phase on;
/// returning "idle" the moment the thread finishes would let the host block
/// on input before it ever ticked, leaving the finished report unapplied (the
/// wizard would sit on "installing…" forever). The handle is dropped with the
/// phase, so this still ends exactly one tick after the thread finishes.
#[must_use]
pub fn setup_in_flight(setup: &Option<SearxngSetup>) -> bool {
    setup.as_ref().is_some_and(searxng_busy)
}

/// Whether this setup is waiting on a background thread. The settings panel
/// owns its `SearxngSetup` behind a [`Subflow`](crate::settings) enum rather
/// than an `Option<SearxngSetup>`, so it asks this directly.
///
/// See [`setup_in_flight`] for why a `Detecting`/`Installing` phase counts as
/// busy for as long as its progress handle exists.
#[must_use]
pub fn searxng_busy(setup: &SearxngSetup) -> bool {
    match &setup.phase {
        SetupPhase::Detecting | SetupPhase::Installing { .. } => setup.progress.is_some(),
        SetupPhase::Connect { testing, .. } => *testing,
        _ => false,
    }
}

/// Clear a shared progress report before a new job starts.
///
/// The handle is reused across a sub-flow's steps (detection → install →
/// connect tests), and a *finished* job leaves `done` — and its payload — set.
/// Without this reset the next phase's first tick would read the previous
/// job's `done` and "complete" instantly with no result (the exact bug that
/// made a fresh install report "the install ended without reporting a
/// result").
fn reset_progress(progress: &Arc<Mutex<SetupProgress>>) {
    if let Ok(mut state) = progress.lock() {
        *state = SetupProgress::default();
    }
}

/// Spawn the detection thread (probe every candidate, then report).
pub fn spawn_detection(candidates: Vec<String>, progress: Arc<Mutex<SetupProgress>>) {
    reset_progress(&progress);
    std::thread::spawn(move || {
        let results = probe_all(&candidates);
        if let Ok(mut state) = progress.lock() {
            state.results = results;
            state.done = true;
        }
    });
}

/// Mark the connect screen as testing and spawn the probe thread; the tick
/// applies the result. `url` is what the fields composed to.
pub fn start_connect_test(setup: &mut SearxngSetup, url: String) {
    let progress = setup
        .progress
        .clone()
        .unwrap_or_else(|| Arc::new(Mutex::new(SetupProgress::default())));
    reset_progress(&progress);
    let sink = progress.clone();
    std::thread::spawn(move || {
        let outcome = probe(&url);
        if let Ok(mut state) = sink.lock() {
            state.test = Some((url, outcome));
        }
    });
    setup.progress = Some(progress);
    if let SetupPhase::Connect { testing, .. } = &mut setup.phase {
        *testing = true;
    }
}

/// Run the private install: the sidecar installs and starts the instance,
/// then one probe confirms it is actually *usable* (the JSON API, not just a
/// listening port). Reports through `progress` and finishes with `outcome`.
pub fn run_private_install(sidecar: &SearxngSidecar, progress: &Arc<Mutex<SetupProgress>>) {
    let report = |p: crate::sidecar::searxng::SearxngProgress| {
        if let Ok(mut state) = progress.lock() {
            state.stage = Some(p.stage);
            state.detail = p.detail;
        }
    };
    let outcome = match sidecar.ensure_running_with_progress(&report) {
        Ok(info) => usable_outcome(sidecar, &info),
        Err(err) => Err(err.to_string()),
    };
    if let Ok(mut state) = progress.lock() {
        state.outcome = Some(outcome);
        state.done = true;
    }
}

/// How many times the post-install "is it usable" search is attempted, and
/// how long to wait between attempts.
const PROBE_ATTEMPTS: u32 = 3;
const PROBE_RETRY_DELAY: Duration = Duration::from_secs(2);

/// What a success with a slow first search reports as its sample.
fn slow_search_note() -> String {
    t("setup-searxng-first-search-slow")
}

/// Confirm the freshly started private instance is usable.
///
/// A first search can be slow — SearXNG waits for every engine, and a hanging
/// engine (or a CAPTCHA) routinely pushes it past the probe timeout. The
/// install is not a failure in that case, so: retry the search a couple of
/// times, and accept "the server answers /healthz" as success — the wizard's
/// promise is "installed and running", never "every engine is fast today".
/// A JSON-blocked instance is still an honest failure: it is our own
/// settings, so it is actionable.
fn usable_outcome(
    sidecar: &SearxngSidecar,
    info: &SearxngInfo,
) -> Result<(String, String), String> {
    let base = info.base_url();
    let mut last = None;
    for attempt in 0..PROBE_ATTEMPTS {
        match probe(&base) {
            ProbeOutcome::Up { sample } => return Ok((base, sample)),
            ProbeOutcome::JsonBlocked { fix } => {
                return Err(ta(
                    "setup-searxng-private-blocks-json",
                    &[("fix", fix.clone())],
                ));
            }
            ProbeOutcome::Down { reason } => last = Some(reason),
        }
        if attempt + 1 < PROBE_ATTEMPTS {
            std::thread::sleep(PROBE_RETRY_DELAY);
        }
    }
    if sidecar.healthy_instance().is_some() {
        return Ok((base, slow_search_note()));
    }
    Err(last.unwrap_or_else(|| ta("setup-searxng-private-no-answer", &[("base", base.clone())])))
}

/// Spawn the private install thread (detached, like the sidecar install: if
/// the user cancels or quits, the thread dies with the process).
pub fn spawn_private_install(sidecar: SearxngSidecar, progress: Arc<Mutex<SetupProgress>>) {
    reset_progress(&progress);
    std::thread::spawn(move || run_private_install(&sidecar, &progress));
}

/// Wire an instance the user runs: enable the tool and point it at that URL.
pub fn wire_connected(config: &mut Config, base_url: &str) {
    config.tools.searxng.enabled = true;
    config.tools.searxng.managed = false;
    config.tools.searxng.base_url = Some(normalize(base_url));
}

/// Wire Basher's private instance: enable the tool and mark it managed — the
/// live port is resolved at run time (it is dynamic by design).
pub fn wire_managed(config: &mut Config) {
    config.tools.searxng.enabled = true;
    config.tools.searxng.managed = true;
    config.tools.searxng.base_url = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(intent: SetupIntent) -> SetupIntent {
        intent
    }

    fn mode_setup(found: Option<(String, String)>, installed: bool) -> SearxngSetup {
        SearxngSetup::with_paths(
            SetupPhase::Mode {
                found,
                warning: None,
                focus: 0,
            },
            Some(PathBuf::from("/tmp/searxng")),
            installed,
        )
    }

    fn connect_setup(address: &str) -> SearxngSetup {
        SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: None,
                address: address.to_owned(),
                test: None,
                testing: false,
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        )
    }

    #[test]
    fn base_url_defaults_the_scheme_and_keeps_ports_and_paths() {
        // A missing scheme becomes http://.
        assert_eq!(
            base_url("localhost:8888").as_deref(),
            Some("http://localhost:8888")
        );
        // An explicit port survives.
        assert_eq!(
            base_url("http://localhost:8888").as_deref(),
            Some("http://localhost:8888")
        );
        // https and a path prefix survive.
        assert_eq!(
            base_url("https://search.example.com/searxng").as_deref(),
            Some("https://search.example.com/searxng")
        );
        // Surrounding whitespace is trimmed.
        assert_eq!(
            base_url("  http://box:8080  ").as_deref(),
            Some("http://box:8080")
        );
    }

    #[test]
    fn base_url_strips_trailing_slashes_and_the_search_suffix() {
        assert_eq!(
            base_url("http://localhost:8888/").as_deref(),
            Some("http://localhost:8888")
        );
        // The user pastes a browser URL; the /search endpoint is ours.
        assert_eq!(
            base_url("http://box:8888/search").as_deref(),
            Some("http://box:8888")
        );
        assert_eq!(
            base_url("http://box:8888/search/").as_deref(),
            Some("http://box:8888")
        );
        // A host literally named like the suffix is never mangled.
        assert_eq!(base_url("http://search").as_deref(), Some("http://search"));
    }

    #[test]
    fn base_url_is_none_when_there_is_nothing_to_test() {
        assert_eq!(base_url(""), None);
        assert_eq!(base_url("   "), None);
        assert_eq!(base_url("http://"), None);
        assert_eq!(base_url("http:///"), None);
    }

    #[test]
    fn mode_options_offer_the_found_instance_first() {
        let found = ("http://localhost:8888".to_owned(), "sample".to_owned());
        let options = mode_options(Some(&found));
        assert_eq!(options.len(), 4);
        assert!(matches!(&options[0], ModeOption::UseFound(url) if url == "http://localhost:8888"));
        assert!(matches!(options[1], ModeOption::Connect));
        assert!(matches!(options[2], ModeOption::InstallPrivate));
        assert!(matches!(options[3], ModeOption::Off));

        let options = mode_options(None);
        assert_eq!(options.len(), 3);
        assert!(matches!(options[0], ModeOption::Connect));
    }

    #[test]
    fn mode_use_found_wires_the_url_and_succeeds() {
        let found = ("http://box:8080/".to_owned(), "hit — http://x".to_owned());
        let mut setup = mode_setup(Some(found), false);
        let mut config = Config::default();
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled);
        assert!(!config.tools.searxng.managed);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://box:8080")
        );
        assert!(matches!(
            setup.phase,
            SetupPhase::Success { managed: false, .. }
        ));
    }

    #[test]
    fn mode_install_asks_for_consent_then_starts() {
        let mut setup = mode_setup(None, false);
        let mut config = Config::default();
        // Option 0 is Connect when nothing was found; walk to InstallPrivate.
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1)));
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(matches!(setup.phase, SetupPhase::Consent { .. }));
        // Consent starts the install.
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(
            action,
            SetupHostAction::StartPrivate {
                dir: PathBuf::from("/tmp/searxng")
            }
        );
        // The consent path never touches the config.
        assert!(!config.tools.searxng.enabled);
    }

    #[test]
    fn mode_install_skips_consent_when_already_installed() {
        let mut setup = mode_setup(None, true);
        let mut config = Config::default();
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1)));
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(
            action,
            SetupHostAction::StartPrivate {
                dir: PathBuf::from("/tmp/searxng")
            }
        );
    }

    #[test]
    fn mode_off_disables_and_closes() {
        let mut setup = mode_setup(None, false);
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1))); // InstallPrivate
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1))); // Off
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::Close);
        assert!(!config.tools.searxng.enabled);
    }

    #[test]
    fn mode_connect_opens_the_connect_screen_prefilled() {
        let found = ("http://box:8080".to_owned(), "s".to_owned());
        let mut setup = mode_setup(Some(found), false);
        let mut config = Config::default();
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1))); // Connect
        setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        match &setup.phase {
            SetupPhase::Connect { address, .. } => {
                assert_eq!(address, "http://box:8080");
            }
            other => panic!("expected Connect, got {other:?}"),
        }
        // ...and Enter saves the typed address (DC-114: the check is advisory).
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://box:8080")
        );
    }

    #[test]
    fn connect_typing_and_test_flow() {
        let mut setup = connect_setup("http://localhost");
        let mut config = Config::default();
        // The keyboard always edits the one address field; a focus move is a
        // no-op now that there is a single field.
        setup_handle(&mut setup, &mut config, key(SetupIntent::MoveFocus(1)));
        for c in ":8888".chars() {
            setup_handle(&mut setup, &mut config, key(SetupIntent::Input(c)));
        }
        // Backspace works too.
        setup_handle(&mut setup, &mut config, key(SetupIntent::Backspace));
        setup_handle(&mut setup, &mut config, key(SetupIntent::Input('8')));
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Test));
        assert_eq!(
            action,
            SetupHostAction::TestConnect {
                url: "http://localhost:8888".to_owned()
            }
        );
        match &setup.phase {
            SetupPhase::Connect { testing, test, .. } => {
                assert!(testing);
                assert!(test.is_none());
            }
            other => panic!("expected Connect, got {other:?}"),
        }
    }

    /// DC-114: the reachability check is advisory — Enter on the connect screen
    /// saves the typed address whether or not a test ran or passed.
    #[test]
    fn connect_saves_the_typed_address_without_a_test() {
        // Untested → still saves.
        let mut setup = connect_setup("http://localhost:8888");
        let mut config = Config::default();
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled);
        assert!(!config.tools.searxng.managed);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );
        assert!(matches!(
            setup.phase,
            SetupPhase::Success { managed: false, .. }
        ));

        // Tested and failing → still saves (a warning to weigh, not a wall).
        let mut setup = connect_setup("http://localhost:8888");
        let mut config = Config::default();
        if let SetupPhase::Connect { test, .. } = &mut setup.phase {
            *test = Some(ProbeOutcome::Down {
                reason: "nothing is listening".to_owned(),
            });
        }
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://localhost:8888")
        );

        // Tested and passing → saves, carrying the test's sample.
        let mut setup = connect_setup("http://localhost:8888");
        let mut config = Config::default();
        if let SetupPhase::Connect { test, .. } = &mut setup.phase {
            *test = Some(ProbeOutcome::Up {
                sample: "hit — http://x".to_owned(),
            });
        }
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled);
        match setup.phase {
            SetupPhase::Success { sample, .. } => assert_eq!(sample, "hit — http://x"),
            other => panic!("expected Success, got {other:?}"),
        }
    }

    /// DC-114: an EMPTY address has nothing to save — Enter reports and stays
    /// (never silently turns web search off).
    #[test]
    fn connect_enter_with_no_address_stays() {
        let mut setup = connect_setup("");
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(action, SetupHostAction::None);
        assert!(config.tools.searxng.enabled, "an empty save is not an off");
        match &setup.phase {
            SetupPhase::Connect { test, .. } => {
                assert!(
                    matches!(test, Some(ProbeOutcome::Down { reason }) if reason.contains("address"))
                );
            }
            other => panic!("expected Connect, got {other:?}"),
        }
    }

    #[test]
    fn connect_test_with_no_address_reports_it() {
        let mut setup = connect_setup("");
        let mut config = Config::default();
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Test));
        assert_eq!(action, SetupHostAction::None);
        match &setup.phase {
            SetupPhase::Connect { test, testing, .. } => {
                assert!(!testing);
                assert!(
                    matches!(test, Some(ProbeOutcome::Down { reason }) if reason.contains("address"))
                );
            }
            other => panic!("expected Connect, got {other:?}"),
        }
    }

    #[test]
    fn connect_back_returns_to_the_mode_screen() {
        let found = ("http://box:8080".to_owned(), "s".to_owned());
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Connect {
                found: Some(found.clone()),
                address: "http://box:8080".to_owned(),
                test: None,
                testing: false,
            },
            None,
            false,
        );
        let mut config = Config::default();
        setup_handle(&mut setup, &mut config, key(SetupIntent::Back));
        match setup.phase {
            SetupPhase::Mode {
                found: got, focus, ..
            } => {
                assert_eq!(got, Some(found));
                assert_eq!(focus, 1);
            }
            other => panic!("expected Mode, got {other:?}"),
        }
    }

    #[test]
    fn skip_disables_and_closes_from_every_phase() {
        let phases = vec![
            SetupPhase::Detecting,
            SetupPhase::Mode {
                found: None,
                warning: None,
                focus: 0,
            },
            SetupPhase::Connect {
                found: None,
                address: String::new(),
                test: None,
                testing: false,
            },
            SetupPhase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            SetupPhase::Success {
                base_url: "http://x".to_owned(),
                managed: true,
                sample: String::new(),
            },
            SetupPhase::Failed {
                message: "boom".to_owned(),
                dir: "/tmp/x".to_owned(),
            },
        ];
        for phase in phases {
            let mut setup = SearxngSetup::with_paths(phase.clone(), None, false);
            let mut config = Config::default();
            config.tools.searxng.enabled = true;
            config.tools.searxng.managed = true;
            let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Skip));
            assert_eq!(action, SetupHostAction::Close, "phase {phase:?}");
            assert!(!config.tools.searxng.enabled, "phase {phase:?}");
        }
    }

    #[test]
    fn skip_never_touches_other_config() {
        let mut setup = mode_setup(None, false);
        let mut config = Config::default();
        config.tools.open_terminal.enabled = true;
        config.tools.journal.enabled = false;
        let before = config.clone();
        setup_handle(&mut setup, &mut config, key(SetupIntent::Skip));
        assert_eq!(config.tools.open_terminal, before.tools.open_terminal);
        assert_eq!(config.tools.journal, before.tools.journal);
        assert!(!config.tools.searxng.enabled);
    }

    #[test]
    fn tick_moves_detection_to_the_mode_screen() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            results: vec![
                (
                    "http://localhost:8080".to_owned(),
                    ProbeOutcome::Down {
                        reason: "connection refused".to_owned(),
                    },
                ),
                (
                    "http://localhost:8888".to_owned(),
                    ProbeOutcome::Up {
                        sample: "Title — http://x".to_owned(),
                    },
                ),
            ],
            done: true,
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(SetupPhase::Detecting, None, false);
        setup.progress = Some(progress);
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        match setup.phase {
            SetupPhase::Mode { found, warning, .. } => {
                assert_eq!(
                    found,
                    Some((
                        "http://localhost:8888".to_owned(),
                        "Title — http://x".to_owned()
                    ))
                );
                assert!(warning.is_none());
            }
            other => panic!("expected Mode, got {other:?}"),
        }
        // Detection alone never touches the config.
        assert!(!config.tools.searxng.enabled);
    }

    #[test]
    fn tick_reports_a_403_candidate_as_a_warning() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            results: vec![(
                "http://localhost:8888".to_owned(),
                ProbeOutcome::JsonBlocked {
                    fix: "set `search.formats: [html, json]`".to_owned(),
                },
            )],
            done: true,
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(SetupPhase::Detecting, None, false);
        setup.progress = Some(progress);
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        match setup.phase {
            SetupPhase::Mode { found, warning, .. } => {
                assert!(found.is_none(), "a 403 instance is not usable as-is");
                let warning = warning.expect("a warning");
                assert!(warning.contains("8888"));
                assert!(warning.contains("JSON"));
            }
            other => panic!("expected Mode, got {other:?}"),
        }
    }

    #[test]
    fn tick_streams_the_install_and_wires_a_managed_success() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: "installing dependencies…".to_owned(),
            stage: Some(SearxngStage::Dependencies),
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        );
        setup.progress = Some(progress.clone());
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        match &setup.phase {
            SetupPhase::Installing { stage, detail } => {
                assert_eq!(*stage, Some(SearxngStage::Dependencies));
                assert_eq!(detail, "installing dependencies…");
            }
            other => panic!("expected Installing, got {other:?}"),
        }

        // The thread finishes with a usable instance.
        if let Ok(mut state) = progress.lock() {
            state.outcome = Some(Ok((
                "http://127.0.0.1:41315".to_owned(),
                "Title — http://x".to_owned(),
            )));
            state.done = true;
        }
        setup_tick(&mut setup, &mut config);
        assert!(config.tools.searxng.enabled);
        assert!(config.tools.searxng.managed);
        assert_eq!(config.tools.searxng.base_url, None);
        assert!(matches!(
            setup.phase,
            SetupPhase::Success { managed: true, .. }
        ));
    }

    #[test]
    fn tick_reports_an_install_failure_with_a_retry() {
        let progress = Arc::new(Mutex::new(SetupProgress {
            outcome: Some(Err("dependencies failed".to_owned())),
            done: true,
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            Some(PathBuf::from("/tmp/searxng")),
            false,
        );
        setup.progress = Some(progress);
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        match &setup.phase {
            SetupPhase::Failed { message, dir } => {
                assert!(message.contains("dependencies failed"));
                assert_eq!(dir, "/tmp/searxng");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(!config.tools.searxng.enabled);
        // Enter retries the install (resumes where it stopped).
        let action = setup_handle(&mut setup, &mut config, key(SetupIntent::Activate));
        assert_eq!(
            action,
            SetupHostAction::StartPrivate {
                dir: PathBuf::from("/tmp/searxng")
            }
        );
    }

    #[test]
    fn tick_applies_a_connect_test_to_the_matching_url() {
        let mut setup = connect_setup("http://localhost:8888");
        let progress = Arc::new(Mutex::new(SetupProgress {
            test: Some((
                "http://localhost:8888".to_owned(),
                ProbeOutcome::Up {
                    sample: "hit — http://x".to_owned(),
                },
            )),
            ..Default::default()
        }));
        setup.progress = Some(progress.clone());
        if let SetupPhase::Connect { testing, .. } = &mut setup.phase {
            *testing = true;
        }
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        match &setup.phase {
            SetupPhase::Connect { test, testing, .. } => {
                assert!(test.as_ref().is_some_and(ProbeOutcome::is_up));
                assert!(!testing);
            }
            other => panic!("expected Connect, got {other:?}"),
        }
        // The result was consumed.
        assert!(progress.lock().expect("lock").test.is_none());
    }

    #[test]
    fn in_flight_covers_an_unconsumed_report_too() {
        let setup = mode_setup(None, false);
        assert!(!setup_in_flight(&Some(setup)));

        // Installing stays "in flight" while its progress handle exists —
        // including after the thread reported done, because only the tick
        // consumes that report (and the tick is what moves the phase on).
        let progress = Arc::new(Mutex::new(SetupProgress::default()));
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Installing {
                stage: None,
                detail: String::new(),
            },
            None,
            false,
        );
        setup.progress = Some(progress.clone());
        assert!(setup_in_flight(&Some(setup.clone())));
        if let Ok(mut state) = progress.lock() {
            state.done = true;
        }
        assert!(
            setup_in_flight(&Some(setup.clone())),
            "a finished but unconsumed report must keep the host polling"
        );

        // Once the tick consumes it, the phase moves on and the host may block.
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        assert!(matches!(setup.phase, SetupPhase::Failed { .. }));
        assert!(!setup_in_flight(&Some(setup)));

        // A connect test in flight counts too.
        let mut setup = connect_setup("http://localhost:8888");
        if let SetupPhase::Connect { testing, .. } = &mut setup.phase {
            *testing = true;
        }
        assert!(setup_in_flight(&Some(setup)));
        assert!(!setup_in_flight(&None));
    }

    #[test]
    fn probing_a_dead_port_is_down_not_fatal() {
        // Port 1 on localhost is not a SearXNG instance (and the probe must
        // never panic on the transport error).
        let outcome = probe("http://127.0.0.1:1");
        assert!(matches!(outcome, ProbeOutcome::Down { .. }));
    }

    #[test]
    fn candidates_include_the_config_and_the_common_ports() {
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        config.tools.searxng.base_url = Some("http://box:9999/".to_owned());
        let list = candidates(&config);
        assert_eq!(list[0], "http://box:9999");
        assert!(list.contains(&"http://localhost:8888".to_owned()));
        assert!(list.contains(&"http://localhost:8080".to_owned()));
        // No duplicates.
        let mut sorted = list.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), list.len());
    }

    #[test]
    fn candidates_ignore_the_url_of_a_managed_setup() {
        let mut config = Config::default();
        config.tools.searxng.enabled = true;
        config.tools.searxng.managed = true;
        config.tools.searxng.base_url = Some("http://stale:1234".to_owned());
        let list = candidates(&config);
        assert!(!list.contains(&"http://stale:1234".to_owned()));
    }

    #[test]
    fn wrap_detail_splits_long_text_at_word_boundaries() {
        let text = "word ".repeat(40);
        let lines = wrap_detail(&text);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.len() <= 76, "line too long: {line}");
        }
        assert!(wrap_detail("short").len() == 1);
    }

    #[test]
    fn managed_wiring_sets_the_managed_flag() {
        let mut config = Config::default();
        wire_managed(&mut config);
        assert!(config.tools.searxng.enabled);
        assert!(config.tools.searxng.managed);
        assert_eq!(config.tools.searxng.base_url, None);

        wire_connected(&mut config, "http://box:8080/");
        assert!(config.tools.searxng.enabled);
        assert!(!config.tools.searxng.managed);
        assert_eq!(
            config.tools.searxng.base_url.as_deref(),
            Some("http://box:8080")
        );
    }

    #[test]
    fn a_new_job_clears_the_previous_report() {
        // The real bug this guards: the shared handle keeps `done` (and its
        // payload) after detection finishes, so the install's first tick
        // would read the stale `done` and fail with "ended without reporting
        // a result" — a fresh install reported as failed.
        let progress = Arc::new(Mutex::new(SetupProgress {
            detail: "detection finished".to_owned(),
            results: vec![(
                "http://localhost:8888".to_owned(),
                ProbeOutcome::Down {
                    reason: "unreachable".to_owned(),
                },
            )],
            outcome: Some(Err("stale".to_owned())),
            found: None,
            test: None,
            stage: None,
            done: true,
        }));
        reset_progress(&progress);
        let state = progress.lock().expect("progress lock");
        assert!(
            !state.done,
            "a finished job must not mark the next one done"
        );
        assert!(state.outcome.is_none(), "no stale outcome");
        assert!(state.results.is_empty(), "no stale results");
        assert!(state.detail.is_empty(), "no stale detail");
    }

    #[test]
    fn an_install_over_a_finished_detection_stays_installing() {
        // Model the exact sequence: detection finished (done = true), then
        // the wizard starts the install on the same handle.
        let progress = Arc::new(Mutex::new(SetupProgress {
            results: vec![],
            done: true,
            ..Default::default()
        }));
        let mut setup = SearxngSetup::with_paths(
            SetupPhase::Installing {
                stage: None,
                detail: "starting…".to_owned(),
            },
            Some(PathBuf::from("/tmp/searxng")),
            true,
        );
        setup.progress = Some(progress.clone());
        reset_progress(&progress); // what spawn_private_install does
        let mut config = Config::default();
        setup_tick(&mut setup, &mut config);
        assert!(
            matches!(setup.phase, SetupPhase::Installing { .. }),
            "the install must still be running, got {:?}",
            setup.phase
        );
        assert!(!config.tools.searxng.enabled, "nothing wired yet");
    }
}
