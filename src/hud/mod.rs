//! The top row: clickable topbar segments (left) + system info (right),
//! painted on a uniform full-width background.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::input::Chord;
use crate::theme;

pub mod badges;
pub mod clock;
pub mod ram;
pub mod ring;
pub mod strip;

/// Accent color for the HUD (the theme's cyan so the ramp stays coherent).
/// The HUD's accent color, from the active theme (task 048: the palette is
/// chosen at runtime, so this cannot be a `const`).
fn accent() -> Color {
    theme::ansi(6)
}

/// The gap between segments and between info items.
const SEP: &str = "  ";

/// Spinner frames for the badges that animate in the top row (the local
/// model's load). The same braille set as the turn spinner, so the HUD
/// never shows two different spinners at once.
pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The phase of the local-model load, as the badge shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelLoadPhase {
    /// The model is being loaded into memory: the badge animates.
    Loading,
    /// The load finished: the badge confirms briefly.
    Ready,
    /// The load failed: the badge says so briefly.
    Failed,
}

/// The local-model load badge's state, fed to [`right_items`] from the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLoadBadge {
    pub phase: ModelLoadPhase,
    /// The spinner frame (only meaningful while [`ModelLoadPhase::Loading`]).
    pub frame: usize,
}

/// A topbar action — the single mapping shared by the clickable segments
/// and the Alt-key hotkeys, so the two can never drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopbarAction {
    /// Open the command palette (the `F1` / `:help` surface, task 056).
    Commands,
    /// Open the settings wizard (the `:settings` path).
    Settings,
    /// Toggle AI mode (the Ctrl+Space path, DC-021).
    ToggleAi,
    /// Toggle read-only mode (the `:ro` path, DC-017).
    ToggleReadOnly,
    /// Toggle the AI side panel (task 058, DC-048): the same action as the
    /// reserved `Ctrl+Alt+B` chord, reachable with the mouse alone.
    TogglePanel,
}

/// One painted topbar cell: a label at columns `[start, end)`, its base
/// style, and its action (`None` = plain system info, not clickable).
#[derive(Debug, Clone)]
pub struct Segment {
    pub label: String,
    pub style: Style,
    pub action: Option<TopbarAction>,
    pub start: u16,
    pub end: u16,
}

/// Everything the topbar shows, in one place. The renderer
/// ([`draw`]) and the click mapper ([`hit`]) both derive their layout
/// from [`segments`], so they cannot drift apart.
#[derive(Debug, Clone, Copy)]
pub struct TopbarState {
    /// Read-only mode is on (styles the `RO` segment + shows the badge).
    pub read_only: bool,
    /// A turn is running or AI mode is on (styles the `AI` segment and
    /// shows the `(AI active)` badge).
    pub ai_active: bool,
    /// The AI is configured: the `AI` segment is clickable only when true.
    pub ai_enabled: bool,
    /// The side panel is open (task 058): the `Panel` segment wears the
    /// "active" accent.
    pub panel_open: bool,
    /// The local model's load badge (task 160), while it loads / flashes
    /// ready / flashes failed. `None` = nothing to show.
    pub model_load: Option<ModelLoadBadge>,
}

/// The clickable segments, in menu order, with their state styles. Column
/// ranges are filled in by [`segments`].
///
/// `Commands(F1)` is first on purpose: [`segments`] drops the left group
/// from the *right*, so the palette entry point is the last survivor on a
/// narrow row — losing `RO`/`AI` first is the accepted trade (task 056).
/// A topbar label with its platform's chord hint (task 091, DC-078): the
/// catalogue holds the word, [`Chord::hint`] holds the parenthesis and the key,
/// so a Mac never advertises a chord its terminals cannot send.
fn label(key: &str, chord: Chord) -> String {
    crate::i18n::ta(key, &[("keys", chord.hint().to_owned())])
}

fn left_segments(state: &TopbarState) -> Vec<Segment> {
    let dim = Style::default().fg(theme::ansi(8)).bg(theme::bar_bg());
    let ai_style = if !state.ai_enabled {
        dim
    } else if state.ai_active {
        // The dim-red active family (like the `(AI active)` badge).
        Style::default()
            .fg(theme::ansi(1))
            .bg(theme::bar_bg())
            .add_modifier(Modifier::DIM)
    } else {
        dim
    };
    let ro_style = if state.read_only {
        Style::default()
            .fg(theme::ansi(1))
            .bg(theme::bar_bg())
            .bold()
    } else {
        dim
    };
    let mut segments = vec![
        Segment {
            // The key rides the label so the click affordance and the
            // shortcut teach each other (task 056). It opens the palette
            // directly — never a synthesized F1 key press.
            label: crate::i18n::t("hud-commands"),
            style: Style::default().fg(theme::fg()).bg(theme::bar_bg()),
            action: Some(TopbarAction::Commands),
            start: 0,
            end: 0,
        },
        Segment {
            label: label("hud-settings", Chord::Settings),
            style: Style::default().fg(theme::fg()).bg(theme::bar_bg()),
            action: Some(TopbarAction::Settings),
            start: 0,
            end: 0,
        },
        Segment {
            label: label("hud-ai", Chord::AiMode),
            style: ai_style,
            action: state.ai_enabled.then_some(TopbarAction::ToggleAi),
            start: 0,
            end: 0,
        },
        Segment {
            label: label("hud-ro", Chord::ReadOnly),
            style: ro_style,
            action: Some(TopbarAction::ToggleReadOnly),
            start: 0,
            end: 0,
        },
    ];
    // Task 058 / task 089 (DC-076): the persistent, clickable panel switch.
    // First in the left group — that group is trimmed from the *end* when the
    // terminal is narrow, so the first segment is the one that always survives
    // — and always present, not only over a full-screen app: the panel is the
    // assistant's surface at the shell prompt too.
    segments.insert(
        0,
        Segment {
            label: label("hud-panel", Chord::Panel),
            style: if state.panel_open {
                Style::default()
                    .fg(theme::ansi(6))
                    .bg(theme::bar_bg())
                    .bold()
            } else {
                Style::default().fg(theme::fg()).bg(theme::bar_bg())
            },
            action: Some(TopbarAction::TogglePanel),
            start: 0,
            end: 0,
        },
    );
    segments
}

/// The right-aligned system info, in order: version·RAM·clock (always),
/// the `(AI active)` badge, the read-only badge. The context ring lives in
/// the bottom status strip only (one gauge, one percentage — task 016
/// originally showed it in both rows).
///
/// The passive `F1 commands` hint (task 046) is gone: task 056 moved the
/// palette into the clickable `Commands(F1)` segment, and printing the same
/// fact twice was noise (the card's open question #3).
fn right_items(state: &TopbarState) -> Vec<(String, Style)> {
    let mut items = vec![(
        format!(
            "{}{SEP}{}{SEP}{}",
            badges::version_badge(),
            ram::badge(),
            clock::now_hms()
        ),
        Style::default().fg(accent()).bg(theme::bar_bg()).bold(),
    )];
    if let Some(load) = state.model_load {
        // Task 160: the local model's load badge — a spinner while it loads,
        // a brief confirmation / failure afterwards. Between the info block
        // and the mode badges, so the info block is always kept.
        let (label, style) = match load.phase {
            ModelLoadPhase::Loading => (
                format!(
                    "{} {}",
                    SPINNER_FRAMES[load.frame % SPINNER_FRAMES.len()],
                    crate::i18n::t("hud-loading-model")
                ),
                Style::default().fg(accent()).bg(theme::bar_bg()).bold(),
            ),
            ModelLoadPhase::Ready => (
                crate::i18n::t("hud-model-ready"),
                Style::default().fg(accent()).bg(theme::bar_bg()).bold(),
            ),
            ModelLoadPhase::Failed => (
                crate::i18n::t("hud-model-failed"),
                Style::default()
                    .fg(theme::ansi(1))
                    .bg(theme::bar_bg())
                    .bold(),
            ),
        };
        items.push((label, style));
    }
    if state.ai_active {
        items.push((
            crate::i18n::t("hud-ai-active"),
            Style::default()
                .fg(theme::ansi(1))
                .bg(theme::bar_bg())
                .add_modifier(Modifier::DIM),
        ));
    }
    if let Some(ro) = badges::read_only_badge(state.read_only) {
        items.push((
            ro.to_owned(),
            Style::default()
                .fg(theme::ansi(1))
                .bg(theme::bar_bg())
                .bold(),
        ));
    }
    items
}

/// The total width of info items joined by [`SEP`].
fn items_width(items: &[(String, Style)]) -> u16 {
    let text: u16 = items.iter().map(|(label, _)| label.len() as u16).sum();
    text.saturating_add(items.len().saturating_sub(1) as u16 * SEP.len() as u16)
}

/// The total width of segments joined by [`SEP`].
fn segs_width(segs: &[Segment]) -> u16 {
    let text: u16 = segs.iter().map(|s| s.label.len() as u16).sum();
    text.saturating_add(segs.len().saturating_sub(1) as u16 * SEP.len() as u16)
}

/// The topbar layout for a row of `width` columns: clickable segments
/// left-aligned at the row start, system info right-aligned at the row
/// end. When the row is too narrow, clickable segments are dropped from
/// the right first (RO, then AI, then Settings), so `Commands(F1)` — the
/// palette entry point — is the last left segment to survive; if the row
/// is still too small, info items are dropped from the right — the
/// version·RAM·clock block is always kept (it is clipped only if the row
/// is narrower than it). The `Panel(Ctrl+Alt+B)` segment (task 058) is the
/// *first* left segment while an app owns the screen, so it is the last one
/// dropped on a narrow row.
#[must_use]
pub fn segments(width: usize, state: &TopbarState) -> Vec<Segment> {
    let width = width as u16;
    let mut right = right_items(state);
    while right.len() > 1 && items_width(&right) > width {
        right.pop();
    }
    let right_width = items_width(&right);

    let mut left = left_segments(state);
    while !left.is_empty() && segs_width(&left) + right_width > width {
        left.pop();
    }

    let mut out = Vec::with_capacity(left.len() + right.len());
    let mut col = 0u16;
    for mut seg in left {
        seg.start = col;
        let end = col + seg.label.len() as u16;
        seg.end = end;
        out.push(seg);
        col = end + SEP.len() as u16;
    }
    let mut col = width.saturating_sub(right_width);
    for (label, style) in right {
        let len = label.len() as u16;
        out.push(Segment {
            start: col,
            end: col + len,
            label,
            style,
            action: None,
        });
        col += len + SEP.len() as u16;
    }
    out
}

/// The action of the segment under column `col`, or `None` (gaps and
/// system info are not clickable).
#[must_use]
pub fn hit(segments: &[Segment], col: u16) -> Option<TopbarAction> {
    segments
        .iter()
        .find(|seg| seg.start <= col && col < seg.end)
        .and_then(|seg| seg.action)
}

/// The painted style of a segment: its base style, plus reverse video
/// while hovered (only clickable segments can be hovered).
#[must_use]
pub fn style_for(seg: &Segment, hovered: bool) -> Style {
    if hovered && seg.action.is_some() {
        seg.style.add_modifier(Modifier::REVERSED)
    } else {
        seg.style
    }
}

/// Draw the topbar into the top row of `area`: a uniform background
/// edge-to-edge, then the segments (left) and system info (right).
///
/// `hover` highlights a segment (reverse video); it is ignored for gaps
/// and system info.
pub fn draw(f: &mut ratatui::Frame, area: Rect, state: &TopbarState, hover: Option<TopbarAction>) {
    if area.height == 0 {
        return;
    }
    // Paint the whole row with the HUD background first: the segments only
    // cover the cells they use, and the rest of the row would keep the
    // buffer's default black, making the bar look two-tone.
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::bar_bg()));
    for seg in segments(area.width as usize, state) {
        let style = style_for(&seg, hover == seg.action);
        f.buffer_mut().set_stringn(
            area.x.saturating_add(seg.start),
            area.y,
            &seg.label,
            seg.label.len(),
            style,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_ai_badge(state: &TopbarState) -> bool {
        right_items(state)
            .iter()
            .any(|(label, _)| label == "(AI active)")
    }

    fn layout(width: usize, state: &TopbarState) -> Vec<Segment> {
        segments(width, state)
    }

    fn label_at<'a>(segs: &'a [Segment], label: &str) -> Option<&'a Segment> {
        segs.iter().find(|s| s.label == label)
    }

    fn full_state() -> TopbarState {
        TopbarState {
            read_only: false,
            ai_active: false,
            ai_enabled: true,
            panel_open: false,
            model_load: None,
        }
    }

    #[test]
    fn the_ai_active_badge_is_shown_only_when_active() {
        let off = TopbarState {
            ai_active: false,
            ..full_state()
        };
        let on = TopbarState {
            ai_active: true,
            ..full_state()
        };
        assert!(!has_ai_badge(&off));
        assert!(has_ai_badge(&on));
    }

    #[test]
    fn the_ai_active_badge_is_dim_red_like_the_editor_prefix() {
        let state = TopbarState {
            ai_active: true,
            ..full_state()
        };
        let (_, style) = right_items(&state)
            .into_iter()
            .find(|(label, _)| label == "(AI active)")
            .expect("badge present");
        assert_eq!(style.fg, Some(theme::ansi(1)));
        assert!(style.add_modifier.contains(Modifier::DIM));
    }

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn draw_row_to_buffer(width: u16) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| {
                draw(f, Rect::new(0, 0, width, 1), &full_state(), None);
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    #[test]
    fn draw_paints_the_entire_row_with_the_hud_background() {
        let buffer = draw_row_to_buffer(80);
        for x in 0..80u16 {
            let cell = buffer.cell((x, 0)).expect("cell in bounds");
            assert_eq!(
                cell.bg,
                theme::bar_bg(),
                "cell {x} must share the HUD background"
            );
        }
    }

    #[test]
    fn draw_paints_the_full_row_even_with_badges() {
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let state = TopbarState {
            read_only: true,
            ai_active: true,
            ai_enabled: true,
            panel_open: false,
            model_load: None,
        };
        terminal
            .draw(|f| draw(f, Rect::new(0, 0, 100, 1), &state, None))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        for x in 0..100u16 {
            let cell = buffer.cell((x, 0)).expect("cell in bounds");
            assert_eq!(
                cell.bg,
                theme::bar_bg(),
                "cell {x} must share the HUD background"
            );
        }
    }

    #[test]
    fn segments_are_left_aligned_and_info_is_right_aligned() {
        let segs = layout(80, &full_state());
        let panel = label_at(&segs, &panel_label()).expect("panel present");
        assert_eq!(panel.start, 0, "the panel segment leads the left group");
        assert_eq!(panel.action, Some(TopbarAction::TogglePanel));
        let commands = label_at(&segs, "Commands(F1)").expect("commands present");
        assert_eq!(
            commands.start,
            panel.end + 2,
            "one separator after the panel"
        );
        assert_eq!(commands.action, Some(TopbarAction::Commands));
        assert_eq!(
            commands.style,
            Style::default().fg(theme::fg()).bg(theme::bar_bg()),
            "the palette segment wears the normal interactive style"
        );
        // The last segment is the version·RAM·clock block, anchored to the
        // row end.
        let info = segs.last().expect("info present");
        assert_eq!(info.action, None);
        assert!(info.label.starts_with("basher v"));
        assert_eq!(info.end, 80, "info must end at the row end");
    }

    #[test]
    fn the_left_group_has_its_menu_order() {
        let segs = layout(140, &full_state());
        let labels: Vec<String> = segs
            .iter()
            .filter(|s| s.action.is_some())
            .map(|s| s.label.to_owned())
            .collect();
        // Menu order (task 089, DC-076): the panel leads — it is the segment
        // that must always be visible, and the left group is dropped from its
        // right end, so the first entry is the last survivor. The chords in
        // the labels are the platform's (task 091, DC-078).
        assert_eq!(
            labels,
            [
                panel_label(),
                "Commands(F1)".to_owned(),
                settings_label(),
                ai_label(),
                ro_label()
            ]
        );
    }

    #[test]
    fn separators_between_segments_are_not_clickable() {
        let segs = layout(80, &full_state());
        let commands = label_at(&segs, "Commands(F1)").expect("commands present");
        let settings = label_at(&segs, &settings_label()).expect("settings present");
        // The two gap columns between Commands and Settings.
        assert_eq!(hit(&segs, commands.end), None);
        assert_eq!(hit(&segs, commands.end + 1), None);
        assert_eq!(settings.start, commands.end + 2);
        assert_eq!(hit(&segs, settings.start), Some(TopbarAction::Settings));
    }

    #[test]
    fn hit_maps_each_segment_to_its_action() {
        let segs = layout(80, &full_state());
        assert_eq!(hit(&segs, 0), Some(TopbarAction::TogglePanel));
        for seg in &segs {
            if let Some(action) = seg.action {
                assert_eq!(hit(&segs, seg.start), Some(action));
                assert_eq!(hit(&segs, seg.end - 1), Some(action));
            }
        }
        // Beyond the row.
        assert_eq!(hit(&segs, 999u16), None);
    }

    /// The platform's label for a chord segment (task 091, DC-078): a test
    /// must never hardcode a chord the platform cannot send (`Panel(F12)` on
    /// macOS, `Panel(Ctrl+Alt+B)` elsewhere).
    fn labelled(word: &str, chord: Chord) -> String {
        format!("{word}{}", chord.hint())
    }

    fn panel_label() -> String {
        labelled("Panel", Chord::Panel)
    }

    fn settings_label() -> String {
        labelled("Settings", Chord::Settings)
    }

    fn ai_label() -> String {
        labelled("AI", Chord::AiMode)
    }

    fn ro_label() -> String {
        labelled("RO", Chord::ReadOnly)
    }

    /// The narrowest row width at which `label` is still laid out. Because
    /// the left group is dropped from its right end, the segment with the
    /// smallest such width is the last survivor.
    fn first_width_showing(label: &str, state: &TopbarState) -> usize {
        (0..=200usize)
            .find(|&width| label_at(&layout(width, state), label).is_some())
            .expect("label is laid out at some width")
    }

    #[test]
    fn the_panel_segment_is_the_last_left_survivor() {
        let state = full_state();
        let panel = first_width_showing(&panel_label(), &state);
        let commands = first_width_showing("Commands(F1)", &state);
        let settings = first_width_showing(&settings_label(), &state);
        let ai = first_width_showing(&ai_label(), &state);
        let ro = first_width_showing(&ro_label(), &state);
        // Task 089 (DC-076): the panel leads, so it outlives everything; the
        // older drop order is unchanged behind it.
        assert!(
            panel <= commands,
            "Panel({panel}) must outlive Commands({commands})"
        );
        assert!(
            commands < settings,
            "Commands({commands}) must outlive Settings({settings})"
        );
        assert!(
            settings <= ai && ai <= ro,
            "the old drop order stays: Settings({settings}) ≥ AI({ai}) ≥ RO({ro})"
        );
        // And at a width where the whole left group is present, the click
        // target sits inside the row.
        let segs = layout(200, &state);
        let commands = label_at(&segs, "Commands(F1)").expect("commands present");
        assert!(commands.end <= 200);
    }

    #[test]
    fn narrow_rows_drop_segments_from_the_right() {
        // Wide enough for all five.
        let segs = layout(140, &full_state());
        assert!(label_at(&segs, &panel_label()).is_some());
        assert!(label_at(&segs, "Commands(F1)").is_some());
        assert!(label_at(&segs, &ro_label()).is_some());
        assert!(label_at(&segs, &ai_label()).is_some());
        assert!(label_at(&segs, &settings_label()).is_some());
        // A narrow row keeps the panel (the segment that must always be
        // visible, DC-076) and drops the stateful toggles from the right. At
        // 60 columns the info block leaves room for the panel alone.
        let at_60 = layout(60, &full_state());
        assert!(
            label_at(&at_60, &panel_label()).is_some(),
            "the panel affordance is the last survivor: {:?}",
            at_60.iter().map(|s| s.label.as_str()).collect::<Vec<_>>()
        );
        assert!(
            label_at(&at_60, &ro_label()).is_none(),
            "RO drops before the panel"
        );
        // The info block survives (it is the minimum).
        assert!(segs
            .last()
            .map(|s| s.label.starts_with("basher v"))
            .unwrap_or(false));
        // Zero width: nothing panics, no out-of-range columns.
        let at_0 = layout(0, &full_state());
        for seg in &at_0 {
            assert!(seg.start <= seg.end);
        }
    }

    #[test]
    fn the_click_map_matches_the_rendered_width() {
        // Every rendered segment is clickable exactly within its range.
        for width in [0usize, 1, 10, 30, 40, 60, 80, 200] {
            let segs = layout(width, &full_state());
            for col in 0..width as u16 {
                let expected = segs
                    .iter()
                    .find(|s| s.start <= col && col < s.end)
                    .and_then(|s| s.action);
                assert_eq!(hit(&segs, col), expected, "width {width}, col {col}");
            }
        }
    }

    #[test]
    fn the_ai_segment_is_greyed_when_ai_is_disabled() {
        let state = TopbarState {
            ai_enabled: false,
            ..full_state()
        };
        let segs = layout(140, &state);
        let ai = label_at(&segs, &ai_label()).expect("ai present");
        assert_eq!(
            ai.action, None,
            "the AI segment is not clickable when disabled"
        );
        assert_eq!(
            ai.style.fg,
            Some(theme::ansi(8)),
            "the AI segment is dimmed"
        );
        // Hovering a disabled segment does nothing (style_for keeps the
        // base style when the segment has no action).
        assert_eq!(style_for(ai, true), ai.style);
    }

    #[test]
    fn the_ro_segment_shows_its_state() {
        let off = layout(140, &full_state());
        let ro_off = label_at(&off, &ro_label()).expect("ro present");
        assert_eq!(ro_off.style.fg, Some(theme::ansi(8)));
        let on = layout(
            140,
            &TopbarState {
                read_only: true,
                ..full_state()
            },
        );
        let ro_on = label_at(&on, &ro_label()).expect("ro present");
        assert_eq!(ro_on.style.fg, Some(theme::ansi(1)));
        assert!(ro_on.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn the_ai_segment_is_active_styled_when_ai_mode_is_on() {
        let segs = layout(
            140,
            &TopbarState {
                ai_active: true,
                ..full_state()
            },
        );
        let ai = label_at(&segs, &ai_label()).expect("ai present");
        assert_eq!(ai.style.fg, Some(theme::ansi(1)));
        assert!(ai.style.add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn hover_adds_reverse_video_only_to_clickable_segments() {
        let segs = layout(80, &full_state());
        let settings = label_at(&segs, &settings_label()).expect("settings present");
        let hovered = style_for(settings, true);
        assert!(hovered.add_modifier.contains(Modifier::REVERSED));
        assert!(!style_for(settings, false)
            .add_modifier
            .contains(Modifier::REVERSED));
        let info = segs.last().expect("info present");
        assert!(
            !style_for(info, true)
                .add_modifier
                .contains(Modifier::REVERSED),
            "system info never inverts"
        );
    }

    #[test]
    fn the_right_info_keeps_the_legacy_content() {
        let state = TopbarState {
            read_only: true,
            ai_active: true,
            ..full_state()
        };
        let labels: Vec<String> = right_items(&state).into_iter().map(|(l, _)| l).collect();
        assert!(labels[0].starts_with("basher v"), "version block first");
        assert!(labels.iter().any(|l| l == "(AI active)"));
        assert!(labels.last().map(String::as_str) == Some("RO"));
    }

    #[test]
    fn the_load_badge_shows_the_loading_spinner() {
        // Card 160: while the local model loads, the badge animates in the
        // top row — the spinner frame of the moment, then the label.
        let state = TopbarState {
            model_load: Some(ModelLoadBadge {
                phase: ModelLoadPhase::Loading,
                frame: 3,
            }),
            ..full_state()
        };
        let labels: Vec<String> = right_items(&state).into_iter().map(|(l, _)| l).collect();
        assert!(
            labels
                .iter()
                .any(|l| l.starts_with(SPINNER_FRAMES[3]) && l.ends_with("loading model…")),
            "the loading badge animates: {labels:?}"
        );
    }

    #[test]
    fn the_load_badge_confirms_ready_and_failure() {
        let ready = TopbarState {
            model_load: Some(ModelLoadBadge {
                phase: ModelLoadPhase::Ready,
                frame: 0,
            }),
            ..full_state()
        };
        let labels: Vec<String> = right_items(&ready).into_iter().map(|(l, _)| l).collect();
        assert!(labels.iter().any(|l| l == "model ready"), "{labels:?}");
        let failed = TopbarState {
            model_load: Some(ModelLoadBadge {
                phase: ModelLoadPhase::Failed,
                frame: 0,
            }),
            ..full_state()
        };
        let items = right_items(&failed);
        let (_, style) = items
            .iter()
            .find(|(l, _)| l == "model failed")
            .expect("the failed badge present");
        assert_eq!(
            style.fg,
            Some(theme::ansi(1)),
            "the failure wears the alarm red"
        );
    }

    #[test]
    fn the_load_badge_is_absent_without_a_load() {
        let labels: Vec<String> = right_items(&full_state())
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        assert!(
            labels.iter().all(|l| !l.contains("model")),
            "no load badge without a load: {labels:?}"
        );
    }

    #[test]
    fn the_panel_segment_is_always_in_the_bar() {
        // Task 089 (DC-076): the panel is the assistant's surface at the shell
        // prompt too, so the segment is always there — no app required — and it
        // leads the left group (the last survivor of a narrow row).
        let state = full_state();
        let segs = layout(140, &state);
        let panel = label_at(&segs, &panel_label()).expect("panel segment present");
        assert_eq!(panel.action, Some(TopbarAction::TogglePanel));
        assert_eq!(panel.start, 0, "the panel segment leads the bar");
        assert_eq!(hit(&segs, panel.start), Some(TopbarAction::TogglePanel));
        // The right block no longer repeats the chord (task 057's hint is
        // replaced, never duplicated).
        let right: Vec<String> = right_items(&state)
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert!(
            !right.iter().any(|label| label.contains("Ctrl+Alt+B")),
            "the chord is printed twice: {right:?}"
        );
        // `Commands(F1)` still fits on a normal row.
        assert!(label_at(&segs, "Commands(F1)").is_some());
    }

    #[test]
    fn the_panel_segment_survives_the_narrowest_split_width() {
        // 80 columns is the smallest terminal that can host the split; the
        // panel segment must be laid out there (with the version block).
        let state = full_state();
        let at_80 = layout(80, &state);
        assert!(
            label_at(&at_80, &panel_label()).is_some(),
            "80 columns must still show the panel affordance: {:?}",
            at_80.iter().map(|s| s.label.as_str()).collect::<Vec<_>>()
        );
        // It is the last left survivor on a narrow row (the panel is refused
        // below 80 columns anyway, so this is a defensive ordering pin).
        let panel_first = first_width_showing(&panel_label(), &state);
        let commands_first = first_width_showing("Commands(F1)", &state);
        assert!(
            panel_first <= commands_first,
            "Panel({panel_first}) must outlive Commands({commands_first})"
        );
    }

    #[test]
    fn the_panel_segment_shows_the_open_state() {
        let closed = layout(
            140,
            &TopbarState {
                panel_open: false,
                ..full_state()
            },
        );
        let closed = label_at(&closed, &panel_label()).expect("panel segment");
        let open = layout(
            140,
            &TopbarState {
                panel_open: true,
                ..full_state()
            },
        );
        let open = label_at(&open, &panel_label()).expect("panel segment");
        assert_eq!(open.style.fg, Some(theme::ansi(6)), "open wears the accent");
        assert!(open.style.add_modifier.contains(Modifier::BOLD));
        assert_ne!(closed.style.fg, open.style.fg);
    }

    /// Task 056: the palette hint moved into the clickable segment, so the
    /// right block must not print `F1 commands` a second time.
    #[test]
    fn the_passive_palette_hint_is_gone_from_the_right_block() {
        for state in [
            full_state(),
            TopbarState {
                read_only: true,
                ai_active: true,
                ai_enabled: true,
                panel_open: false,
                model_load: None,
            },
        ] {
            let joined = right_items(&state)
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                !joined.contains("F1 commands"),
                "the right block repeats the palette hint: {joined:?}"
            );
        }
        let buffer = draw_row_to_buffer(80);
        let row: String = (0..80u16)
            .map(|x| buffer.cell((x, 0)).map(|c| c.symbol()).unwrap_or(" "))
            .collect();
        assert!(!row.contains("F1 commands"), "{row:?}");
        assert!(row.contains("Commands(F1)"), "{row:?}");
    }

    /// The context ring lives only in the bottom strip (owner decision):
    /// the topbar never renders a gauge or a percentage — not after the
    /// clock, and not with any state.
    #[test]
    fn the_topbar_never_renders_the_context_ring() {
        for state in [
            full_state(),
            TopbarState {
                read_only: true,
                ai_active: true,
                ai_enabled: true,
                panel_open: false,
                model_load: None,
            },
        ] {
            let labels: String = right_items(&state)
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
                .join(" ");
            assert!(!labels.contains('▮'), "{labels:?}");
            assert!(!labels.contains('▯'), "{labels:?}");
            assert!(!labels.contains('%'), "{labels:?}");
        }
        let buffer = draw_row_to_buffer(80);
        let row: String = (0..80u16)
            .map(|x| buffer.cell((x, 0)).map(|c| c.symbol()).unwrap_or(" "))
            .collect();
        assert!(!row.contains('▮') && !row.contains('%'), "{row:?}");
    }
}
