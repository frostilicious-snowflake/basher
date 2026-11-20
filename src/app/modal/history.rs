//! The `Ctrl+R` history picker (task 019): the view (scope + fuzzy
//! query) and its line composer.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme;

/// The open fuzzy history picker (`Ctrl+R`, task 019): the journal's
/// entries (newest first), the typed query, the current scope, and the
/// selected row.
#[derive(Debug)]
pub(crate) struct HistoryView {
    /// All loaded entries (newest first).
    pub(crate) all: Vec<crate::history::HistoryEntry>,
    /// The entries visible after scope + query filtering.
    pub(crate) entries: Vec<crate::history::HistoryEntry>,
    /// The typed query (fuzzy).
    pub(crate) query: String,
    /// The current scope (Tab cycles it).
    pub(crate) scope: crate::history::Scope,
    /// The selected row's index.
    pub(crate) selected: usize,
}

impl HistoryView {
    /// Re-apply the scope + query filter, clamping the selection.
    pub(crate) fn refilter(&mut self, cwd: Option<&str>, session: &str) {
        self.entries = crate::history::filter(&self.all, &self.query, self.scope, cwd, session);
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }
}

/// Compose the history picker's overlay lines (task 019): the header
/// (scope + legend), one row per entry — `time  cwd  command` with the
/// AI-author mark (`⚙`) and the known exit mark (`✓`/`✗`) — and the
/// "no history yet" notice when the scoped history is empty. Rows are
/// truncated (no wrap) and head-capped to `capacity` (the newest rows win).
pub(crate) fn history_view_lines(
    view: &HistoryView,
    width: usize,
    capacity: usize,
) -> Vec<Line<'static>> {
    let home = dirs::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        crate::i18n::ta(
            "app-history-of-tab-scope-enter-insert-alt",
            &[
                ("arg1", format!("{}", view.scope.label())),
                ("arg2", format!("{}", view.entries.len())),
                ("arg3", format!("{}", view.all.len())),
            ],
        ),
        Style::default().add_modifier(Modifier::DIM),
    )];
    if view.entries.is_empty() {
        lines.push(Line::styled(
            crate::i18n::t("app-no-history-yet"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    } else {
        for (i, entry) in view.entries.iter().enumerate() {
            let base = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            let dim = base.add_modifier(Modifier::DIM);
            let cwd = entry
                .cwd
                .as_deref()
                .map(|c| crate::history::shorten_cwd(c, &home, 24))
                .unwrap_or_else(|| "—".to_owned());
            let marks_len = (entry.author.is_agent()) as usize + entry.exit.is_some() as usize;
            // Room left for the command: header parts + marks + one cell of
            // slack. Truncated with an ellipsis (head kept), never wrapped.
            let room = width.saturating_sub(
                entry.time.chars().count() + 2 + cwd.chars().count() + 2 + marks_len * 2 + 1,
            );
            let cmd = if entry.line.chars().count() > room {
                let head: String = entry.line.chars().take(room.saturating_sub(1)).collect();
                format!("{head}…")
            } else {
                entry.line.clone()
            };
            let mut spans = vec![
                Span::styled(entry.time.clone(), dim),
                Span::styled("  ", base),
                Span::styled(cwd, dim),
                Span::styled("  ", base),
                Span::styled(cmd, base),
            ];
            if entry.author.is_agent() {
                spans.push(Span::styled(" ⚙", dim));
            }
            match entry.exit {
                Some(true) => spans.push(Span::styled(" ✓", base.fg(theme::ansi(2)))),
                Some(false) => spans.push(Span::styled(" ✗", base.fg(theme::ansi(1)))),
                None => {}
            }
            lines.push(Line::from(spans));
        }
    }
    if lines.len() > capacity {
        lines.truncate(capacity);
    }
    lines
}
