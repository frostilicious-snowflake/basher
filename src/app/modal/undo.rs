//! The `:undo` list (DC-024): the view, the restore gate's double-press /
//! drift-fingerprint confirm, and the list/preview/warning composers.

use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::super::{style_for, TKind};
use super::{truncate_keep_tail, truncate_line};
use crate::theme;

/// The most recent ops the undo list (`:undo`, DC-024) shows.
pub(crate) const UNDO_LIST_LIMIT: usize = 20;

/// The open `:undo` list (DC-024): recent destructive ops (newest first),
/// the selected index, an optional bounded before-vs-after preview of the
/// selected op, and the last restore error (shown under the list — restore
/// failures never crash, they stay put).
#[derive(Debug)]
pub(crate) struct UndoView {
    /// The ops (newest first).
    pub(crate) ops: Vec<crate::journal::restore::Op>,
    /// The selected op's index.
    pub(crate) selected: usize,
    /// The composed preview lines for the selected op; `None` = list view.
    pub(crate) preview: Option<Vec<Line<'static>>>,
    /// The restore-guard warning (task 029). While this is open the ops
    /// list is hidden and a second `r` is required to restore.
    pub(crate) warning: Option<UndoWarning>,
    /// The last restore error.
    pub(crate) error: Option<String>,
}

/// The restore-guard warning (task 029): the op it belongs to and the
/// composed lines — the hard warning, the drift detail, and the
/// before-vs-current diff.
#[derive(Debug)]
pub(crate) struct UndoWarning {
    pub(crate) index: usize,
    pub(crate) lines: Vec<Line<'static>>,
}

/// A key action for the open undo list.
pub(crate) enum UndoAction {
    /// Close the list.
    Close,
    /// Move the selection by ±1 (wrapping).
    Move(i32),
    /// Toggle the bounded preview of the op at the index.
    TogglePreview(usize),
    /// Restore the op at the index.
    Restore(usize),
}

/// Style one preview entry as a ratatui line, bounded to `width` cells.
pub(crate) fn preview_to_lines(
    preview: &[(crate::journal::restore::PreviewKind, String)],
    width: usize,
) -> Vec<Line<'static>> {
    preview
        .iter()
        .map(|(kind, text)| {
            let style = match kind {
                crate::journal::restore::PreviewKind::Header => {
                    Style::default().add_modifier(Modifier::BOLD)
                }
                crate::journal::restore::PreviewKind::Removed => {
                    Style::default().fg(theme::ansi(1))
                }
                crate::journal::restore::PreviewKind::Added => Style::default().fg(theme::ansi(2)),
                crate::journal::restore::PreviewKind::Context
                | crate::journal::restore::PreviewKind::Note => {
                    Style::default().add_modifier(Modifier::DIM)
                }
                crate::journal::restore::PreviewKind::File => Style::default(),
            };
            let text: String = text.chars().take(width).collect();
            Line::styled(text, style)
        })
        .collect()
}

/// One warning-state header legend.
pub(crate) fn undo_warning_header() -> String {
    crate::i18n::t("app-undo-external-change-detected-r-restore-anyway")
}

/// The restore-guard warning lines (task 029): the hard warning, one
/// dim line naming each drifted/deleted file, the confirm hint, and the
/// before-vs-current diff (task 014's preview — the visibility floor).
pub(crate) fn undo_warning_lines(
    op: &crate::journal::restore::Op,
    drift: &crate::journal::restore::DriftReport,
    snapshots_dir: &std::path::Path,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        truncate_line(&crate::journal::restore::warning_line(op), width),
        style_for(TKind::Error).add_modifier(Modifier::BOLD),
    )];
    for detail in crate::journal::restore::drift_details(drift) {
        lines.push(Line::styled(
            truncate_keep_tail(&detail, width),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    lines.push(Line::styled(
        truncate_line(
            &crate::i18n::t("app-r-again-to-restore-anyway-esc-cancels"),
            width,
        ),
        Style::default().add_modifier(Modifier::DIM),
    ));
    lines.extend(preview_to_lines(
        &crate::journal::restore::preview(op, snapshots_dir),
        width,
    ));
    lines
}

/// Apply one `r` press to the undo view through the restore gate
/// (task 029, DC-024): the common case (current content matches the
/// post-command fingerprint) proceeds immediately; an observed external
/// change opens the warning view instead and returns `false` — the
/// restore must not run until the user presses `r` again on the warning.
///
/// Kept free of journal/restore side effects so the double-confirm state
/// machine is unit-testable.
pub(crate) fn undo_confirm_press(
    view: &mut UndoView,
    verify_external: bool,
    snapshots_dir: &std::path::Path,
    width: usize,
) -> bool {
    let Some(op) = view.ops.get(view.selected).cloned() else {
        return false;
    };
    // The second explicit confirmation: `r` on the open warning proceeds.
    if view
        .warning
        .as_ref()
        .is_some_and(|warning| warning.index == view.selected)
    {
        return true;
    }
    match crate::journal::restore::gate(&op, verify_external) {
        crate::journal::restore::Gate::Proceed => true,
        crate::journal::restore::Gate::Warn(drift) => {
            view.preview = None;
            view.warning = Some(UndoWarning {
                index: view.selected,
                lines: undo_warning_lines(&op, &drift, snapshots_dir, width),
            });
            false
        }
    }
}

/// Compose the undo list/preview overlay lines (DC-024): the header (with
/// the key legend), the op list — or the selected op's preview — and the
/// error line under the list. Ops without any snapshot are dimmed
/// "no snapshot" (not restorable); the selected op is reversed. Tail-capped
/// to `capacity` (the newest lines win).
pub(crate) fn undo_view_lines(view: &UndoView, capacity: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        if view.warning.is_some() {
            undo_warning_header()
        } else {
            crate::i18n::ta(
                "app-undo-operation-s-move-enter-preview-r",
                &[("arg1", format!("{}", view.ops.len()))],
            )
        },
        Style::default().add_modifier(Modifier::DIM),
    )];
    if let Some(warning) = &view.warning {
        lines.extend(warning.lines.iter().cloned());
    } else if let Some(preview) = &view.preview {
        lines.extend(preview.iter().cloned());
    } else {
        for (i, op) in view.ops.iter().enumerate() {
            let files = if op.count > 1 {
                crate::i18n::ta("app-saves", &[("arg1", format!("{}", op.count))])
            } else {
                crate::i18n::ta(
                    "app-file",
                    &[
                        ("arg1", format!("{}", op.files.len())),
                        (
                            "arg2",
                            format!("{}", if op.files.len() == 1 { "" } else { "s" }),
                        ),
                    ],
                )
            };
            let mut text = format!("{}. {}  {}  ({files})", i + 1, op.line, op.time);
            if op.author.is_agent() {
                text.push_str("  ⚙");
            }
            if op.partial {
                text.push_str(&crate::i18n::t("app-partial"));
            }
            if !op.has_snapshot() {
                text.push_str(&crate::i18n::t("app-no-snapshot"));
            }
            let style = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else if !op.has_snapshot() {
                Style::default().add_modifier(Modifier::DIM)
            } else {
                Style::default()
            };
            lines.push(Line::styled(text, style));
        }
    }
    if let Some(err) = &view.error {
        lines.push(Line::styled(format!("! {err}"), style_for(TKind::Error)));
    }
    if lines.len() > capacity {
        let skip = lines.len() - capacity;
        lines = lines.split_off(skip);
    }
    lines
}
