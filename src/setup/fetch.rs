//! The page-fetching setup flow (task 050), shared by the wizard.
//!
//! Three ways forward, mirroring the web-search setup's shape: install
//! Basher's own fetcher (a private uv environment running trafilatura), point
//! Basher at a crawl4ai server you already run (address + port, tested), or
//! leave page fetching off. `s` leaves it off from every phase.
//!
//! The machine is pure apart from the two host actions it asks for
//! ([`HostAction::StartInstall`] and [`HostAction::TestConnect`]) — the host
//! owns the threads — so the whole flow is unit-testable.

use std::sync::{Arc, Mutex};

use crate::config::Config;

/// The three choices on the first screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Install Basher's own fetcher.
    Own,
    /// Connect to a crawl4ai server the user runs.
    Connect,
    /// No page fetching.
    Off,
}

/// The options, in order.
pub const MODES: [Mode; 3] = [Mode::Own, Mode::Connect, Mode::Off];

/// The label and note of one option.
#[must_use]
pub fn mode_line(mode: Mode) -> (&'static str, &'static str) {
    match mode {
        Mode::Own => (
            "Let Basher install its own fetcher",
            "trafilatura in a private environment · ≈20 MB · reads articles and docs",
        ),
        Mode::Connect => (
            "Connect to a crawl4ai server…",
            "type an address and port, then test it · renders JavaScript",
        ),
        Mode::Off => (
            "Don't fetch pages",
            "the AI works from search snippets and its own knowledge",
        ),
    }
}

/// The editable fields of the connect screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The host (or a full base URL).
    Address,
    /// The port.
    Port,
    /// The API key/token, when the service wants one.
    Token,
}

impl Field {
    /// The next field, in the order Enter walks them.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Field::Address => Field::Port,
            Field::Port => Field::Token,
            Field::Token => Field::Address,
        }
    }

    /// The previous field (↑ walks back).
    #[must_use]
    pub fn previous(self) -> Self {
        match self {
            Field::Address => Field::Token,
            Field::Port => Field::Address,
            Field::Token => Field::Port,
        }
    }
}

/// Where the connect test stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectState {
    /// Not tested yet.
    #[default]
    Untested,
    /// A test is in flight.
    Testing,
    /// The server answered: the message is what to show.
    Ok(String),
    /// The test failed: the message says why.
    Failed(String),
}

/// The flow's phases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Pick a mode.
    Choosing {
        /// The focused option (an index into [`MODES`]).
        focus: usize,
    },
    /// Type an address and port for a crawl4ai server.
    Connect {
        /// The host or base URL as typed.
        address: String,
        /// The port as typed.
        port: String,
        /// The focused field.
        focus: Field,
        /// The test's state.
        state: ConnectState,
    },
    /// The managed install's consent.
    Consent {
        /// The install directory, for the screen.
        dir: String,
    },
    /// The install runs on a worker thread.
    Installing {
        /// The last reported step.
        detail: String,
    },
    /// Done.
    Success {
        /// One line describing what is active.
        detail: String,
    },
    /// Something failed.
    Failed {
        /// What to show (already wrapped by the renderer).
        message: String,
    },
}

/// What the host must do after an intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostAction {
    /// Nothing.
    None,
    /// Leave the sub-flow (the config is already updated).
    Close,
    /// Install the managed fetcher (spawn the worker).
    StartInstall,
    /// Probe this crawl4ai base URL (spawn the worker).
    TestConnect {
        /// The composed URL.
        url: String,
        /// The token to present, when one was typed.
        token: String,
    },
}

/// A key, translated by the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// Move the focus by this much.
    MoveFocus(isize),
    /// Enter: choose, install, confirm, retry — whatever the phase means.
    Activate,
    /// Test the typed connection.
    Test,
    /// A typed character.
    Input(char),
    /// Backspace.
    Backspace,
    /// `c`: switch to the connect screen (from the failure screen).
    ConnectInstead,
    /// Back to the mode screen.
    Back,
    /// `s`: leave page fetching off, from anywhere.
    Skip,
    /// Esc.
    Close,
    /// A key the flow does not use.
    None,
}

/// The flow's state.
#[derive(Debug, Clone)]
pub struct FetchSetup {
    /// The current phase.
    pub phase: Phase,
    /// The API key/token typed on the connect screen (a crawl4ai deployment,
    /// or a bridge in front of one, usually wants one). It lives here rather
    /// than in [`Phase::Connect`] because the phase is rebuilt on every
    /// keystroke.
    pub token: String,
    /// The managed environment is already installed (the consent screen is
    /// skipped).
    pub installed: bool,
    /// The worker's progress, while one runs.
    pub progress: Option<Arc<Mutex<Progress>>>,
}

/// The managed install's progress, written by the worker thread.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// The last step's description.
    pub detail: String,
    /// Set once the worker finished (successfully or not).
    pub done: bool,
    /// The failure reason, when it failed.
    pub error: Option<String>,
}

impl FetchSetup {
    /// A flow starting on the mode screen.
    #[must_use]
    pub fn starting(installed: bool) -> Self {
        Self {
            phase: Phase::Choosing { focus: 0 },
            token: String::new(),
            installed,
            progress: None,
        }
    }
}

/// Compose the base URL from the typed address and port: a scheme is added
/// when missing, an empty port leaves the address's own port alone, and a
/// typed port wins over one inside the address (so a URL never has two).
#[must_use]
pub fn compose_url(address: &str, port: &str) -> String {
    let address = address.trim();
    if address.is_empty() {
        return String::new();
    }
    let with_scheme = if address.contains("://") {
        address.to_owned()
    } else {
        format!("http://{address}")
    };
    let port = port.trim();
    if port.is_empty() {
        return with_scheme.trim_end_matches('/').to_owned();
    }
    // Strip a port already inside the address before appending the typed one.
    let (scheme, rest) = with_scheme
        .split_once("://")
        .map(|(scheme, rest)| (scheme.to_owned(), rest.to_owned()))
        .unwrap_or_else(|| ("http".to_owned(), with_scheme.clone()));
    let host = rest.split('/').next().unwrap_or_default();
    let host = match host.rsplit_once(':') {
        Some((host, existing)) if existing.chars().all(|c| c.is_ascii_digit()) => host.to_owned(),
        _ => host.to_owned(),
    };
    format!("{scheme}://{host}:{port}")
}

/// The default address and port for the connect screen (crawl4ai's own
/// convention is port 11235).
#[must_use]
pub fn default_connect() -> (String, String) {
    ("http://localhost".to_owned(), "11235".to_owned())
}

/// Apply an intent. `config` is the live draft the wizard will save.
pub fn handle(setup: &mut FetchSetup, config: &mut Config, intent: Intent) -> HostAction {
    // `s` and Esc get out from anywhere (task 046's rule, kept here).
    if intent == Intent::Skip {
        disable(config);
        return HostAction::Close;
    }
    if intent == Intent::Close {
        return HostAction::Close;
    }
    match setup.phase.clone() {
        Phase::Choosing { focus } => match intent {
            Intent::MoveFocus(delta) => {
                let count = MODES.len() as isize;
                let next = (focus as isize + delta).rem_euclid(count) as usize;
                setup.phase = Phase::Choosing { focus: next };
                HostAction::None
            }
            Intent::Activate => match MODES.get(focus).copied().unwrap_or(Mode::Off) {
                Mode::Own => {
                    if setup.installed {
                        wire_managed(config);
                        let dir = install_dir();
                        setup.phase = Phase::Success {
                            detail: format!("Basher's own fetcher is ready ({dir})"),
                        };
                        HostAction::None
                    } else {
                        setup.phase = Phase::Consent { dir: install_dir() };
                        HostAction::None
                    }
                }
                Mode::Connect => {
                    let (address, port) = default_connect();
                    setup.phase = Phase::Connect {
                        address,
                        port,
                        focus: Field::Address,
                        state: ConnectState::Untested,
                    };
                    HostAction::None
                }
                Mode::Off => {
                    disable(config);
                    HostAction::Close
                }
            },
            Intent::Back => HostAction::Close,
            _ => HostAction::None,
        },
        Phase::Connect {
            mut address,
            mut port,
            focus,
            state,
        } => match intent {
            Intent::Input(c) => {
                match focus {
                    Field::Address => address.push(c),
                    // Digits only: a port is a number.
                    Field::Port if c.is_ascii_digit() => port.push(c),
                    Field::Port => {}
                    // A token can be any printable character (no spaces: they
                    // cannot survive a URL-form or a CLI flag anyway).
                    Field::Token if !c.is_whitespace() => setup.token.push(c),
                    Field::Token => {}
                }
                setup.phase = Phase::Connect {
                    address,
                    port,
                    focus,
                    state: ConnectState::Untested,
                };
                HostAction::None
            }
            Intent::Backspace => {
                match focus {
                    Field::Address => {
                        address.pop();
                    }
                    Field::Port => {
                        port.pop();
                    }
                    Field::Token => {
                        setup.token.pop();
                    }
                }
                setup.phase = Phase::Connect {
                    address,
                    port,
                    focus,
                    state: ConnectState::Untested,
                };
                HostAction::None
            }
            Intent::MoveFocus(delta) => {
                setup.phase = Phase::Connect {
                    address,
                    port,
                    focus: if delta < 0 {
                        focus.previous()
                    } else {
                        focus.next()
                    },
                    state,
                };
                HostAction::None
            }
            Intent::Test => match compose_url(&address, &port) {
                url if url.is_empty() => {
                    setup.phase = Phase::Connect {
                        address,
                        port,
                        focus,
                        state: ConnectState::Failed("type an address first".to_owned()),
                    };
                    HostAction::None
                }
                url => {
                    setup.phase = Phase::Connect {
                        address,
                        port,
                        focus,
                        state: ConnectState::Testing,
                    };
                    HostAction::TestConnect {
                        url,
                        token: setup.token.clone(),
                    }
                }
            },
            Intent::Activate => match state {
                // Enter: the address field moves on, the port field confirms
                // once a test passed — otherwise it tests (never a silent
                // save of an untested address).
                ConnectState::Ok(message) => {
                    let url = compose_url(&address, &port);
                    wire_connected(config, &url, &setup.token);
                    setup.phase = Phase::Success {
                        detail: format!("connected to {url} — {message}"),
                    };
                    HostAction::None
                }
                ConnectState::Testing => HostAction::None,
                _ => {
                    // Enter walks the fields; the last one (the token) tests
                    // the connection instead of advancing.
                    if focus == Field::Address || focus == Field::Port {
                        setup.phase = Phase::Connect {
                            address,
                            port,
                            focus: focus.next(),
                            state,
                        };
                        HostAction::None
                    } else {
                        match compose_url(&address, &port) {
                            url if url.is_empty() => {
                                setup.phase = Phase::Connect {
                                    address,
                                    port,
                                    focus,
                                    state: ConnectState::Failed("type an address first".to_owned()),
                                };
                                HostAction::None
                            }
                            url => {
                                setup.phase = Phase::Connect {
                                    address,
                                    port,
                                    focus,
                                    state: ConnectState::Testing,
                                };
                                HostAction::TestConnect {
                                    url,
                                    token: setup.token.clone(),
                                }
                            }
                        }
                    }
                }
            },
            Intent::Back => {
                setup.phase = Phase::Choosing { focus: 1 };
                HostAction::None
            }
            _ => HostAction::None,
        },
        Phase::Consent { .. } => match intent {
            Intent::Activate => {
                setup.phase = Phase::Installing {
                    detail: "starting…".to_owned(),
                };
                HostAction::StartInstall
            }
            Intent::Back => {
                setup.phase = Phase::Choosing { focus: 0 };
                HostAction::None
            }
            _ => HostAction::None,
        },
        Phase::Installing { .. } => HostAction::None,
        Phase::Success { .. } => match intent {
            Intent::Activate | Intent::Back => HostAction::Close,
            _ => HostAction::None,
        },
        Phase::Failed { .. } => match intent {
            Intent::Activate => {
                setup.phase = Phase::Installing {
                    detail: "retrying…".to_owned(),
                };
                HostAction::StartInstall
            }
            Intent::ConnectInstead => {
                let (address, port) = default_connect();
                setup.phase = Phase::Connect {
                    address,
                    port,
                    focus: Field::Address,
                    state: ConnectState::Untested,
                };
                HostAction::None
            }
            _ => HostAction::None,
        },
    }
}

/// Apply a connect test's result (called by the host when its thread lands).
pub fn apply_test(setup: &mut FetchSetup, url: &str, result: Result<String, String>) {
    let Phase::Connect {
        address,
        port,
        focus,
        ..
    } = setup.phase.clone()
    else {
        return;
    };
    // A stale result (the address changed while the test ran) is dropped.
    if compose_url(&address, &port) != url {
        return;
    }
    let state = match result {
        Ok(message) => ConnectState::Ok(message),
        Err(message) => ConnectState::Failed(message),
    };
    setup.phase = Phase::Connect {
        address,
        port,
        focus,
        state,
    };
}

/// Apply the install worker's report (called between frames).
pub fn tick(setup: &mut FetchSetup, _config: &mut Config) {
    let Some(progress) = setup.progress.clone() else {
        return;
    };
    let Ok(state) = progress.lock() else {
        return;
    };
    let (detail, done, error) = (state.detail.clone(), state.done, state.error.clone());
    drop(state);
    if !done {
        if let Phase::Installing { .. } = setup.phase {
            setup.phase = Phase::Installing { detail };
        }
        return;
    }
    setup.progress = None;
    match error {
        None => {
            setup.installed = true;
            let dir = install_dir();
            setup.phase = Phase::Success {
                detail: format!("Basher's own fetcher is ready ({dir})"),
            };
        }
        Some(error) => {
            setup.phase = Phase::Failed { message: error };
        }
    }
}

/// Whether a worker thread is running (the wizard repaints faster when it is).
#[must_use]
pub fn in_flight(setup: &FetchSetup) -> bool {
    match &setup.phase {
        Phase::Installing { .. } => true,
        Phase::Connect { state, .. } => *state == ConnectState::Testing,
        _ => false,
    }
}

/// The managed install's directory, for display (and the consent screen).
#[must_use]
pub fn install_dir() -> String {
    crate::sidecar::fetch::FetchPaths::default_dirs()
        .map(|paths| paths.install_root.display().to_string())
        .unwrap_or_else(|| "~/.local/state/basher/fetch".to_owned())
}

/// Whether the managed fetcher is already installed on this machine.
#[must_use]
pub fn managed_installed() -> bool {
    crate::sidecar::fetch::FetchPaths::default_dirs()
        .is_some_and(|paths| crate::sidecar::fetch::is_installed(&paths))
}

/// Write the config for the managed backend.
pub fn wire_managed(config: &mut Config) {
    config.tools.fetch.enabled = true;
    config.tools.fetch.managed = true;
    config.tools.fetch.base_url = None;
    config.tools.fetch.api_key = None;
}

/// Write the config for a crawl4ai server.
pub fn wire_connected(config: &mut Config, base_url: &str, token: &str) {
    config.tools.fetch.enabled = true;
    config.tools.fetch.managed = false;
    config.tools.fetch.base_url = Some(base_url.trim_end_matches('/').to_owned());
    // An empty token clears a stale key: the flow must never leave a secret
    // from an earlier setup behind.
    let token = token.trim();
    config.tools.fetch.api_key = (!token.is_empty()).then(|| token.to_owned());
}

/// Turn page fetching off.
pub fn disable(config: &mut Config) {
    config.tools.fetch.enabled = false;
    config.tools.fetch.managed = false;
    config.tools.fetch.base_url = None;
    config.tools.fetch.api_key = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> FetchSetup {
        FetchSetup::starting(false)
    }

    #[test]
    fn the_url_is_composed_without_double_ports() {
        assert_eq!(compose_url("localhost", "11235"), "http://localhost:11235");
        assert_eq!(compose_url("http://box:9999", "11235"), "http://box:11235");
        assert_eq!(compose_url("http://box:9999", ""), "http://box:9999");
        assert_eq!(
            compose_url("https://crawl.example", ""),
            "https://crawl.example"
        );
        assert_eq!(compose_url("", "11235"), "");
        assert_eq!(compose_url("box", "11235"), "http://box:11235");
    }

    #[test]
    fn choosing_own_asks_for_consent_then_installs() {
        let mut config = Config::default();
        let mut setup = setup();
        assert!(matches!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        ));
        assert!(matches!(setup.phase, Phase::Consent { .. }));
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::StartInstall
        );
        assert!(matches!(setup.phase, Phase::Installing { .. }));
        assert!(in_flight(&setup));
        // While the worker runs, nothing else happens.
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
    }

    #[test]
    fn an_installed_fetcher_skips_the_consent_screen() {
        let mut config = Config::default();
        let mut setup = FetchSetup::starting(true);
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
        assert!(matches!(setup.phase, Phase::Success { .. }));
        assert!(config.tools.fetch.enabled);
        assert!(config.tools.fetch.managed);
    }

    #[test]
    fn choosing_off_disables_and_closes() {
        let mut config = Config::default();
        config.tools.fetch.enabled = true;
        config.tools.fetch.managed = true;
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Choosing { focus: 2 },
            installed: true,
            progress: None,
        };
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::Close
        );
        assert!(!config.tools.fetch.enabled);
        assert!(!config.tools.fetch.managed);
    }

    #[test]
    fn connecting_tests_before_it_saves() {
        let mut config = Config::default();
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Connect {
                address: "localhost".to_owned(),
                port: "11235".to_owned(),
                focus: Field::Address,
                state: ConnectState::Untested,
            },
            installed: false,
            progress: None,
        };
        // Enter walks the fields: address → port → token…
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
        assert!(matches!(
            setup.phase,
            Phase::Connect {
                focus: Field::Port,
                ..
            }
        ));
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
        assert!(
            matches!(
                setup.phase,
                Phase::Connect {
                    focus: Field::Token,
                    ..
                }
            ),
            "the token field must be reachable — it was not, so a token-protected \
             server could never be configured"
        );
        // …and Enter on the last field tests instead of saving.
        setup.token = "s3cret".to_owned();
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::TestConnect {
                url: "http://localhost:11235".to_owned(),
                token: "s3cret".to_owned(),
            }
        );
        assert!(
            !config.tools.fetch.enabled,
            "an untested address never saves"
        );

        // A passing test then saves on Enter.
        apply_test(
            &mut setup,
            "http://localhost:11235",
            Ok("health ok".to_owned()),
        );
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
        assert!(matches!(setup.phase, Phase::Success { .. }));
        assert_eq!(
            config.tools.fetch.base_url.as_deref(),
            Some("http://localhost:11235")
        );
        assert!(!config.tools.fetch.managed);
        assert_eq!(config.tools.fetch.api_key.as_deref(), Some("s3cret"));
    }

    #[test]
    fn connecting_without_a_token_clears_a_stale_key() {
        let mut config = Config::default();
        config.tools.fetch.api_key = Some("from-a-previous-setup".to_owned());
        let mut setup = FetchSetup {
            token: "   ".to_owned(),
            phase: Phase::Connect {
                address: "box".to_owned(),
                port: String::new(),
                focus: Field::Token,
                state: ConnectState::Ok("fetched example.com".to_owned()),
            },
            installed: false,
            progress: None,
        };
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::None
        );
        assert!(config.tools.fetch.enabled);
        assert_eq!(config.tools.fetch.api_key, None, "a stale key is cleared");

        // …and "off" clears it too.
        crate::setup::fetch::disable(&mut config);
        assert_eq!(config.tools.fetch.base_url, None);
        assert_eq!(config.tools.fetch.api_key, None);
    }

    #[test]
    fn the_field_walk_visits_all_three_and_wraps() {
        assert_eq!(Field::Address.next(), Field::Port);
        assert_eq!(Field::Port.next(), Field::Token);
        assert_eq!(Field::Token.next(), Field::Address);
        assert_eq!(Field::Address.previous(), Field::Token);
    }

    #[test]
    fn typing_a_port_keeps_digits_only() {
        let mut config = Config::default();
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Connect {
                address: String::new(),
                port: String::new(),
                focus: Field::Port,
                state: ConnectState::Untested,
            },
            installed: false,
            progress: None,
        };
        handle(&mut setup, &mut config, Intent::Input('1'));
        handle(&mut setup, &mut config, Intent::Input('a'));
        handle(&mut setup, &mut config, Intent::Input('2'));
        if let Phase::Connect { port, .. } = &setup.phase {
            assert_eq!(port, "12");
        } else {
            panic!("still connecting");
        }
    }

    #[test]
    fn a_stale_test_result_is_dropped() {
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Connect {
                address: "localhost".to_owned(),
                port: "11235".to_owned(),
                focus: Field::Address,
                state: ConnectState::Testing,
            },
            installed: false,
            progress: None,
        };
        apply_test(&mut setup, "http://other:1", Err("boom".to_owned()));
        assert!(matches!(
            setup.phase,
            Phase::Connect {
                state: ConnectState::Testing,
                ..
            }
        ));
    }

    #[test]
    fn skip_turns_it_off_from_every_phase() {
        let phases = vec![
            Phase::Choosing { focus: 0 },
            Phase::Connect {
                address: "x".to_owned(),
                port: "1".to_owned(),
                focus: Field::Address,
                state: ConnectState::Untested,
            },
            Phase::Consent {
                dir: "/tmp".to_owned(),
            },
            Phase::Installing {
                detail: String::new(),
            },
            Phase::Success {
                detail: String::new(),
            },
            Phase::Failed {
                message: "boom".to_owned(),
            },
        ];
        for phase in phases {
            let mut config = Config::default();
            config.tools.fetch.enabled = true;
            let mut setup = FetchSetup {
                token: String::new(),
                phase: phase.clone(),
                installed: false,
                progress: None,
            };
            assert_eq!(
                handle(&mut setup, &mut config, Intent::Skip),
                HostAction::Close,
                "{phase:?}"
            );
            assert!(!config.tools.fetch.enabled, "{phase:?}");
        }
    }

    #[test]
    fn the_install_report_lands_on_the_screens() {
        let mut config = Config::default();
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Installing {
                detail: "starting…".to_owned(),
            },
            installed: false,
            progress: Some(Arc::new(Mutex::new(Progress {
                detail: "installing the page reader…".to_owned(),
                done: false,
                error: None,
            }))),
        };
        tick(&mut setup, &mut config);
        assert!(matches!(
            &setup.phase,
            Phase::Installing { detail } if detail.contains("page reader")
        ));

        // Then a failure.
        if let Some(progress) = setup.progress.clone() {
            let mut state = progress.lock().expect("lock");
            state.done = true;
            state.error = Some("uv pip install failed".to_owned());
        }
        tick(&mut setup, &mut config);
        assert!(matches!(
            &setup.phase,
            Phase::Failed { message } if message.contains("uv pip")
        ));
        assert!(!in_flight(&setup));
    }

    #[test]
    fn a_failure_offers_retry_and_connect() {
        let mut config = Config::default();
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Failed {
                message: "boom".to_owned(),
            },
            installed: false,
            progress: None,
        };
        assert_eq!(
            handle(&mut setup, &mut config, Intent::Activate),
            HostAction::StartInstall
        );
        let mut setup = FetchSetup {
            token: String::new(),
            phase: Phase::Failed {
                message: "boom".to_owned(),
            },
            installed: false,
            progress: None,
        };
        assert_eq!(
            handle(&mut setup, &mut config, Intent::ConnectInstead),
            HostAction::None
        );
        assert!(matches!(setup.phase, Phase::Connect { .. }));
    }
}
