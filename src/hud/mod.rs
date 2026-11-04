//! The top HUD row: version badge · live RAM · live clock (right-aligned).

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::theme;

pub mod badges;
pub mod clock;
pub mod ram;

/// Accent color for the HUD (the theme's cyan so the ramp stays coherent).
const ACCENT: Color = theme::ANSI[6];

/// Compose the HUD text (badge, RAM, clock, read-only badge) as a line of
/// spans. The read-only badge is red so it stands out from the accent ramp.
#[must_use]
pub fn line(read_only: bool) -> Line<'static> {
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
pub fn draw(f: &mut ratatui::Frame, area: Rect, read_only: bool) {
    if area.height == 0 {
        return;
    }
    let bar = Paragraph::new(line(read_only)).alignment(ratatui::layout::Alignment::Right);
    f.render_widget(bar, area);
}
