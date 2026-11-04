//! The top HUD row: version badge · live RAM · live clock (right-aligned).

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::theme;

pub mod badges;
pub mod clock;
pub mod ram;

/// Accent color for the HUD (the theme's cyan so the ramp stays coherent).
const ACCENT: Color = theme::ANSI[6];

/// Compose the HUD text (badge, RAM, clock) as a single line of spans.
#[must_use]
pub fn line() -> Line<'static> {
    let text = format!(
        "{}  {}  {}",
        badges::version_badge(),
        ram::badge(),
        clock::now_hms()
    );
    Line::from(ratatui::text::Span::styled(
        text,
        Style::default().fg(ACCENT).bg(theme::BG).bold(),
    ))
}

/// Draw the HUD into the top row of `area` (right-aligned).
pub fn draw(f: &mut ratatui::Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let bar = Paragraph::new(line()).alignment(ratatui::layout::Alignment::Right);
    f.render_widget(bar, area);
}
