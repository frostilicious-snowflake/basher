//! The top HUD row: version badge · live RAM · live clock (right-aligned).

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme;

pub mod badges;
pub mod clock;
pub mod ram;
pub mod ring;

/// Accent color for the HUD (the theme's cyan so the ramp stays coherent).
const ACCENT: Color = theme::ANSI[6];

/// Compose the HUD text (badge, RAM, clock, context ring, read-only badge)
/// as a line of spans. The read-only badge is red so it stands out from the
/// accent ramp; the context ring is colored by its own thresholds.
///
/// `context` is the current conversation's `(used, total)` token counts
/// (the last assembled view against the model's context size); `None` when
/// there is no conversation (no ring is shown).
#[must_use]
pub fn line(read_only: bool, context: Option<(usize, usize)>) -> Line<'static> {
    let text = format!(
        "{}  {}  {}",
        badges::version_badge(),
        ram::badge(),
        clock::now_hms()
    );
    let mut spans = vec![Span::styled(
        text,
        Style::default().fg(ACCENT).bg(theme::BG).bold(),
    )];
    if let Some((used, total)) = context {
        spans.push(Span::raw("  "));
        spans.push(ring::span(used, total));
    }
    if let Some(ro) = badges::read_only_badge(read_only) {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            ro,
            Style::default().fg(theme::ANSI[1]).bg(theme::BG).bold(),
        ));
    }
    Line::from(spans)
}

/// Draw the HUD into the top row of `area` (right-aligned).
///
/// `context` is the current conversation's `(used, total)` token counts for
/// the context ring; `None` when there is no conversation.
pub fn draw(f: &mut ratatui::Frame, area: Rect, read_only: bool, context: Option<(usize, usize)>) {
    if area.height == 0 {
        return;
    }
    let bar = Paragraph::new(line(read_only, context)).alignment(ratatui::layout::Alignment::Right);
    f.render_widget(bar, area);
}
