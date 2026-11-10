//! The SearXNG sub-flow in the settings panel's visual language (task 027,
//! mockup B).
//!
//! The STATE MACHINE is the shared one from `crate::setup::searxng` (the
//! first-run wizard and this view drive the same `SearxngSetup`); this
//! module only owns the panel skin: a pure line model ([`SubflowLine`]), a
//! pure layout ([`layout_subflow`]), a hit-test over that layout, and the
//! renderer.

use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use crate::setup::searxng::{
    self, wrap_detail, InstallChoice, ProbeOutcome, SearxngSetup, SetupPhase,
};
use crate::theme;

/// One line of the sub-flow's scrollable area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubflowLine {
    /// A section header ("Found instances", "No instance — install one").
    Header(String),
    /// A candidate row (focusable): per-candidate status (task 026).
    Candidate {
        index: usize,
        url: String,
        outcome: ProbeOutcome,
        retesting: bool,
    },
    /// A wrapped detail line under a candidate (test search, the 403 fix).
    Detail { index: usize, text: String },
    /// The "Remote / custom instance" row (probed with [Test]).
    Custom { url: String },
    /// An install path row (Choosing phase); `note` explains a missing
    /// prerequisite ("needs git", task 036).
    Path {
        index: usize,
        label: String,
        available: bool,
        note: String,
    },
    /// The "Skip — no web search (s)" row (Choosing; task 036: web search
    /// is optional, a bare machine must never be stuck).
    Skip,
    /// Meta text (install dir, the "scanning" line).
    Meta(String),
    /// An exact install command (`$ …`).
    Command(String),
    /// A terminal status line (Success / Failed / Running detail).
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
    /// A candidate row (its index in the Found results).
    Candidate(usize),
    /// The custom URL row.
    Custom,
    /// The install-consent area (Choosing phase).
    Consent,
    /// The skip row (Choosing phase; task 036).
    Skip,
    /// The [Use this instance] button.
    Use,
    /// The [Re-test] button.
    Retest,
    /// The [Test] button on the custom URL row.
    CustomTest,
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
    /// The [Use this instance] button (Found, focused candidate is Up).
    pub use_rect: Option<Rect>,
    /// The [Re-test] button (Found).
    pub retest_rect: Option<Rect>,
    /// The [Test] button on the custom URL row.
    pub custom_test_rect: Option<Rect>,
    /// The [Cancel]/[Done] button.
    pub cancel_rect: Rect,
    /// The hint row.
    pub hint_y: u16,
    /// The width the layout was computed for.
    pub width: u16,
}

/// Build the sub-flow's line model for the current phase. Pure.
#[must_use]
pub fn build_lines(setup: &SearxngSetup, custom_url: &str) -> Vec<SubflowLine> {
    let mut lines = Vec::new();
    match &setup.phase {
        SetupPhase::Detecting => {
            lines.push(SubflowLine::Meta(
                "scanning for a running instance…".to_owned(),
            ));
            if let Some(progress) = &setup.progress {
                if let Ok(state) = progress.lock() {
                    if !state.detail.is_empty() {
                        lines.push(SubflowLine::Meta(state.detail.clone()));
                    }
                }
            }
        }
        SetupPhase::Found {
            results, retesting, ..
        } => {
            lines.push(SubflowLine::Header("found instances".to_owned()));
            for (i, (url, outcome)) in results.iter().enumerate() {
                lines.push(SubflowLine::Candidate {
                    index: i,
                    url: url.clone(),
                    outcome: outcome.clone(),
                    retesting: *retesting == Some(i),
                });
                for detail in candidate_detail(outcome) {
                    lines.push(SubflowLine::Detail {
                        index: i,
                        text: detail,
                    });
                }
            }
            lines.push(SubflowLine::Custom {
                url: custom_url.to_owned(),
            });
        }
        SetupPhase::Choosing {
            choice,
            docker_ok,
            uv_ok,
            git_ok,
            dir,
        } => {
            lines.push(SubflowLine::Header(
                "no instance found — install one, or skip".to_owned(),
            ));
            lines.push(SubflowLine::Path {
                index: 0,
                label: "docker compose".to_owned(),
                available: *docker_ok,
                note: if *docker_ok {
                    String::new()
                } else {
                    "needs docker".to_owned()
                },
            });
            let venv_available = *uv_ok && *git_ok;
            let venv_note = if venv_available {
                String::new()
            } else if *uv_ok {
                "needs git (the clone step)".to_owned()
            } else if *git_ok {
                "needs uv".to_owned()
            } else {
                "needs uv and git".to_owned()
            };
            lines.push(SubflowLine::Path {
                index: 1,
                label: "uv venv".to_owned(),
                available: venv_available,
                note: venv_note,
            });
            // The always-available skip (task 036).
            lines.push(SubflowLine::Skip);
            lines.push(SubflowLine::Meta(format!("install dir: {dir}")));
            let uv = searxng::resolve_uv();
            let commands =
                searxng::install_commands(*choice, &std::path::PathBuf::from(dir.as_str()), &uv);
            for command in commands.iter().take(4) {
                lines.push(SubflowLine::Command(command.clone()));
            }
            if commands.len() > 4 {
                lines.push(SubflowLine::Meta(format!(
                    "… {} more commands",
                    commands.len() - 4
                )));
            }
        }
        SetupPhase::Running { choice } => {
            lines.push(SubflowLine::Status {
                text: format!("installing SearXNG ({} )…", choice.label()),
                kind: StatusKind::Busy,
            });
            if let Some(progress) = &setup.progress {
                if let Ok(state) = progress.lock() {
                    if !state.detail.is_empty() {
                        lines.push(SubflowLine::Status {
                            text: state.detail.clone(),
                            kind: StatusKind::Busy,
                        });
                    }
                }
            }
        }
        SetupPhase::Success { base_url, sample } => {
            lines.push(SubflowLine::Status {
                text: format!("✓ SearXNG ready at {base_url}"),
                kind: StatusKind::Ok,
            });
            lines.push(SubflowLine::Status {
                text: format!("test search: {sample}"),
                kind: StatusKind::Busy,
            });
            lines.push(SubflowLine::Status {
                text: "web search is enabled — saved with this panel".to_owned(),
                kind: StatusKind::Busy,
            });
        }
        SetupPhase::Failed { message } => {
            lines.push(SubflowLine::Status {
                text: "✗ SearXNG setup failed".to_owned(),
                kind: StatusKind::Err,
            });
            for line in wrap_detail(message) {
                lines.push(SubflowLine::Status {
                    text: line,
                    kind: StatusKind::Err,
                });
            }
            lines.push(SubflowLine::Status {
                text: "your draft was not changed".to_owned(),
                kind: StatusKind::Busy,
            });
        }
    }
    lines
}

/// The detail text(s) shown under a candidate row (the test search for an
/// Up candidate, the exact fix for a JSON-blocked one).
fn candidate_detail(outcome: &ProbeOutcome) -> Vec<String> {
    match outcome {
        ProbeOutcome::Up { sample } => vec![format!("test search: {sample}")],
        ProbeOutcome::JsonBlocked { fix } => {
            wrap_detail(&format!("JSON API blocked (403). Fix: {fix}"))
        }
        ProbeOutcome::Down { reason } => vec![reason.clone()],
    }
}

/// Compute the sub-flow geometry. Pure: same lines + size + scroll, same
/// layout — consumed by the renderer and the hit-test.
#[must_use]
pub fn layout_subflow(
    width: u16,
    height: u16,
    lines: &[SubflowLine],
    scroll: u16,
    focus: usize,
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

    // Buttons ride the right edge of their line.
    let right = |y: u16, w: u16| Rect::new(width.saturating_sub(w), y, w, 1);
    let mut use_rect = None;
    let mut retest_rect = None;
    let mut custom_test_rect = None;
    for (i, line) in lines.iter().enumerate() {
        let Some(y) = line_y[i] else {
            continue;
        };
        match line {
            SubflowLine::Candidate {
                index,
                outcome,
                retesting,
                ..
            } => {
                if *index == focus {
                    // [ Re-test ] on the right edge, [ Use this instance ] to
                    // its left — the rects never overlap, so the hit-test is
                    // unambiguous.
                    retest_rect = Some(right(y, 11));
                    if outcome.is_up() && !retesting {
                        // "[ Use this instance ]" is 21 cells.
                        let x = right(y, 21).x.saturating_sub(11);
                        use_rect = Some(Rect::new(x, y, 21, 1));
                    }
                }
            }
            SubflowLine::Custom { .. } => {
                custom_test_rect = Some(right(y, 6));
            }
            _ => {}
        }
    }

    SubflowLayout {
        line_y,
        scroll,
        use_rect,
        retest_rect,
        custom_test_rect,
        cancel_rect: right(button_y, 10),
        hint_y,
        width,
    }
}

impl SubflowLayout {
    /// What a mouse position lands on (buttons first: they are sub-rects of
    /// their line).
    #[must_use]
    pub fn hit_test(&self, lines: &[SubflowLine], x: u16, y: u16) -> SubflowHit {
        let pos = Position { x, y };
        if self.use_rect.is_some_and(|rect| rect.contains(pos)) {
            return SubflowHit::Use;
        }
        if self.retest_rect.is_some_and(|rect| rect.contains(pos)) {
            return SubflowHit::Retest;
        }
        if self.custom_test_rect.is_some_and(|rect| rect.contains(pos)) {
            return SubflowHit::CustomTest;
        }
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
                SubflowLine::Candidate { index, .. } => SubflowHit::Candidate(*index),
                SubflowLine::Custom { .. } => SubflowHit::Custom,
                SubflowLine::Skip => SubflowHit::Skip,
                SubflowLine::Path { .. }
                | SubflowLine::Meta { .. }
                | SubflowLine::Command { .. } => SubflowHit::Consent,
                _ => SubflowHit::None,
            };
        }
        SubflowHit::None
    }
}

/// The hint line for the current phase.
#[must_use]
pub fn hint_line(setup: &SearxngSetup) -> String {
    match &setup.phase {
        SetupPhase::Detecting => "Esc — back to settings".to_owned(),
        // `s` skips SearXNG from every phase (task 036: web search is
        // optional, a bare machine must never be stuck).
        SetupPhase::Running { .. } => "s — skip · Esc — back (thread keeps running)".to_owned(),
        SetupPhase::Found { .. } => {
            "↑/↓ — select · Enter — reuse · r — re-test · Tab — custom · s — skip · Esc — back"
                .to_owned()
        }
        SetupPhase::Choosing { .. } => {
            "←/→ — path · Enter — run · s — skip · Esc — back".to_owned()
        }
        SetupPhase::Success { .. } | SetupPhase::Failed { .. } => {
            "s — skip · Enter — back to settings · Esc — back".to_owned()
        }
    }
}

/// Paint the sub-flow. The line model and the layout are the single source
/// of geometry (same pattern as the main panel).
pub fn render_subflow(
    f: &mut Frame,
    setup: &SearxngSetup,
    lines: &[SubflowLine],
    layout: &SubflowLayout,
    focus: usize,
    hovered: Option<usize>,
    editing_custom: bool,
) {
    let title = Style::default().fg(theme::ANSI[15]).bold();
    draw(f, 2, 0, "basher — SearXNG", title);

    let is_success = matches!(setup.phase, SetupPhase::Success { .. });

    for (i, line) in lines.iter().enumerate() {
        let Some(y) = layout.line_y[i] else {
            continue;
        };
        match line {
            SubflowLine::Header(text) => {
                draw(f, 2, y, text, Style::default().fg(theme::ANSI[15]).bold());
            }
            SubflowLine::Candidate {
                index,
                url,
                outcome,
                retesting,
            } => {
                let focused = *index == focus && !editing_custom;
                let is_hovered = hovered == Some(*index);
                let symbol = match outcome {
                    ProbeOutcome::Up { .. } => "✓",
                    ProbeOutcome::JsonBlocked { .. } => "⚠",
                    ProbeOutcome::Down { .. } => "✗",
                };
                let status_text = if *retesting {
                    "re-testing…".to_owned()
                } else {
                    match outcome {
                        ProbeOutcome::Up { .. } => "up".to_owned(),
                        ProbeOutcome::JsonBlocked { .. } => "JSON API blocked (403)".to_owned(),
                        ProbeOutcome::Down { .. } => "unreachable".to_owned(),
                    }
                };
                let marker = if focused { ">" } else { " " };
                let base = if focused || is_hovered {
                    focused_style()
                } else {
                    Style::default().fg(theme::FG)
                };
                draw(
                    f,
                    2,
                    y,
                    &format!("{marker} {symbol} {url} — {status_text}"),
                    base,
                );
                // The per-candidate buttons ride the right edge.
                if focused {
                    if let Some(rect) = &layout.use_rect {
                        draw(
                            f,
                            rect.x,
                            rect.y,
                            "[ Use this instance ]",
                            Style::default().fg(theme::ANSI[2]).bold(),
                        );
                    }
                    if let Some(rect) = &layout.retest_rect {
                        draw(
                            f,
                            rect.x,
                            rect.y,
                            "[ Re-test ]",
                            Style::default().fg(theme::ANSI[6]).bold(),
                        );
                    }
                }
            }
            SubflowLine::Detail { text, .. } => {
                draw(f, 5, y, text, Style::default().fg(theme::ANSI[8]));
            }
            SubflowLine::Custom { url } => {
                let focused = editing_custom;
                let is_hovered = hovered == Some(CUSTOM_ELEMENT);
                let marker = if focused { ">" } else { " " };
                let base = if focused || is_hovered {
                    focused_style()
                } else {
                    Style::default().fg(theme::FG)
                };
                let cursor = if focused { "▏" } else { "" };
                draw(
                    f,
                    2,
                    y,
                    &format!("{marker} Remote / custom instance: {url}{cursor}"),
                    base,
                );
                if let Some(rect) = &layout.custom_test_rect {
                    draw(
                        f,
                        rect.x,
                        rect.y,
                        "[Test]",
                        Style::default().fg(theme::ANSI[6]).bold(),
                    );
                }
            }
            SubflowLine::Path {
                index,
                label,
                available,
                note,
            } => {
                let selected = match &setup.phase {
                    SetupPhase::Choosing { choice, .. } => {
                        (*index == 0 && *choice == InstallChoice::Docker)
                            || (*index == 1 && *choice == InstallChoice::Venv)
                    }
                    _ => false,
                };
                let marker = if selected { ">" } else { " " };
                let availability = if *available { "" } else { " — not available" };
                let base = if selected || hovered == Some(*index) {
                    focused_style()
                } else {
                    Style::default().fg(theme::FG)
                };
                let text = if note.is_empty() {
                    format!("{marker} ({index}) {label}{availability}")
                } else {
                    format!("{marker} ({index}) {label}{availability} ({note})")
                };
                draw(f, 2, y, &text, base);
            }
            SubflowLine::Skip => {
                draw(
                    f,
                    2,
                    y,
                    "  Skip — no web search (s)",
                    Style::default().fg(theme::FG),
                );
            }
            SubflowLine::Meta(text) => {
                draw(f, 4, y, text, Style::default().fg(theme::ANSI[8]));
            }
            SubflowLine::Command(text) => {
                draw(
                    f,
                    4,
                    y,
                    &format!("$ {text}"),
                    Style::default().fg(theme::ANSI[8]),
                );
            }
            SubflowLine::Status { text, kind } => {
                let style = match kind {
                    StatusKind::Busy => Style::default().fg(theme::ANSI[8]),
                    StatusKind::Ok => Style::default().fg(theme::ANSI[2]).bold(),
                    StatusKind::Err => Style::default().fg(theme::ANSI[1]),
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
        Style::default().fg(theme::ANSI[15]).bold(),
    );
    draw(
        f,
        2,
        layout.hint_y,
        &hint_line(setup),
        Style::default().fg(theme::ANSI[8]),
    );
}

/// The hover element index for the custom URL row (kept out of the
/// candidate index space).
const CUSTOM_ELEMENT: usize = usize::MAX;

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
        .fg(theme::ANSI[15])
        .add_modifier(Modifier::REVERSED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::searxng::SearxngSetup;

    fn found(results: Vec<(String, ProbeOutcome)>) -> SearxngSetup {
        SearxngSetup {
            phase: SetupPhase::Found {
                results,
                focus: 0,
                retesting: None,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
            },
            progress: None,
        }
    }

    #[test]
    fn found_lines_carry_every_candidate_and_the_custom_row() {
        let setup = found(vec![
            (
                "http://a".to_owned(),
                ProbeOutcome::Up {
                    sample: "s".to_owned(),
                },
            ),
            (
                "http://b".to_owned(),
                ProbeOutcome::Down {
                    reason: "r".to_owned(),
                },
            ),
        ]);
        let lines = build_lines(&setup, "http://custom");
        assert!(matches!(lines[0], SubflowLine::Header(_)));
        assert!(matches!(&lines[1], SubflowLine::Candidate { index: 0, .. }));
        assert!(matches!(&lines[3], SubflowLine::Candidate { index: 1, .. }));
        assert!(matches!(&lines.last(), Some(SubflowLine::Custom { .. })));
    }

    #[test]
    fn hit_test_finds_candidates_buttons_and_cancel() {
        let setup = found(vec![(
            "http://a".to_owned(),
            ProbeOutcome::Up {
                sample: "s".to_owned(),
            },
        )]);
        let lines = build_lines(&setup, "");
        let lay = layout_subflow(80, 24, &lines, 0, 0);
        // Candidate 0 (the first line is the header — find the candidate's).
        let cand_line = lines
            .iter()
            .position(|l| matches!(l, SubflowLine::Candidate { index: 0, .. }))
            .expect("candidate line");
        let cand_y = lay.line_y[cand_line].expect("candidate visible");
        assert_eq!(lay.hit_test(&lines, 5, cand_y), SubflowHit::Candidate(0));
        // The [Use] button (candidate 0 is Up and focused).
        let use_rect = lay.use_rect.expect("use button");
        assert_eq!(
            lay.hit_test(&lines, use_rect.x + 1, use_rect.y),
            SubflowHit::Use
        );
        // The [Re-test] button.
        let retest_rect = lay.retest_rect.expect("retest button");
        assert_eq!(
            lay.hit_test(&lines, retest_rect.x + 1, retest_rect.y),
            SubflowHit::Retest
        );
        // [Cancel].
        assert_eq!(
            lay.hit_test(&lines, lay.cancel_rect.x + 1, lay.cancel_rect.y),
            SubflowHit::Cancel
        );
    }

    #[test]
    fn choosing_lines_show_paths_the_skip_and_commands() {
        let setup = SearxngSetup {
            phase: SetupPhase::Choosing {
                choice: InstallChoice::Docker,
                docker_ok: true,
                uv_ok: true,
                git_ok: true,
                dir: "/tmp/x".to_owned(),
            },
            progress: None,
        };
        let lines = build_lines(&setup, "");
        assert!(lines
            .iter()
            .any(|l| matches!(l, SubflowLine::Path { index: 0, .. })));
        assert!(lines
            .iter()
            .any(|l| matches!(l, SubflowLine::Path { index: 1, .. })));
        // The skip row is always present (task 036).
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Skip)));
        assert!(lines.iter().any(|l| matches!(l, SubflowLine::Command(_))));
    }

    #[test]
    fn choosing_path_notes_name_the_missing_prerequisite() {
        // uv present, git missing → the venv path says "needs git".
        let setup = SearxngSetup {
            phase: SetupPhase::Choosing {
                choice: InstallChoice::Venv,
                docker_ok: false,
                uv_ok: true,
                git_ok: false,
                dir: "/tmp/x".to_owned(),
            },
            progress: None,
        };
        let lines = build_lines(&setup, "");
        let venv = lines
            .iter()
            .find(|l| matches!(l, SubflowLine::Path { index: 1, .. }))
            .expect("venv row");
        match venv {
            SubflowLine::Path {
                available, note, ..
            } => {
                assert!(!available, "no git → the venv path is unusable");
                assert!(note.contains("git"), "note: {note}");
            }
            other => panic!("expected a Path row, got {other:?}"),
        }
    }
}
