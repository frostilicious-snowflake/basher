//! The sub-flows in the settings panel's visual language (task 027, reworked
//! by task 039 and generalised by task 059).
//!
//! The STATE MACHINES are the shared ones from `crate::setup::{searxng,fetch}`
//! (the first-run wizard and this view drive the same `SearxngSetup` /
//! `FetchSetup`); this module only owns the panel skin: a pure line model
//! ([`SubflowLine`]), a pure layout ([`layout_subflow`]), a hit-test over that
//! layout, and the renderer. [`Subflow`] is the panel-owned discriminator that
//! routes keys, rendering, and hit-testing to the right machine (DC-050).

use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use crate::setup::fetch::{self, FetchSetup};
use crate::setup::searxng::{self, ConnectField, ProbeOutcome, SearxngSetup, SetupPhase};
use crate::sidecar::searxng::SearxngStage;
use crate::theme;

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

/// One line of the sub-flow's scrollable area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubflowLine {
    /// A section header.
    Header(String),
    /// A focusable option row (the mode screen).
    Option {
        index: usize,
        label: String,
        note: String,
    },
    /// A focusable text field (the connect screen).
    Field {
        index: usize,
        label: String,
        value: String,
        focused: bool,
    },
    /// Meta text (the install dir, a live detail line).
    Meta(String),
    /// An exact install command (`$ …`).
    Command(String),
    /// The always-available skip row.
    Skip,
    /// A terminal status line.
    Status { text: String, kind: StatusKind },
}

/// The style class of a [`SubflowLine::Status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    /// In progress (dim, with a spinner prefix by the renderer).
    Busy,
    /// Success (green).
    Ok,
    /// Failure (red).
    Err,
}

/// What a mouse position lands on in the sub-flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubflowHit {
    /// An option row (its index in the mode screen's option list).
    Option(usize),
    /// A connect-screen text field (0 = address, 1 = port, 2 = API key).
    Field(usize),
    /// The skip row.
    Skip,
    /// The [Cancel]/[Done] button.
    Cancel,
    /// Nothing.
    None,
}

/// The computed geometry of the sub-flow at one size and scroll offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubflowLayout {
    /// The y of each line (`None` = scrolled out).
    pub line_y: Vec<Option<u16>>,
    /// The clamped scroll offset actually used.
    pub scroll: u16,
    /// The [Cancel]/[Done] button.
    pub cancel_rect: Rect,
    /// The hint row.
    pub hint_y: u16,
    /// The width the layout was computed for.
    pub width: u16,
}

/// Build the sub-flow's line model for the current phase. Pure. Dispatches to
/// the right skin for the open machine.
#[must_use]
pub fn build_lines(subflow: &Subflow) -> Vec<SubflowLine> {
    match subflow {
        Subflow::Searxng(setup) => build_searxng_lines(setup),
        Subflow::Fetch(setup) => build_fetch_lines(setup),
    }
}

/// The web-search sub-flow's line model.
#[must_use]
fn build_searxng_lines(setup: &SearxngSetup) -> Vec<SubflowLine> {
    let mut lines = Vec::new();
    match &setup.phase {
        SetupPhase::Detecting => {
            lines.push(SubflowLine::Meta(
                "scanning for a running instance…".to_owned(),
            ));
        }
        SetupPhase::Mode { found, warning, .. } => {
            lines.push(SubflowLine::Header(
                "where should web search come from?".to_owned(),
            ));
            for (index, option) in searxng::mode_options(found.as_ref()).iter().enumerate() {
                let (label, note) = searxng::mode_line(option);
                lines.push(SubflowLine::Option { index, label, note });
            }
            if let Some(warning) = warning {
                for line in searxng::wrap_detail(warning) {
                    lines.push(SubflowLine::Status {
                        text: line,
                        kind: StatusKind::Err,
                    });
                }
            }
        }
        SetupPhase::Connect {
            address,
            port,
            focus,
            test,
            testing,
            ..
        } => {
            lines.push(SubflowLine::Header(
                "connect to a SearXNG instance".to_owned(),
            ));
            lines.push(SubflowLine::Field {
                index: 0,
                label: "Address".to_owned(),
                value: address.clone(),
                focused: *focus == ConnectField::Address,
            });
            lines.push(SubflowLine::Field {
                index: 1,
                label: "Port".to_owned(),
                value: port.clone(),
                focused: *focus == ConnectField::Port,
            });
            lines.push(SubflowLine::Meta(format!(
                "URL: {}",
                searxng::compose_url(address, port)
                    .unwrap_or_else(|| "(type an address)".to_owned())
            )));
            if *testing {
                lines.push(SubflowLine::Status {
                    text: "testing…".to_owned(),
                    kind: StatusKind::Busy,
                });
            } else {
                match test {
                    Some(ProbeOutcome::Up { sample }) => {
                        lines.push(SubflowLine::Status {
                            text: "✓ connected — the JSON search API answered".to_owned(),
                            kind: StatusKind::Ok,
                        });
                        for line in searxng::wrap_detail(&format!("test search: {sample}")) {
                            lines.push(SubflowLine::Status {
                                text: line,
                                kind: StatusKind::Busy,
                            });
                        }
                    }
                    Some(ProbeOutcome::JsonBlocked { fix }) => {
                        lines.push(SubflowLine::Status {
                            text: "⚠ reachable, but the JSON API is blocked (403)".to_owned(),
                            kind: StatusKind::Err,
                        });
                        for line in searxng::wrap_detail(&format!("fix: {fix}")) {
                            lines.push(SubflowLine::Status {
                                text: line,
                                kind: StatusKind::Busy,
                            });
                        }
                    }
                    Some(ProbeOutcome::Down { reason }) => {
                        lines.push(SubflowLine::Status {
                            text: format!("✗ {reason}"),
                            kind: StatusKind::Err,
                        });
                    }
                    None => lines.push(SubflowLine::Status {
                        text: "— not tested yet (Ctrl+T)".to_owned(),
                        kind: StatusKind::Busy,
                    }),
                }
            }
            lines.push(SubflowLine::Skip);
        }
        SetupPhase::Consent { dir } => {
            lines.push(SubflowLine::Header(
                "install Basher's private SearXNG".to_owned(),
            ));
            lines.push(SubflowLine::Meta(
                "uv + a private Python environment, run by granian".to_owned(),
            ));
            lines.push(SubflowLine::Meta(format!("install dir: {dir}")));
            lines.push(SubflowLine::Meta(
                "≈450 MB on disk · starts and stops with Basher".to_owned(),
            ));
            if let Some(paths) = crate::sidecar::searxng::SearxngPaths::default_dirs() {
                let uv = crate::sidecar::uv::uv_binary(&paths.uv_dir);
                for step in crate::sidecar::searxng::install_steps(&uv, &paths.install_root) {
                    lines.push(SubflowLine::Command(step.display()));
                }
            }
            lines.push(SubflowLine::Skip);
        }
        SetupPhase::Installing { stage, detail } => {
            let label = stage.map_or("preparing", SearxngStage::label);
            lines.push(SubflowLine::Status {
                text: format!("installing SearXNG — {label}"),
                kind: StatusKind::Busy,
            });
            if !detail.is_empty() {
                lines.push(SubflowLine::Meta(detail.clone()));
            }
            lines.push(SubflowLine::Skip);
        }
        SetupPhase::Success {
            base_url,
            managed,
            sample,
        } => {
            lines.push(SubflowLine::Status {
                text: if *managed {
                    "✓ Basher's private SearXNG is running".to_owned()
                } else {
                    "✓ web search is connected".to_owned()
                },
                kind: StatusKind::Ok,
            });
            lines.push(SubflowLine::Meta(base_url.clone()));
            for line in searxng::wrap_detail(&format!("test search: {sample}")) {
                lines.push(SubflowLine::Meta(line));
            }
            lines.push(SubflowLine::Meta(
                "enabled — saved with this panel".to_owned(),
            ));
        }
        SetupPhase::Failed { message, dir } => {
            lines.push(SubflowLine::Status {
                text: "✗ SearXNG could not be installed".to_owned(),
                kind: StatusKind::Err,
            });
            for line in searxng::wrap_detail(message) {
                lines.push(SubflowLine::Status {
                    text: line,
                    kind: StatusKind::Err,
                });
            }
            lines.push(SubflowLine::Meta(format!("install dir: {dir}")));
            lines.push(SubflowLine::Status {
                text: "your draft was not changed".to_owned(),
                kind: StatusKind::Busy,
            });
            lines.push(SubflowLine::Skip);
        }
    }
    lines
}

/// The page-fetching sub-flow's line model.
#[must_use]
fn build_fetch_lines(setup: &FetchSetup) -> Vec<SubflowLine> {
    use fetch::{ConnectState, Field, Phase};

    let mut lines = Vec::new();
    match &setup.phase {
        Phase::Choosing { .. } => {
            lines.push(SubflowLine::Header(
                "how should Basher fetch pages?".to_owned(),
            ));
            for (index, mode) in fetch::MODES.iter().enumerate() {
                let (label, note) = fetch::mode_line(*mode);
                lines.push(SubflowLine::Option {
                    index,
                    label: label.to_owned(),
                    note: note.to_owned(),
                });
            }
            lines.push(SubflowLine::Skip);
        }
        Phase::Connect {
            address,
            port,
            focus,
            state,
        } => {
            lines.push(SubflowLine::Header(
                "connect to a crawl4ai server".to_owned(),
            ));
            lines.push(SubflowLine::Field {
                index: 0,
                label: "Address".to_owned(),
                value: address.clone(),
                focused: *focus == Field::Address,
            });
            lines.push(SubflowLine::Field {
                index: 1,
                label: "Port".to_owned(),
                value: port.clone(),
                focused: *focus == Field::Port,
            });
            lines.push(SubflowLine::Field {
                index: 2,
                label: "API key".to_owned(),
                value: "*".repeat(setup.token.len()),
                focused: *focus == Field::Token,
            });
            lines.push(SubflowLine::Meta(format!(
                "URL: {}",
                fetch::compose_url(address, port)
            )));
            match state {
                ConnectState::Untested => lines.push(SubflowLine::Status {
                    text: "— not tested yet (Ctrl+T tests /md)".to_owned(),
                    kind: StatusKind::Busy,
                }),
                ConnectState::Testing => lines.push(SubflowLine::Status {
                    text: format!("testing {}/md …", fetch::compose_url(address, port)),
                    kind: StatusKind::Busy,
                }),
                ConnectState::Ok(message) => lines.push(SubflowLine::Status {
                    text: format!("✓ {message}"),
                    kind: StatusKind::Ok,
                }),
                ConnectState::Failed(message) => lines.push(SubflowLine::Status {
                    text: format!("✗ {message}"),
                    kind: StatusKind::Err,
                }),
            }
            // Not an action row: while the fields own the keyboard `s` types,
            // and Esc goes back to the chooser (where `s` turns it off).
            lines.push(SubflowLine::Meta(
                "Enter uses this server — only once it tested".to_owned(),
            ));
        }
        Phase::Consent { dir } => {
            lines.push(SubflowLine::Header(
                "install Basher's page fetcher".to_owned(),
            ));
            lines.push(SubflowLine::Meta(
                "trafilatura in a private uv environment · run on demand".to_owned(),
            ));
            lines.push(SubflowLine::Meta(format!("install dir: {dir}")));
            lines.push(SubflowLine::Meta("≈20 MB on disk".to_owned()));
            lines.push(SubflowLine::Skip);
        }
        Phase::Installing { detail } => {
            lines.push(SubflowLine::Status {
                text: "installing the page fetcher".to_owned(),
                kind: StatusKind::Busy,
            });
            if !detail.is_empty() {
                lines.push(SubflowLine::Meta(detail.clone()));
            }
            lines.push(SubflowLine::Skip);
        }
        Phase::Success { detail } => {
            lines.push(SubflowLine::Status {
                text: "✓ page fetching is ready".to_owned(),
                kind: StatusKind::Ok,
            });
            lines.push(SubflowLine::Meta(detail.clone()));
            lines.push(SubflowLine::Meta(
                "enabled — saved with this panel".to_owned(),
            ));
        }
        Phase::Failed { message } => {
            lines.push(SubflowLine::Status {
                text: "✗ the page fetcher could not be installed".to_owned(),
                kind: StatusKind::Err,
            });
            for line in searxng::wrap_detail(message) {
                lines.push(SubflowLine::Status {
                    text: line,
                    kind: StatusKind::Err,
                });
            }
            lines.push(SubflowLine::Meta("your draft was not changed".to_owned()));
            lines.push(SubflowLine::Skip);
        }
    }
    lines
}

/// Compute the sub-flow geometry. Pure: same lines + size + scroll, same
/// layout — consumed by the renderer and the hit-test.
#[must_use]
pub fn layout_subflow(
    width: u16,
    height: u16,
    lines: &[SubflowLine],
    scroll: u16,
) -> SubflowLayout {
    let button_y = height.saturating_sub(2);
    let hint_y = height.saturating_sub(1);
    let viewport_top: u16 = 2;
    let viewport_h = height.saturating_sub(5);
    let max_scroll = lines.len().saturating_sub(viewport_h as usize) as u16;
    let scroll = scroll.min(max_scroll);

    let mut line_y = vec![None; lines.len()];
    for (i, _) in lines.iter().enumerate() {
        if (i as u16) >= scroll && (i as u16) < scroll.saturating_add(viewport_h) {
            line_y[i] = Some(viewport_top + (i as u16) - scroll);
        }
    }

    SubflowLayout {
        line_y,
        scroll,
        cancel_rect: Rect::new(width.saturating_sub(10), button_y, 10, 1),
        hint_y,
        width,
    }
}

impl SubflowLayout {
    /// What a mouse position lands on (the button first: it is a sub-rect of
    /// its line).
    #[must_use]
    pub fn hit_test(&self, lines: &[SubflowLine], x: u16, y: u16) -> SubflowHit {
        let pos = Position { x, y };
        if self.cancel_rect.contains(pos) {
            return SubflowHit::Cancel;
        }
        for (i, line) in lines.iter().enumerate() {
            let Some(line_y) = self.line_y[i] else {
                continue;
            };
            if y != line_y {
                continue;
            }
            return match line {
                SubflowLine::Option { index, .. } => SubflowHit::Option(*index),
                SubflowLine::Field { index, .. } => SubflowHit::Field(*index),
                SubflowLine::Skip => SubflowHit::Skip,
                _ => SubflowHit::None,
            };
        }
        SubflowHit::None
    }
}

/// The hint line for the open sub-flow.
#[must_use]
pub fn hint_line(subflow: &Subflow) -> String {
    match subflow {
        Subflow::Searxng(setup) => searxng_hint_line(&setup.phase),
        Subflow::Fetch(setup) => fetch_hint_line(&setup.phase),
    }
}

/// The hint line for the web-search phases.
#[must_use]
fn searxng_hint_line(phase: &SetupPhase) -> String {
    match phase {
        SetupPhase::Detecting => "s — skip web search · Esc — back".to_owned(),
        SetupPhase::Mode { .. } => {
            "↑/↓ — option · Enter — choose · s — skip web search · Esc — back".to_owned()
        }
        SetupPhase::Connect { .. } => {
            "↑/↓ — field · Ctrl+T — test · Enter — use (only once tested) · Esc — back".to_owned()
        }
        SetupPhase::Consent { .. } => "Enter — install now · s — skip · Esc — back".to_owned(),
        SetupPhase::Installing { .. } => {
            "s — skip · Esc — back (the install keeps running)".to_owned()
        }
        SetupPhase::Success { .. } => "Enter — done · s — skip · Esc — back".to_owned(),
        SetupPhase::Failed { .. } => {
            "Enter — retry · c — connect instead · s — skip · Esc — back".to_owned()
        }
    }
}

/// The hint line for the page-fetching phases.
#[must_use]
fn fetch_hint_line(phase: &fetch::Phase) -> String {
    match phase {
        fetch::Phase::Choosing { .. } => {
            "↑/↓ — option · Enter — choose · s — skip page fetching · Esc — back".to_owned()
        }
        fetch::Phase::Connect { .. } => {
            "↑/↓ — field · Ctrl+T — test · Enter — use (only once tested) · Esc — back".to_owned()
        }
        fetch::Phase::Consent { .. } => "Enter — install now · s — skip · Esc — back".to_owned(),
        fetch::Phase::Installing { .. } => {
            "s — skip · Esc — back (the install keeps running)".to_owned()
        }
        fetch::Phase::Success { .. } => "Enter — done · s — skip · Esc — back".to_owned(),
        fetch::Phase::Failed { .. } => {
            "Enter — retry · c — connect instead · s — skip · Esc — back".to_owned()
        }
    }
}

/// Paint the sub-flow. The line model and the layout are the single source
/// of geometry (same pattern as the main panel).
pub fn render_subflow(
    f: &mut Frame,
    subflow: &Subflow,
    lines: &[SubflowLine],
    layout: &SubflowLayout,
    hovered: Option<usize>,
) {
    let title = Style::default().fg(theme::ansi(15)).bold();
    let (title_text, is_success, focused_option, skip_label) = match subflow {
        Subflow::Searxng(setup) => (
            "basher — web search",
            matches!(setup.phase, SetupPhase::Success { .. }),
            match &setup.phase {
                SetupPhase::Mode { focus, .. } => Some(*focus),
                _ => None,
            },
            "  Skip — no web search (s)",
        ),
        Subflow::Fetch(setup) => (
            "basher — page fetching",
            matches!(setup.phase, fetch::Phase::Success { .. }),
            match &setup.phase {
                fetch::Phase::Choosing { focus } => Some(*focus),
                _ => None,
            },
            "  Skip — no page fetching (s)",
        ),
    };
    draw(f, 2, 0, title_text, title);

    for (i, line) in lines.iter().enumerate() {
        let Some(y) = layout.line_y[i] else {
            continue;
        };
        match line {
            SubflowLine::Header(text) => {
                draw(f, 2, y, text, Style::default().fg(theme::ansi(15)).bold());
            }
            SubflowLine::Option { index, label, note } => {
                let selected = focused_option == Some(*index);
                let marker = if selected { ">" } else { " " };
                let base = if selected || hovered == Some(*index) {
                    focused_style()
                } else {
                    Style::default().fg(theme::fg())
                };
                draw(f, 2, y, &format!("{marker} {label}"), base);
                if !note.is_empty() {
                    draw(f, 6, y + 1, note, Style::default().fg(theme::ansi(8)));
                }
            }
            SubflowLine::Field {
                label,
                value,
                focused,
                ..
            } => {
                let marker = if *focused { ">" } else { " " };
                let base = if *focused {
                    focused_style()
                } else {
                    Style::default().fg(theme::fg())
                };
                let cursor = if *focused { "▏" } else { "" };
                draw(f, 2, y, &format!("{marker} {label}: {value}{cursor}"), base);
            }
            SubflowLine::Meta(text) => {
                draw(f, 4, y, text, Style::default().fg(theme::ansi(8)));
            }
            SubflowLine::Command(text) => {
                draw(
                    f,
                    4,
                    y,
                    &format!("$ {text}"),
                    Style::default().fg(theme::ansi(8)),
                );
            }
            SubflowLine::Skip => {
                draw(f, 2, y, skip_label, Style::default().fg(theme::fg()));
            }
            SubflowLine::Status { text, kind } => {
                let style = match kind {
                    StatusKind::Busy => Style::default().fg(theme::ansi(8)),
                    StatusKind::Ok => Style::default().fg(theme::ansi(2)).bold(),
                    StatusKind::Err => Style::default().fg(theme::ansi(1)),
                };
                draw(f, 2, y, text, style);
            }
        }
    }

    // The [Cancel]/[Done] button.
    let label = if is_success { "[ Done ]" } else { "[ Cancel ]" };
    draw(
        f,
        layout.cancel_rect.x,
        layout.cancel_rect.y,
        label,
        Style::default().fg(theme::ansi(15)).bold(),
    );
    draw(
        f,
        2,
        layout.hint_y,
        &hint_line(subflow),
        Style::default().fg(theme::ansi(8)),
    );
}

/// A one-line text draw (the panel skin's buffer write).
fn draw(f: &mut Frame, x: u16, y: u16, text: &str, style: Style) {
    let area = f.area();
    if y >= area.height {
        return;
    }
    let buffer = f.buffer_mut();
    buffer.set_stringn(x, y, text, area.width as usize, style);
}

/// The focused style (reversed), matching the main panel and the topbar
/// hover convention.
fn focused_style() -> Style {
    Style::default()
        .fg(theme::ansi(15))
        .add_modifier(Modifier::REVERSED)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn mode_lines_list_every_option() {
        let found = ("http://localhost:8888".to_owned(), "hit".to_owned());
        let lines = build_lines(&setup(SetupPhase::Mode {
            found: Some(found),
            warning: None,
            focus: 0,
        }));
        assert!(matches!(lines[0], SubflowLine::Header(_)));
        let options = lines
            .iter()
            .filter(|l| matches!(l, SubflowLine::Option { .. }))
            .count();
        assert_eq!(options, 4, "found + connect + install + off");
    }

    #[test]
    fn mode_lines_show_a_403_warning() {
        let lines = build_lines(&setup(SetupPhase::Mode {
            found: None,
            warning: Some("http://localhost:8080 blocks the JSON API".to_owned()),
            focus: 0,
        }));
        assert!(lines.iter().any(|l| matches!(
            l,
            SubflowLine::Status {
                kind: StatusKind::Err,
                ..
            }
        )));
    }

    #[test]
    fn connect_lines_carry_both_fields_and_a_skip() {
        let lines = build_lines(&setup(SetupPhase::Connect {
            found: None,
            address: "http://localhost".to_owned(),
            port: "8888".to_owned(),
            focus: ConnectField::Port,
            test: None,
            testing: false,
        }));
        let fields = lines
            .iter()
            .filter(|l| matches!(l, SubflowLine::Field { .. }))
            .count();
        assert_eq!(fields, 2);
        // The focused flag follows the phase.
        assert!(lines.iter().any(|l| matches!(
            l,
            SubflowLine::Field {
                focused: true,
                value,
                ..
            } if value == "8888"
        )));
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Skip)));
        assert!(lines
            .iter()
            .any(|l| matches!(l, SubflowLine::Meta(t) if t.contains("http://localhost:8888"))));
    }

    #[test]
    fn consent_lines_show_the_dir_and_the_commands() {
        let lines = build_lines(&setup(SetupPhase::Consent {
            dir: "/tmp/searxng".to_owned(),
        }));
        assert!(lines
            .iter()
            .any(|l| matches!(l, SubflowLine::Meta(t) if t.contains("/tmp/searxng"))));
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Command(_))));
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Skip)));
    }

    #[test]
    fn every_phase_offers_the_skip() {
        let phases = vec![
            SetupPhase::Detecting,
            SetupPhase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            SetupPhase::Installing {
                stage: Some(SearxngStage::Dependencies),
                detail: "deps".to_owned(),
            },
            SetupPhase::Success {
                base_url: "http://x".to_owned(),
                managed: true,
                sample: "s".to_owned(),
            },
            SetupPhase::Failed {
                message: "boom".to_owned(),
                dir: "/tmp/x".to_owned(),
            },
        ];
        for phase in phases {
            let label = format!("{phase:?}");
            let hints = hint_line(&setup(phase.clone()));
            assert!(hints.contains("skip"), "phase {label}: {hints}");
        }
    }

    #[test]
    fn hit_test_finds_options_fields_the_skip_and_cancel() {
        let phase = SetupPhase::Mode {
            found: None,
            warning: None,
            focus: 0,
        };
        let lines = build_lines(&setup(phase));
        let lay = layout_subflow(80, 24, &lines, 0);
        let option_line = lines
            .iter()
            .position(|l| matches!(l, SubflowLine::Option { index: 0, .. }))
            .expect("option line");
        let y = lay.line_y[option_line].expect("visible");
        assert_eq!(lay.hit_test(&lines, 5, y), SubflowHit::Option(0));
        assert_eq!(
            lay.hit_test(&lines, lay.cancel_rect.x + 1, lay.cancel_rect.y),
            SubflowHit::Cancel
        );

        // The connect screen's fields.
        let lines = build_lines(&setup(SetupPhase::Connect {
            found: None,
            address: "http://localhost".to_owned(),
            port: "8888".to_owned(),
            focus: ConnectField::Address,
            test: None,
            testing: false,
        }));
        let lay = layout_subflow(80, 24, &lines, 0);
        let port_line = lines
            .iter()
            .position(|l| matches!(l, SubflowLine::Field { index: 1, .. }))
            .expect("port line");
        let y = lay.line_y[port_line].expect("visible");
        assert_eq!(lay.hit_test(&lines, 5, y), SubflowHit::Field(1));
    }

    #[test]
    fn installing_lines_stream_the_stage() {
        let lines = build_lines(&setup(SetupPhase::Installing {
            stage: Some(SearxngStage::Dependencies),
            detail: "installing dependencies…".to_owned(),
        }));
        assert!(lines.iter().any(
            |l| matches!(l, SubflowLine::Status { text, .. } if text.contains("installing dependencies"))
        ));
    }

    #[test]
    fn fetch_choosing_lists_every_option_and_a_skip() {
        let lines = build_lines(&fetch_setup(fetch::Phase::Choosing { focus: 0 }));
        assert!(matches!(lines[0], SubflowLine::Header(_)));
        let options = lines
            .iter()
            .filter(|l| matches!(l, SubflowLine::Option { .. }))
            .count();
        assert_eq!(options, 3, "own + connect + off");
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Skip)));
    }

    #[test]
    fn fetch_connect_carries_three_fields_and_the_md_contract() {
        let lines = build_lines(&fetch_setup(fetch::Phase::Connect {
            address: "http://localhost".to_owned(),
            port: "11235".to_owned(),
            focus: fetch::Field::Token,
            state: fetch::ConnectState::Untested,
        }));
        let fields = lines
            .iter()
            .filter(|l| matches!(l, SubflowLine::Field { .. }))
            .count();
        assert_eq!(fields, 3, "address + port + API key");
        assert!(lines
            .iter()
            .any(|l| matches!(l, SubflowLine::Meta(t) if t.contains("11235"))));
        assert!(
            lines
                .iter()
                .any(|l| matches!(l, SubflowLine::Status { text, .. } if text.contains("/md"))),
            "the connect screen names the real /md contract"
        );
    }

    #[test]
    fn fetch_hit_test_finds_its_fields() {
        let lines = build_lines(&fetch_setup(fetch::Phase::Connect {
            address: "http://localhost".to_owned(),
            port: "11235".to_owned(),
            focus: fetch::Field::Address,
            state: fetch::ConnectState::Untested,
        }));
        let lay = layout_subflow(80, 24, &lines, 0);
        let token_line = lines
            .iter()
            .position(|l| matches!(l, SubflowLine::Field { index: 2, .. }))
            .expect("token line");
        let y = lay.line_y[token_line].expect("visible");
        assert_eq!(lay.hit_test(&lines, 5, y), SubflowHit::Field(2));
    }

    #[test]
    fn fetch_every_phase_offers_the_skip() {
        let phases = vec![
            fetch::Phase::Choosing { focus: 0 },
            fetch::Phase::Consent {
                dir: "/tmp/x".to_owned(),
            },
            fetch::Phase::Installing {
                detail: "deps".to_owned(),
            },
            fetch::Phase::Success {
                detail: "ready".to_owned(),
            },
            fetch::Phase::Failed {
                message: "boom".to_owned(),
            },
        ];
        for phase in phases {
            let label = format!("{phase:?}");
            let hints = hint_line(&fetch_setup(phase.clone()));
            assert!(hints.contains("skip"), "phase {label}: {hints}");
        }
    }
}
