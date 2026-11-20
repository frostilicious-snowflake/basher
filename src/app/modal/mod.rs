//! The modal/picker views (task 146): the five picker surfaces — the
//! `:undo` list, the `Ctrl+R` history picker, the `:resume` session
//! picker, the reply overlay (BR-017), and the command palette (task
//! 046) — each a plain struct plus its pure line composer. The whole
//! module is `App`-free: only the journal, the history, the
//! persistence and the palette models cross in. The truncation helpers
//! shared by more than one surface live here.

mod history;
mod info;
mod palette;
mod resume;
mod undo;

pub(crate) use history::*;
pub(crate) use info::*;
pub(crate) use palette::*;
pub(crate) use resume::*;
pub(crate) use undo::*;

/// Truncate `text` to `width` characters (overlay lines do not wrap).
pub(crate) fn truncate_line(text: &str, width: usize) -> String {
    text.chars().take(width).collect()
}

/// Truncate to `width` chars keeping the *tail*, prefixed with an ellipsis.
///
/// Used for the undo warning's file lines: a long path (the macOS temp dirs
/// are routinely over 100 columns) must not push the file name and the reason
/// off the end, so the head is what gets cut.
pub(crate) fn truncate_keep_tail(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let len = text.chars().count();
    if len <= width {
        return text.to_owned();
    }
    let keep = width.saturating_sub(1);
    let mut out = String::with_capacity(width);
    out.push('…');
    out.extend(text.chars().skip(len - keep));
    out
}
