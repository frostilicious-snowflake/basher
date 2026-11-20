//! The `:resume` session picker (task 020): the view, its fuzzy
//! filter, its line composer, and the resume banner.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// The open session picker (`:resume`, task 020): the saved conversations
/// (file mtime, newest first), the typed query, the filtered row indices,
/// and the selected row.
#[derive(Debug)]
pub(crate) struct ResumeView {
    /// All loaded sessions (newest first).
    pub(crate) all: Vec<crate::ai::persistence::SessionListItem>,
    /// The indices into `all` visible after the query filter.
    pub(crate) entries: Vec<usize>,
    /// The typed query (fuzzy, against the title and the cwd).
    pub(crate) query: String,
    /// The selected row's index into `entries`.
    pub(crate) selected: usize,
}

/// The session picker's fuzzy filter (task 020): every session whose
/// title *or* cwd scores against the query (the history picker's fuzzy
/// scorer; the better of the two scores wins), sorted by score — ties keep
/// the mtime order (newest first). An empty query shows everything,
/// newest first.
#[must_use]
pub(crate) fn filter_resume_entries(
    all: &[crate::ai::persistence::SessionListItem],
    query: &str,
) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..all.len()).collect();
    }
    let mut scored: Vec<(u32, usize)> = Vec::new();
    for (i, item) in all.iter().enumerate() {
        let title = crate::history::score(query, &item.record.title);
        let cwd = item
            .record
            .cwd
            .as_deref()
            .and_then(|cwd| crate::history::score(query, cwd));
        if let Some(score) = Option::max(title, cwd) {
            scored.push((score, i));
        }
    }
    // Stable: score ties keep the mtime-descending order.
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, i)| i).collect()
}

/// Compose the session picker's overlay lines (task 020): the header
/// (count + legend), one row per session — `HH:MM  ~/cwd  "title"  N
/// turns` plus the read-only mark (`RO`) — truncated (no wrap) and
/// head-capped to `capacity` (the newest rows win).
pub(crate) fn resume_view_lines(
    view: &ResumeView,
    width: usize,
    capacity: usize,
) -> Vec<Line<'static>> {
    let home = dirs::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        crate::i18n::ta(
            "app-sessions-type-to-filter-move-enter-resume",
            &[("arg1", format!("{}", view.entries.len()))],
        ),
        Style::default().add_modifier(Modifier::DIM),
    )];
    if view.entries.is_empty() {
        lines.push(Line::styled(
            crate::i18n::t("app-no-matching-sessions"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    } else {
        for (i, &idx) in view.entries.iter().enumerate() {
            let record = &view.all[idx].record;
            let base = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            let dim = base.add_modifier(Modifier::DIM);
            let time = view.all[idx]
                .mtime
                .map(|t| t.format("%H:%M").to_string())
                .unwrap_or_else(|| "—".to_owned());
            let cwd = record
                .cwd
                .as_deref()
                .map(|c| crate::history::shorten_cwd(c, &home, 24))
                .unwrap_or_else(|| "—".to_owned());
            // Turns = user messages (each one is a user turn).
            let turns = record
                .messages
                .iter()
                .filter(|m| m.role == crate::llm::ChatRole::User)
                .count();
            let turns_text = crate::i18n::ta(
                "app-turns-turn",
                &[
                    ("turns", format!("{turns}")),
                    ("arg1", format!("{}", if turns == 1 { "" } else { "s" })),
                ],
            );
            let ro_len = if record.read_only { 3 } else { 0 }; // " RO"
                                                               // Room left for the quoted title: header parts + marks + one
                                                               // cell of slack. Truncated with an ellipsis (head kept), never
                                                               // wrapped.
            let room = width.saturating_sub(
                time.chars().count()
                    + 2
                    + cwd.chars().count()
                    + 2
                    + 2
                    + turns_text.chars().count()
                    + 2
                    + ro_len
                    + 1,
            );
            let quoted = format!("\"{}\"", record.title);
            let title = if quoted.chars().count() > room {
                let head: String = quoted.chars().take(room.saturating_sub(1)).collect();
                format!("{head}…")
            } else {
                quoted
            };
            let mut spans = vec![
                Span::styled(time, dim),
                Span::styled("  ", base),
                Span::styled(cwd, dim),
                Span::styled("  ", base),
                Span::styled(title, base),
                Span::styled(format!("  {turns_text}"), dim),
            ];
            if record.read_only {
                spans.push(Span::styled(" RO", dim));
            }
            lines.push(Line::from(spans));
        }
    }
    if lines.len() > capacity {
        lines.truncate(capacity);
    }
    lines
}

/// The dim scrollback banner committed when a session is resumed (task
/// 020).
#[must_use]
pub(crate) fn resume_banner(time: &str, messages: usize) -> String {
    crate::i18n::ta(
        "app-resumed-session-from-time-messages-messages",
        &[
            ("time", format!("{time}")),
            ("messages", format!("{messages}")),
        ],
    )
}
