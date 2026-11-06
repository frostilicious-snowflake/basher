//! The top HUD row: version badge · live RAM · live clock (right-aligned).

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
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
/// there is no conversation (no ring is shown). `ai_active` shows the dim
/// red `(AI active)` badge while an agent turn runs or AI mode is on
/// (DC-021) — the same style family as the AI-mode editor row prefix.
#[must_use]
pub fn line(read_only: bool, ai_active: bool, context: Option<(usize, usize)>) -> Line<'static> {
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
    if ai_active {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            "(AI active)",
            Style::default()
                .fg(theme::ANSI[1])
                .bg(theme::BG)
                .add_modifier(Modifier::DIM),
        ));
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
pub fn draw(
    f: &mut ratatui::Frame,
    area: Rect,
    read_only: bool,
    ai_active: bool,
    context: Option<(usize, usize)>,
) {
    if area.height == 0 {
        return;
    }
    // Paint the whole row with the HUD background first: the spans only
    // cover the cells they use, and the rest of the row would keep the
    // buffer's default black, making the bar look two-tone.
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::BG));
    let bar = Paragraph::new(line(read_only, ai_active, context))
        .alignment(ratatui::layout::Alignment::Right);
    f.render_widget(bar, area);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_ai_badge(line: &Line) -> bool {
        line.iter()
            .any(|span| span.content.as_ref() == "(AI active)")
    }

    #[test]
    fn the_ai_active_badge_is_shown_only_when_active() {
        assert!(!has_ai_badge(&line(false, false, None)));
        assert!(has_ai_badge(&line(false, true, None)));
    }

    #[test]
    fn the_ai_active_badge_is_dim_red_like_the_editor_prefix() {
        let line = line(false, true, None);
        let span = line
            .iter()
            .find(|span| span.content.as_ref() == "(AI active)")
            .expect("badge present");
        assert_eq!(span.style.fg, Some(theme::ANSI[1]));
        assert!(span.style.add_modifier.contains(Modifier::DIM));
    }

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn draw_row_to_buffer(width: u16) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| {
                draw(f, Rect::new(0, 0, width, 1), false, false, None);
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    #[test]
    fn draw_paints_the_entire_row_with_the_hud_background() {
        let buffer = draw_row_to_buffer(80);
        for x in 0..80u16 {
            let cell = buffer.cell((x, 0)).expect("cell in bounds");
            assert_eq!(cell.bg, theme::BG, "cell {x} must share the HUD background");
        }
    }

    #[test]
    fn draw_paints_the_full_row_even_with_a_badge_and_ring() {
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| {
                draw(
                    f,
                    Rect::new(0, 0, 100, 1),
                    true,
                    true,
                    Some((120_000, 200_000)),
                );
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        for x in 0..100u16 {
            let cell = buffer.cell((x, 0)).expect("cell in bounds");
            assert_eq!(cell.bg, theme::BG, "cell {x} must share the HUD background");
        }
    }
}
