//! The settings panel's sub-flows, folded into the panel body as ordinary
//! rows (DC-114, card 165).
//!
//! The STATE MACHINES are the shared ones from `crate::setup::{searxng,fetch}`
//! (the first-run wizard and this view drive the same `SearxngSetup` /
//! `FetchSetup`); this module only owns the panel skin: a pure [`PanelModel`]
//! built from the open machine's phase ([`model`]). The panel renders it with
//! its own row renderer, walks it with its own focus grammar and carries the
//! one footer legend — there is no separate overlay, no bare-letter shortcut
//! and no per-screen hint dialect (DC-114).
//!
//! Every phase is a row list: the options are Choice rows (`↑`/`↓` highlight,
//! `Enter` chooses), the address/key are Text rows, the old bare `s`/`c`
//! shortcuts are visible Action rows ("Turn web search off", "Connect to a
//! server instead"), and the install/done/retry steps are Action rows too.

use crate::i18n::{t, ta};
use crate::setup::fetch::{self, FetchSetup};
use crate::setup::searxng::{self, ProbeOutcome, SearxngSetup, SetupPhase};

use super::layout::{PanelModel, RowAction, RowKind, Section, SettingsRow};

/// Which sub-flow is open in the panel. Owned by the panel (not the state
/// machines, which live in `crate::setup`), so the panel can route its keys,
/// render, and hit-test without knowing the phases at the call site.
#[derive(Debug)]
pub enum Subflow {
    /// The web-search setup (detect · fix · install).
    Searxng(SearxngSetup),
    /// The page-fetching setup (Basher's own fetcher, or crawl4ai).
    Fetch(FetchSetup),
}

/// Build the panel rows for the open sub-flow. Pure: the machine's phase
/// decides the rows; the panel supplies the focus, the render and the legend.
#[must_use]
pub fn model(subflow: &Subflow) -> PanelModel {
    let section = match subflow {
        Subflow::Searxng(setup) => searxng_section(setup),
        Subflow::Fetch(setup) => fetch_section(setup),
    };
    PanelModel {
        sections: vec![section],
        // The sub-flow's exit is an ordinary Action row (`Done`, or "Turn …
        // off") and `Esc` — not the panel's Save/Cancel buttons.
        buttons: Vec::new(),
    }
}

// ── Row constructors ──

/// A read-only status/detail line (not focusable).
fn info(text: impl Into<String>) -> SettingsRow {
    SettingsRow::new("", RowKind::Info, None, text, None, false)
}

/// A choice option: the label is the whole row (option lists run longer than
/// the label column), the note follows dimmed, `Enter` commits it.
fn choice(label: String, note: String, index: usize) -> SettingsRow {
    SettingsRow::new(
        label,
        RowKind::Choice,
        Some(RowAction::SubflowOption(index)),
        "",
        (!note.is_empty()).then_some(note),
        false,
    )
}

/// A text field (the address, the API key). Typing edits field `index`.
fn field(label: impl Into<String>, value: String, index: usize) -> SettingsRow {
    SettingsRow::new(
        label,
        RowKind::Text,
        Some(RowAction::SubflowField(index)),
        value,
        None,
        false,
    )
}

/// A one-shot action row (the visible equivalents of the old bare keys, plus
/// install/done/retry).
fn action(label: impl Into<String>, action: RowAction) -> SettingsRow {
    SettingsRow::new(label, RowKind::Action, Some(action), "", None, false)
}

// ── Web search ──

/// The web-search sub-flow's row model.
#[must_use]
fn searxng_section(setup: &SearxngSetup) -> Section {
    let mut rows = Vec::new();
    let title = match &setup.phase {
        SetupPhase::Detecting => t("settings-sub-search-title"),
        SetupPhase::Mode { .. } => t("settings-sub-search-title"),
        SetupPhase::Connect { .. } => t("settings-sub-connect-searxng"),
        SetupPhase::Consent { .. } | SetupPhase::Installing { .. } => {
            t("settings-sub-install-searxng")
        }
        SetupPhase::Success { .. } | SetupPhase::Failed { .. } => t("settings-sub-search-title"),
    };
    match &setup.phase {
        SetupPhase::Detecting => {
            rows.push(info(t("settings-sub-scanning")));
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
        SetupPhase::Mode { found, warning, .. } => {
            for (index, option) in searxng::mode_options(found.as_ref()).iter().enumerate() {
                let (label, note) = searxng::mode_line(option);
                rows.push(choice(label, note, index));
            }
            if let Some(warning) = warning {
                for line in searxng::wrap_detail(warning) {
                    rows.push(info(line));
                }
            }
        }
        SetupPhase::Connect {
            address,
            test,
            testing,
            ..
        } => {
            rows.push(field(t("settings-sub-address"), address.clone(), 0));
            for line in searxng_connect_status(test, *testing) {
                rows.push(info(line));
            }
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
        SetupPhase::Consent { dir } => {
            rows.push(info(t("settings-sub-searxng-deps")));
            rows.push(info(ta(
                "settings-sub-install-dir",
                &[("dir", dir.to_string())],
            )));
            rows.push(info(t("settings-sub-searxng-size")));
            if let Some(paths) = crate::sidecar::searxng::SearxngPaths::default_dirs() {
                let uv = crate::sidecar::uv::uv_binary(&paths.uv_dir);
                for step in crate::sidecar::searxng::install_steps(&uv, &paths.install_root) {
                    rows.push(info(format!("$ {}", step.display())));
                }
            }
            rows.push(action(t("settings-sub-install"), RowAction::SubflowPrimary));
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
        SetupPhase::Installing { stage, detail } => {
            let label = stage.map_or_else(|| t("setup-preparing"), |s| s.label().to_owned());
            rows.push(info(ta(
                "settings-sub-installing-searxng",
                &[("label", label)],
            )));
            if !detail.is_empty() {
                rows.push(info(detail.clone()));
            }
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
        SetupPhase::Success {
            base_url,
            managed,
            sample,
        } => {
            rows.push(info(if *managed {
                t("settings-sub-searxng-running")
            } else {
                t("settings-sub-search-connected")
            }));
            rows.push(info(base_url.clone()));
            for line in searxng::wrap_detail(&ta(
                "settings-sub-test-search",
                &[("sample", sample.to_string())],
            )) {
                rows.push(info(line));
            }
            rows.push(info(t("settings-sub-enabled")));
            rows.push(action(
                t("settings-sub-done-action"),
                RowAction::SubflowClose,
            ));
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
        SetupPhase::Failed { message, dir } => {
            rows.push(info(t("settings-sub-searxng-failed")));
            for line in searxng::wrap_detail(message) {
                rows.push(info(line));
            }
            rows.push(info(ta(
                "settings-sub-install-dir",
                &[("dir", dir.to_string())],
            )));
            rows.push(info(t("settings-sub-draft-unchanged")));
            rows.push(action(t("settings-sub-retry"), RowAction::SubflowPrimary));
            rows.push(action(
                t("settings-sub-connect-instead"),
                RowAction::SubflowConnectInstead,
            ));
            rows.push(action(
                t("settings-sub-turn-off-search"),
                RowAction::SubflowSkip,
            ));
        }
    }
    Section { title, rows }
}

/// The connect screen's status lines (testing / up / blocked / down / untested).
fn searxng_connect_status(test: &Option<ProbeOutcome>, testing: bool) -> Vec<String> {
    if testing {
        return vec![t("settings-sub-testing")];
    }
    match test {
        Some(ProbeOutcome::Up { sample }) => {
            let mut lines = vec![t("settings-sub-connected")];
            lines.extend(searxng::wrap_detail(&ta(
                "settings-sub-test-search",
                &[("sample", sample.to_string())],
            )));
            lines
        }
        Some(ProbeOutcome::JsonBlocked { fix }) => {
            let mut lines = vec![t("settings-sub-blocked")];
            lines.extend(searxng::wrap_detail(&ta(
                "settings-sub-fix",
                &[("fix", fix.to_string())],
            )));
            lines
        }
        Some(ProbeOutcome::Down { reason }) => {
            vec![ta("settings-sub-down", &[("reason", reason.to_string())])]
        }
        None => vec![t("settings-sub-untested")],
    }
}

// ── Page fetching ──

/// The page-fetching sub-flow's row model.
#[must_use]
fn fetch_section(setup: &FetchSetup) -> Section {
    use fetch::{ConnectState, Phase};

    let mut rows = Vec::new();
    let title = match &setup.phase {
        Phase::Choosing { .. } => t("settings-sub-fetch-title"),
        Phase::Connect { .. } => t("settings-sub-connect-crawl4ai"),
        Phase::Consent { .. } | Phase::Installing { .. } => t("settings-sub-install-fetcher"),
        Phase::Success { .. } | Phase::Failed { .. } => t("settings-sub-fetch-title"),
    };
    match &setup.phase {
        Phase::Choosing { .. } => {
            for (index, mode) in fetch::MODES.iter().enumerate() {
                let (label, note) = fetch::mode_line(*mode);
                rows.push(choice(label.to_owned(), note.to_owned(), index));
            }
        }
        Phase::Connect { address, state, .. } => {
            rows.push(field(t("settings-sub-address"), address.clone(), 0));
            rows.push(field(
                t("settings-api-key"),
                "*".repeat(setup.token.len()),
                1,
            ));
            rows.push(info(match state {
                ConnectState::Untested => t("settings-sub-untested"),
                ConnectState::Testing => ta(
                    "settings-sub-testing-url",
                    &[("url", fetch::base_url(address))],
                ),
                ConnectState::Ok(message) => {
                    ta("settings-sub-ok", &[("message", message.to_string())])
                }
                ConnectState::Failed(message) => {
                    ta("settings-sub-err", &[("message", message.to_string())])
                }
            }));
            rows.push(action(
                t("settings-sub-turn-off-fetch"),
                RowAction::SubflowSkip,
            ));
        }
        Phase::Consent { dir } => {
            rows.push(info(t("settings-sub-fetcher-deps")));
            rows.push(info(ta(
                "settings-sub-install-dir",
                &[("dir", dir.to_string())],
            )));
            rows.push(info(t("settings-sub-fetcher-size")));
            rows.push(action(t("settings-sub-install"), RowAction::SubflowPrimary));
            rows.push(action(
                t("settings-sub-turn-off-fetch"),
                RowAction::SubflowSkip,
            ));
        }
        Phase::Installing { detail } => {
            rows.push(info(t("settings-sub-installing-fetcher")));
            if !detail.is_empty() {
                rows.push(info(detail.clone()));
            }
            rows.push(action(
                t("settings-sub-turn-off-fetch"),
                RowAction::SubflowSkip,
            ));
        }
        Phase::Success { detail } => {
            rows.push(info(t("settings-sub-fetch-ready")));
            rows.push(info(detail.clone()));
            rows.push(info(t("settings-sub-enabled")));
            rows.push(action(
                t("settings-sub-done-action"),
                RowAction::SubflowClose,
            ));
            rows.push(action(
                t("settings-sub-turn-off-fetch"),
                RowAction::SubflowSkip,
            ));
        }
        Phase::Failed { message } => {
            rows.push(info(t("settings-sub-fetch-failed")));
            for line in searxng::wrap_detail(message) {
                rows.push(info(line));
            }
            rows.push(info(t("settings-sub-draft-unchanged")));
            rows.push(action(t("settings-sub-retry"), RowAction::SubflowPrimary));
            rows.push(action(
                t("settings-sub-connect-instead"),
                RowAction::SubflowConnectInstead,
            ));
            rows.push(action(
                t("settings-sub-turn-off-fetch"),
                RowAction::SubflowSkip,
            ));
        }
    }
    Section { title, rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::searxng::SearxngStage;
    use std::path::PathBuf;

    fn setup(phase: SetupPhase) -> Subflow {
        Subflow::Searxng(SearxngSetup::with_paths(
            phase,
            Some(PathBuf::from("/tmp/searxng")),
            false,
        ))
    }

    fn fetch_setup(phase: fetch::Phase) -> Subflow {
        Subflow::Fetch(FetchSetup {
            phase,
            token: String::new(),
            installed: false,
            progress: None,
        })
    }

    /// The flat rows of a sub-flow model.
    fn rows(subflow: &Subflow) -> Vec<SettingsRow> {
        model(subflow).flat_rows()
    }

    fn count_kind(rows: &[SettingsRow], kind: RowKind) -> usize {
        rows.iter().filter(|row| row.kind == kind).count()
    }

    #[test]
    fn mode_lists_every_option_as_a_choice_row() {
        let found = ("http://localhost:8888".to_owned(), "hit".to_owned());
        let rows = rows(&setup(SetupPhase::Mode {
            found: Some(found),
            warning: None,
            focus: 0,
        }));
        assert_eq!(
            count_kind(&rows, RowKind::Choice),
            4,
            "found + connect + install + off"
        );
        // Every choice row commits an option through Enter (DC-114).
        let options: Vec<usize> = rows
            .iter()
            .filter_map(|row| match row.action {
                Some(RowAction::SubflowOption(i)) => Some(i),
                _ => None,
            })
            .collect();
        assert_eq!(options, vec![0, 1, 2, 3]);
    }

    #[test]
    fn mode_shows_a_403_warning_as_info_rows() {
        let rows = rows(&setup(SetupPhase::Mode {
            found: None,
            warning: Some("http://localhost:8080 blocks the JSON API".to_owned()),
            focus: 0,
        }));
        assert!(rows
            .iter()
            .any(|row| row.kind == RowKind::Info && row.value.contains("blocks the JSON API")));
    }

    #[test]
    fn connect_carries_one_field_and_a_visible_turn_off_row() {
        let rows = rows(&setup(SetupPhase::Connect {
            found: None,
            address: "http://localhost:8888".to_owned(),
            test: None,
            testing: false,
        }));
        assert_eq!(count_kind(&rows, RowKind::Text), 1, "one address field");
        assert!(rows.iter().any(
            |row| matches!(&row.action, Some(RowAction::SubflowField(0)))
                && row.value == "http://localhost:8888"
        ));
        // DC-114: the old bare `s` is a visible action row now.
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowSkip)));
        assert!(rows.iter().any(|row| row.value.contains("not checked yet")));
    }

    #[test]
    fn consent_offers_install_and_turn_off_rows() {
        let rows = rows(&setup(SetupPhase::Consent {
            dir: "/tmp/searxng".to_owned(),
        }));
        assert!(rows.iter().any(|row| row.value.contains("/tmp/searxng")));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowPrimary)));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowSkip)));
    }

    #[test]
    fn failed_offers_retry_and_connect_instead_rows() {
        let rows = rows(&setup(SetupPhase::Failed {
            message: "boom".to_owned(),
            dir: "/tmp/x".to_owned(),
        }));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowPrimary)));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowConnectInstead)));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowSkip)));
    }

    #[test]
    fn success_offers_a_done_row() {
        let rows = rows(&setup(SetupPhase::Success {
            base_url: "http://x".to_owned(),
            managed: true,
            sample: "s".to_owned(),
        }));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowClose)));
    }

    #[test]
    fn installing_streams_the_stage() {
        let rows = rows(&setup(SetupPhase::Installing {
            stage: Some(SearxngStage::Dependencies),
            detail: "installing dependencies…".to_owned(),
        }));
        assert!(rows
            .iter()
            .any(|row| row.value.contains("installing dependencies")));
    }

    #[test]
    fn no_sub_flow_row_hard_codes_a_bare_key_hint() {
        // DC-114: the panel carries one legend; no phase ships its own `s`/`c`
        // dialect. (The turn-off/connect-instead steps are rows now.)
        let phases = [
            SetupPhase::Detecting,
            SetupPhase::Mode {
                found: None,
                warning: None,
                focus: 0,
            },
            SetupPhase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            SetupPhase::Failed {
                message: "boom".to_owned(),
                dir: "/tmp/x".to_owned(),
            },
        ];
        for phase in phases {
            let rows = rows(&setup(phase));
            for row in &rows {
                let text = format!("{} {}", row.label, row.value);
                assert!(
                    !text.contains("— s ") && !text.contains("— c "),
                    "a bare-key hint leaked: {text:?}"
                );
            }
        }
    }

    #[test]
    fn fetch_choosing_lists_every_option() {
        let rows = rows(&fetch_setup(fetch::Phase::Choosing { focus: 0 }));
        assert_eq!(count_kind(&rows, RowKind::Choice), 3, "own + connect + off");
    }

    #[test]
    fn fetch_connect_carries_two_fields() {
        let rows = rows(&fetch_setup(fetch::Phase::Connect {
            address: "http://localhost:11235".to_owned(),
            focus: fetch::Field::Token,
            state: fetch::ConnectState::Untested,
        }));
        assert_eq!(count_kind(&rows, RowKind::Text), 2, "address + API key");
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowField(1))));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowSkip)));
    }

    #[test]
    fn fetch_failed_offers_retry_and_connect_instead() {
        let rows = rows(&fetch_setup(fetch::Phase::Failed {
            message: "boom".to_owned(),
        }));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowPrimary)));
        assert!(rows
            .iter()
            .any(|row| row.action == Some(RowAction::SubflowConnectInstead)));
    }

    #[test]
    fn the_sub_flow_model_has_no_panel_buttons() {
        // The exit is an Action row (or Esc), never the panel's Save/Cancel.
        let m = model(&fetch_setup(fetch::Phase::Choosing { focus: 0 }));
        assert!(m.buttons.is_empty());
    }
}
