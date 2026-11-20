//! The command palette (task 046): the line composer over the
//! palette's matches.

use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use crate::theme;

/// Compose the command palette's overlay lines (task 046): a header, one row
/// per matching command (`keys  help`, the selected row highlighted), and a
/// hint when nothing matches. Rows are truncated, never wrapped.
pub(crate) fn palette_view_lines(
    palette: &crate::input::palette::Palette,
    width: usize,
    capacity: usize,
) -> Vec<Line<'static>> {
    use crate::input::palette::ENTRIES;

    let mut lines = Vec::new();
    let header = if palette.query().is_empty() {
        crate::i18n::t("palette-header")
    } else {
        crate::i18n::ta(
            "palette-header-filter",
            &[("query", palette.query().to_owned())],
        )
    };
    lines.push(Line::styled(
        header,
        Style::default()
            .fg(theme::ansi(15))
            .add_modifier(Modifier::BOLD),
    ));
    if palette.is_empty() {
        lines.push(Line::styled(
            crate::i18n::ta(
                "palette-no-match",
                &[("query", format!("{:?}", palette.query()))],
            ),
            Style::default().fg(theme::ansi(1)),
        ));
        return lines;
    }
    let selected_keys = palette.selected().map(|entry| entry.keys);
    let selected = palette
        .matches()
        .iter()
        .position(|index| ENTRIES.get(*index).map(|e| e.keys) == selected_keys)
        .unwrap_or(0);
    // Keep the selected row visible: a window of `capacity - 2` rows.
    let window = capacity.saturating_sub(2).max(1);
    let first = selected
        .saturating_sub(window / 2)
        .min(palette.len().saturating_sub(window));
    for offset in 0..window {
        let Some(index) = palette.matches().get(first + offset) else {
            break;
        };
        let Some(entry) = ENTRIES.get(*index) else {
            continue;
        };
        let is_selected = first + offset == selected;
        let text = format!(
            "{} {:<22} {}",
            if is_selected { "▸" } else { " " },
            entry.keys,
            crate::input::palette::help_text(entry)
        );
        let text: String = text.chars().take(width).collect();
        let style = if is_selected {
            Style::default()
                .fg(theme::bg())
                .bg(theme::ansi(4))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::ansi(7))
        };
        lines.push(Line::styled(text, style));
    }
    lines.push(Line::styled(
        crate::i18n::t("palette-footer"),
        Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
    ));
    // Pad to the previous frame's height so a narrowed list cannot leave the
    // rows it no longer fills on screen (the overlay paints only what it
    // returns).
    while lines.len() < capacity {
        lines.push(Line::default());
    }
    lines
}
