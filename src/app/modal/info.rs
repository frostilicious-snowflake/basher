//! The reply overlay (BR-017): the scrollable `:`-command listing and
//! its line composer.

use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::super::wrapped_reasoning_lines;

/// The open reply overlay (BR-017): a scrollable view of a `:`-command's
/// listing (`:notes`, `:memory`, `:skills`). Opened instead of a one-line
/// notice so a long reply is readable in full, stays until the user closes it,
/// and can be scrolled when it outgrows the screen. It owns the keyboard like
/// the other pickers; no key of it reaches the shell.
#[derive(Debug, Clone, Default)]
pub(crate) struct InfoView {
    /// The listing text; wrapped to the pane width at compose time (`\n`
    /// separates sections, so one item per line stays one item per line).
    pub(crate) text: String,
    /// Lines scrolled from the top. The upper clamp is applied at compose
    /// time, where the wrapped line count is known.
    pub(crate) scroll: usize,
}

/// Compose the reply overlay's lines (BR-017): a pinned, dim hint row, then
/// the wrapped listing, scrolled by `view.scroll` and capped to `capacity`.
/// The hint never scrolls away, so the keys are always on screen.
pub(crate) fn info_view_lines(
    view: &InfoView,
    width: usize,
    capacity: usize,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if capacity == 0 {
        return lines;
    }
    lines.push(Line::styled(
        crate::i18n::t("app-info-scroll-hint").to_owned(),
        Style::default().add_modifier(Modifier::DIM),
    ));
    let body_capacity = capacity - 1;
    let body = wrapped_reasoning_lines(&view.text, width);
    let scroll = view.scroll.min(body.len().saturating_sub(body_capacity));
    for text in body.into_iter().skip(scroll).take(body_capacity) {
        lines.push(Line::styled(text, Style::default()));
    }
    lines
}
