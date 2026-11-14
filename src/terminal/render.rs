//! Rendering: draw the alacritty `Term` cell grid into a ratatui area.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::theme;

/// Build Basher's 256-color palette (indices 0..255): the themed 16-color ANSI
/// ramp, then the standard xterm color cube and grayscale ramp. Indices 16..231
/// and 232..255 are actual colors emitted by programs and must match xterm.
fn xterm_palette() -> [ratatui::style::Color; 256] {
    let mut palette = [ratatui::style::Color::Black; 256];
    palette[..16].copy_from_slice(&theme::ansi_ramp());

    // Color cube: 6x6x6.
    let steps: [u8; 6] = [0, 95, 135, 175, 215, 255];
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                #[allow(clippy::cast_possible_truncation)]
                let idx = 16 + (r * 36 + g * 6 + b) as usize;
                let cr = steps[r as usize];
                let cg = steps[g as usize];
                let cb = steps[b as usize];
                palette[idx] = ratatui::style::Color::Rgb(cr, cg, cb);
            }
        }
    }

    // Grayscale ramp.
    for i in 0..24 {
        let v = (8 + i * 10) as u8;
        palette[232 + i] = ratatui::style::Color::Rgb(v, v, v);
    }

    palette
}

static PALETTE: std::sync::OnceLock<[ratatui::style::Color; 256]> = std::sync::OnceLock::new();

fn palette() -> &'static [ratatui::style::Color; 256] {
    PALETTE.get_or_init(xterm_palette)
}

/// Classically-ordered named colors (xterm indices 0..15), used by tests to
/// prove the whole 16-color ramp is themed.
#[cfg(test)]
pub(super) fn index_to_named(index: u8) -> NamedColor {
    const NAMED: [NamedColor; 16] = [
        NamedColor::Black,
        NamedColor::Red,
        NamedColor::Green,
        NamedColor::Yellow,
        NamedColor::Blue,
        NamedColor::Magenta,
        NamedColor::Cyan,
        NamedColor::White,
        NamedColor::BrightBlack,
        NamedColor::BrightRed,
        NamedColor::BrightGreen,
        NamedColor::BrightYellow,
        NamedColor::BrightBlue,
        NamedColor::BrightMagenta,
        NamedColor::BrightCyan,
        NamedColor::BrightWhite,
    ];
    NAMED[index.clamp(0, 15) as usize]
}

/// Convert an alacritty `Color` to a ratatui `Color`.
///
/// The terminal's *default* foreground/background are named colors in the xterm
/// model and must be mapped to the theme's colors — never to plain white. The
/// previous mapping (`Color::Named(_) => White`) painted white text onto white
/// background, leaving the interface illegible.
fn to_ui_color(color: &Color) -> ratatui::style::Color {
    match color {
        Color::Spec(Rgb { r, g, b }) => ratatui::style::Color::Rgb(*r, *g, *b),
        Color::Indexed(index) => palette()[*index as usize],
        Color::Named(NamedColor::Foreground) => theme::fg(),
        Color::Named(NamedColor::DimForeground) => theme::ansi(8),
        Color::Named(NamedColor::BrightForeground) => theme::ansi(15),
        Color::Named(NamedColor::Background) => theme::bg(),
        Color::Named(NamedColor::Cursor) => theme::fg(),
        Color::Named(NamedColor::Black | NamedColor::DimBlack) => theme::ansi(0),
        Color::Named(NamedColor::Red | NamedColor::DimRed) => theme::ansi(1),
        Color::Named(NamedColor::Green | NamedColor::DimGreen) => theme::ansi(2),
        Color::Named(NamedColor::Yellow | NamedColor::DimYellow) => theme::ansi(3),
        Color::Named(NamedColor::Blue | NamedColor::DimBlue) => theme::ansi(4),
        Color::Named(NamedColor::Magenta | NamedColor::DimMagenta) => theme::ansi(5),
        Color::Named(NamedColor::Cyan | NamedColor::DimCyan) => theme::ansi(6),
        Color::Named(NamedColor::White | NamedColor::DimWhite) => theme::ansi(7),
        Color::Named(NamedColor::BrightBlack) => theme::ansi(8),
        Color::Named(NamedColor::BrightRed) => theme::ansi(9),
        Color::Named(NamedColor::BrightGreen) => theme::ansi(10),
        Color::Named(NamedColor::BrightYellow) => theme::ansi(11),
        Color::Named(NamedColor::BrightBlue) => theme::ansi(12),
        Color::Named(NamedColor::BrightMagenta) => theme::ansi(13),
        Color::Named(NamedColor::BrightCyan) => theme::ansi(14),
        Color::Named(NamedColor::BrightWhite) => theme::ansi(15),
    }
}

/// Convert a cell's flags into a ratatui `Style` (modifier + resolved colors).
fn cell_style(cell: &Cell) -> (ratatui::style::Color, ratatui::style::Color, Style) {
    let mut fg = to_ui_color(&cell.fg);
    let mut bg = to_ui_color(&cell.bg);

    let mut modifier = Modifier::empty();
    if cell.flags.contains(Flags::BOLD) {
        modifier.insert(Modifier::BOLD);
    }
    if cell.flags.contains(Flags::ITALIC) {
        modifier.insert(Modifier::ITALIC);
    }
    if cell.flags.contains(Flags::UNDERLINE)
        || cell.flags.contains(Flags::DOUBLE_UNDERLINE)
        || cell.flags.contains(Flags::UNDERCURL)
    {
        modifier.insert(Modifier::UNDERLINED);
    }
    if cell.flags.contains(Flags::STRIKEOUT) {
        modifier.insert(Modifier::CROSSED_OUT);
    }
    if cell.flags.contains(Flags::DIM) {
        modifier.insert(Modifier::DIM);
    }
    if cell.flags.contains(Flags::HIDDEN) {
        fg = bg; // Hidden text: render as the background color.
    }

    if cell.flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }

    (fg, bg, Style::new().add_modifier(modifier))
}

/// Draw the visible terminal grid into the buffer at `area`.
///
/// This writes cells directly (rather than a widget) for minimal per-frame cost.
/// The grid is always rendered into the *buffer's* bounds: cells outside
/// `area` are skipped (a grid/state desync must never panic the main
/// thread — task 010).
pub fn draw(buf: &mut ratatui::buffer::Buffer, term: &Term<VoidListener>, area: Rect) {
    // One content snapshot per frame (task 088, DC-075): the display iterator
    // and the selection range come from the same borrow, and the range is
    // what the terminal itself computed (`Selection::to_range`), so the
    // highlight can never disagree with the copied text.
    let content = term.renderable_content();
    let display_offset = content.display_offset;
    let selection = content.selection;
    let cursor_shape = content.cursor.shape;
    // `contains_cell`'s second argument is the *cursor's* point, not the
    // cell's: the library uses it to leave a block cursor at a selection
    // boundary un-inverted (the cursor is drawn inverted anyway, so inverting
    // it again would cancel the highlight out).
    let cursor_point = content.cursor.point;

    for indexed in content.display_iter {
        let point = indexed.point;
        let cell = indexed.cell;

        // Skip wide-char spacer cells: the wide glyph is drawn in the preceding
        // cell and this one is just a placeholder.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }

        // Convert the grid point to a viewport-relative point.
        let Some(viewport) = alacritty_terminal::term::point_to_viewport(display_offset, point)
        else {
            continue;
        };

        if viewport.line >= area.height as usize || viewport.column.0 >= area.width as usize {
            continue;
        }

        let (fg, bg, mut style) = cell_style(cell);
        // Selected cells invert, the convention every terminal uses (and it
        // composes with whatever colors the app painted).
        if selection.is_some_and(|range| range.contains_cell(&indexed, cursor_point, cursor_shape))
        {
            style = style.add_modifier(Modifier::REVERSED);
        }
        let x = area.x + viewport.column.0 as u16;
        let y = area.y + viewport.line as u16;

        buf[(x, y)]
            .set_char(cell.c)
            .set_fg(fg)
            .set_bg(bg)
            .set_style(style);
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::vte::ansi::NamedColor;

    use super::*;

    /// Regression: default-background cells must paint dark, not white.
    /// (The old mapping rendered the whole interface white-on-white.)
    #[test]
    fn default_background_is_dark() {
        let bg = to_ui_color(&Color::Named(NamedColor::Background));
        assert_eq!(bg, theme::bg());
    }

    /// Regression: default-foreground text must be the theme's light color.
    #[test]
    fn default_foreground_is_theme_fg() {
        let fg = to_ui_color(&Color::Named(NamedColor::Foreground));
        assert_eq!(fg, theme::fg());
    }

    /// Every named color must map to the themed ANSI ramp, not a fixed value.
    #[test]
    fn named_colors_are_themed() {
        for index in 0..16u8 {
            let expected = theme::ansi(index as usize);
            let named = super::index_to_named(index);
            assert_eq!(to_ui_color(&Color::Named(named)), expected);
        }
    }

    /// Plain text and background must differ (legibility).
    #[test]
    fn fg_and_bg_differ() {
        assert_ne!(theme::fg(), theme::bg());
    }

    /// Task 088 (DC-075): a selection is drawn by inverting exactly the cells
    /// the terminal says are selected — no cell outside it is touched, and the
    /// text of the row is unchanged.
    #[test]
    fn the_selection_is_highlighted_and_nothing_else_is() {
        use crate::terminal::state::TerminalState;

        let mut state = TerminalState::new(4, 20);
        state.feed(b"hello world");
        state.start_selection(0, 0);
        state.extend_selection(0, 4);
        let area = Rect::new(0, 0, 20, 4);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        draw(&mut buf, state.term(), area);

        let highlighted = |x: u16| buf[(x, 0)].modifier.contains(Modifier::REVERSED);
        for x in 0..5 {
            assert!(highlighted(x), "column {x} is inside the selection");
        }
        for x in 5..11 {
            assert!(!highlighted(x), "column {x} is outside the selection");
        }
        let row: String = (0..11)
            .map(|x| buf[(x, 0)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert_eq!(row, "hello world");
    }

    /// Task 010 regression: a grid larger than the draw area (a resize that
    /// changed the buffer before the state machine caught up) must render
    /// into the buffer without panicking — the out-of-area rows are skipped.
    #[test]
    fn draw_skips_rows_outside_a_small_area() {
        use crate::terminal::state::TerminalState;

        // A 20-row grid (the pre-resize state) rendered into a 9-row area
        // (the post-resize buffer) with content on every row.
        let mut state = TerminalState::new(20, 60);
        for row in 0..20 {
            state.feed(format!("row {row:02}\r\n").as_bytes());
        }
        let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 60, 10));
        let area = Rect::new(0, 1, 60, 9);
        draw(&mut buf, state.term(), area);
        // The 21st line's \r\n scrolled the grid by one: the viewport top
        // is "row 01"; everything above the area was skipped (no panic).
        let top_row: String = (0..60)
            .map(|x| buf[(x, area.y)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert!(top_row.contains("row 01"), "tail row missing: {top_row:?}");
    }

    /// End-to-end: feed a real 80x24 MOTD byte stream (as observed from bash on
    /// this machine) and assert the full text — including the final prompt — is
    /// present in the rendered grid.
    #[test]
    fn motd_and_prompt_survive_the_grid() {
        use crate::terminal::state::TerminalState;

        let (cols, rows) = (80usize, 23usize);
        let mut state = TerminalState::new(rows, cols);

        let raw: String = concat!(
            "Debian LXC Container\r\n",
            "    \u{1f310}   Provided by: community-scripts ORG | GitHub: https://github.com/community-scripts/ProxmoxVE\r\n",
            "    \u{1f5a5}\u{fe0f}  ESC[mESC[33m OS: ESC[1;92mDebian GNU/Linux - Version: 13ESC[m\r\n",
            "    \u{1f3e0}  ESC[mESC[33m Hostname: ESC[1;92mdebianESC[m\r\n",
            "    \u{1f4a1}  ESC[mESC[33m IP Address: ESC[1;92m192.0.2.56ESC[m\r\n",
            "\r\n",
            "SYSTEM SUMMARY\r\n",
            "  ESC[0;36mCPU Load:ESC[0m  5.65 (1m), 5.38 (5m), 4.86 (15m)\r\n",
            "  ESC[0;36mRAM Usage:ESC[0m ESC[0;32m2.2Gi / 11Gi (19%)ESC[0m\r\n",
            "  ESC[0;36mRoot Disk:ESC[0m ESC[1;33m20G / 24G (81% filled)ESC[0m\r\n",
            "\r\n",
        )
        .replace("ESC", "\x1b");

        state.feed(raw.as_bytes());

        let prompt = concat!(
            "\x1b[?2004h",
            "\x1b]0;user@host: ~\x07",
            "\x1b[01;32muser@host\x1b[00m:\x1b[01;34m~ $\x1b[00m ",
        );
        state.feed(prompt.as_bytes());

        // Dump the rendered cell grid (escaped) so the failure printout shows
        // exactly what the grid holds.
        let term = state.term();
        let mut grid: Vec<Vec<char>> = vec![vec![' '; cols]; rows];
        let offset = term.grid().display_offset();
        for indexed in term.renderable_content().display_iter {
            let Some(viewport) = alacritty_terminal::term::point_to_viewport(offset, indexed.point)
            else {
                continue;
            };
            if viewport.line < rows {
                grid[viewport.line][viewport.column.0] = indexed.cell.c;
            }
        }
        let rendered: String = grid
            .iter()
            .map(|row| row.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let all = rendered.replace('\r', "");
        assert!(
            all.contains("user@host:"),
            "prompt missing from grid!\n{rendered}"
        );
        assert!(
            all.contains("SYSTEM SUMMARY"),
            "summary missing from grid!\n{rendered}"
        );
        assert!(
            all.contains("Debian LXC Container"),
            "banner missing from grid!\n{rendered}"
        );
    }
}
