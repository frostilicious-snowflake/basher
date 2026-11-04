//! Rendering: draw the alacritty `Term` cell grid into a ratatui area.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use ratatui::layout::Rect;
use ratatui::style::{Color as UiColor, Modifier, Style};

/// Build a standard xterm 256-color palette (indices 0..255).
fn xterm_palette() -> [UiColor; 256] {
    let mut palette = [UiColor::Black; 256];

    let named = [
        UiColor::Black,
        UiColor::Red,
        UiColor::Green,
        UiColor::Yellow,
        UiColor::Blue,
        UiColor::Magenta,
        UiColor::Cyan,
        UiColor::White,
        UiColor::Gray,
        UiColor::DarkGray,
        UiColor::Red,
        UiColor::Green,
        UiColor::Yellow,
        UiColor::Blue,
        UiColor::Magenta,
        UiColor::Cyan,
    ];
    for (i, c) in named.iter().enumerate() {
        palette[i] = *c;
    }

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
                palette[idx] = UiColor::Rgb(cr, cg, cb);
            }
        }
    }

    // Grayscale ramp.
    for i in 0..24 {
        let v = (8 + i * 10) as u8;
        palette[232 + i] = UiColor::Rgb(v, v, v);
    }

    palette
}

static PALETTE: std::sync::OnceLock<[UiColor; 256]> = std::sync::OnceLock::new();

fn palette() -> &'static [UiColor; 256] {
    PALETTE.get_or_init(xterm_palette)
}

/// Convert an alacritty `Color` to a ratatui `Color`.
fn to_ui_color(color: &Color) -> UiColor {
    match color {
        Color::Spec(Rgb { r, g, b }) => UiColor::Rgb(*r, *g, *b),
        Color::Indexed(index) => palette()[*index as usize],
        Color::Named(NamedColor::Black) => UiColor::Black,
        Color::Named(NamedColor::Red) => UiColor::Red,
        Color::Named(NamedColor::Green) => UiColor::Green,
        Color::Named(NamedColor::Yellow) => UiColor::Yellow,
        Color::Named(NamedColor::Blue) => UiColor::Blue,
        Color::Named(NamedColor::Magenta) => UiColor::Magenta,
        Color::Named(NamedColor::Cyan) => UiColor::Cyan,
        Color::Named(NamedColor::White) => UiColor::White,
        // Foreground/background/default colors map to the terminal's base colors.
        Color::Named(_) => UiColor::White,
    }
}

/// Convert a cell's flags into a ratatui `Style` (modifier + resolved colors).
fn cell_style(cell: &Cell) -> (UiColor, UiColor, Style) {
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
pub fn draw(f: &mut ratatui::Frame, term: &Term<VoidListener>, area: Rect) {
    let buf = f.buffer_mut();
    let display_offset = term.grid().display_offset();

    for indexed in term.renderable_content().display_iter {
        let point = indexed.point;
        let cell = indexed.cell;

        // Skip wide-char spacer cells: the wide glyph is drawn in the preceding
        // cell and this one is just a placeholder.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }

        // Convert the grid point to a viewport-relative point.
        let Some(viewport) =
            alacritty_terminal::term::point_to_viewport(display_offset, point)
        else {
            continue;
        };

        if viewport.line >= area.height as usize || viewport.column.0 >= area.width as usize {
            continue;
        }

        let (fg, bg, style) = cell_style(cell);
        let x = area.x + viewport.column.0 as u16;
        let y = area.y + viewport.line as u16;

        buf[(x, y)]
            .set_char(cell.c)
            .set_fg(fg)
            .set_bg(bg)
            .set_style(style);
    }
}
