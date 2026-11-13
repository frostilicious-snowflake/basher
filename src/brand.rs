//! The Basher wordmark: one legible logo shared by the splash and the wizard's
//! Welcome screen (card 040).
//!
//! Three arts, in fallback order: the primary Unicode block art (ANSI Shadow),
//! a pure-ASCII art for terminals that cannot render the block glyphs, and a
//! compact ASCII art for narrow terminals. [`wordmark_for`] picks the widest
//! one that fits; the callers fall back to a plain bold `basher` when even the
//! compact art does not.
//!
//! The arts are copied verbatim from their FIGlet fonts **and pinned by tests**
//! (the primary art's `B` glyph specifically): the first version of this card
//! transcribed `B` with `R`'s lower half and the word read `RASHER`.

/// The primary wordmark: `BASHER` in ANSI Shadow, 48 columns × 6 rows.
///
/// Unicode block/box-drawing glyphs; requires a UTF-8 terminal (the fallback is
/// [`ASCII_WORDMARK`]).
pub static WORDMARK: [&str; 6] = [
    "██████╗  █████╗ ███████╗██╗  ██╗███████╗██████╗ ",
    "██╔══██╗██╔══██╗██╔════╝██║  ██║██╔════╝██╔══██╗",
    "██████╔╝███████║███████╗███████║█████╗  ██████╔╝",
    "██╔══██╗██╔══██║╚════██║██╔══██║██╔══╝  ██╔══██║",
    "██████╔╝██║  ██║███████║██║  ██║███████╗██║  ██║",
    "╚═════╝ ╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝╚══════╝╚═╝  ╚═╝",
];

/// The pure-ASCII wordmark: `BASHER` in banner3, 57 columns × 7 rows. Used when
/// the block glyphs cannot be trusted, and as the wide ASCII fallback.
pub static ASCII_WORDMARK: [&str; 7] = [
    "########     ###     ######  ##     ## ######## ######## ",
    "##     ##   ## ##   ##    ## ##     ## ##       ##     ##",
    "##     ##  ##   ##  ##       ##     ## ##       ##     ##",
    "########  ##     ##  ######  ######### ######   ######## ",
    "##     ## #########       ## ##     ## ##       ##   ##  ",
    "##     ## ##     ## ##    ## ##     ## ##       ##    ## ",
    "########  ##     ##  ######  ##     ## ######## ##     ##",
];

/// The compact wordmark: `basher` in big, 33 columns × 6 rows. The narrowest
/// fallback before plain text.
pub static COMPACT_WORDMARK: [&str; 6] = [
    " _               _               ",
    "| |             | |              ",
    "| |__   __ _ ___| |__   ___ _ __ ",
    "| '_ \\ / _` / __| '_ \\ / _ \\ '__|",
    "| |_) | (_| \\__ \\ | | |  __/ |   ",
    "|_.__/ \\__,_|___/_| |_|\\___|_|   ",
];

/// Columns of margin the art needs on each side of the terminal.
pub const WORDMARK_MARGIN: u16 = 4;

/// The screen row where the terminal grid starts: the topbar row plus the
/// DC-046 gap row. The splash's settle ends here so the moved wordmark lands
/// exactly where the app draws the startup banner (a `grid_rect` test pins
/// them together).
pub const CHROME_TOP_ROWS: u16 = 2;

/// The width of an art in columns (its first row is authoritative).
#[must_use]
pub fn art_width(art: &[&str]) -> u16 {
    art.first().map_or(0, |row| row.chars().count() as u16)
}

/// The widest wordmark that fits `width` columns.
///
/// `unicode` is whether the terminal can render the block glyphs (see
/// [`unicode_ok`]). Prefers the primary art, then the ASCII art (only when the
/// block glyphs are unsafe), then the compact art. `None` means "draw plain
/// bold `basher` instead".
#[must_use]
pub fn wordmark_for(width: u16, unicode: bool) -> Option<&'static [&'static str]> {
    let fits =
        |art: &'static [&'static str]| width >= art_width(art).saturating_add(WORDMARK_MARGIN);
    if unicode && fits(&WORDMARK) {
        return Some(&WORDMARK);
    }
    if !unicode && fits(&ASCII_WORDMARK) {
        return Some(&ASCII_WORDMARK);
    }
    if fits(&COMPACT_WORDMARK) {
        return Some(&COMPACT_WORDMARK);
    }
    None
}

/// Whether the terminal/locale can render the Unicode block art: a UTF-8 locale
/// and not a dumb/vt100 terminal.
#[must_use]
pub fn unicode_ok() -> bool {
    let locale = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LC_CTYPE"))
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default()
        .to_ascii_uppercase();
    let utf8 = locale.contains("UTF-8") || locale.contains("UTF8");
    let term = std::env::var("TERM").unwrap_or_default();
    utf8 && term != "dumb" && !term.starts_with("vt1") && !term.starts_with("vt2")
}

/// Whether colour is allowed: the `NO_COLOR` convention (set and non-empty
/// disables colour).
#[must_use]
pub fn color_ok() -> bool {
    !std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Encode an art as the startup banner ("MOTD"): each row on its own line,
/// left-aligned at column 0, with a diagonal gradient per non-space cell when
/// `color` is on. Ends with a reset and a carriage-return/newline, so the
/// shell's first prompt lands on the next row and the banner scrolls away with
/// output.
#[must_use]
pub fn banner_bytes(art: &[&str], stops: [Rgb; 3], color: bool) -> Vec<u8> {
    let width = art_width(art);
    let height = art.len() as u16;
    let mut out = String::new();
    for (row_i, row) in art.iter().enumerate() {
        for (col_i, ch) in row.chars().enumerate() {
            if ch == ' ' {
                out.push(' ');
                continue;
            }
            if color {
                let rgb = lerp3(
                    stops[0],
                    stops[1],
                    stops[2],
                    diagonal(col_i as u16, row_i as u16, width, height),
                );
                out.push_str(&format!("\x1b[38;2;{};{};{}m{ch}", rgb.0, rgb.1, rgb.2));
            } else {
                out.push(ch);
            }
        }
        if color {
            out.push_str("\x1b[0m");
        }
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// An RGB triple.
pub type Rgb = (u8, u8, u8);

/// Linear interpolation between two RGB colors; `t` is clamped to `0..=1`.
#[must_use]
pub fn lerp(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |x: u8, y: u8| -> u8 { (f64::from(x) + (f64::from(y) - f64::from(x)) * t).round() as u8 };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// Interpolate through three stops (0 → 1 across the first two, 1 → 2 across
/// the second two).
#[must_use]
pub fn lerp3(a: Rgb, b: Rgb, c: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        lerp(a, b, t * 2.0)
    } else {
        lerp(b, c, (t - 0.5) * 2.0)
    }
}

/// The diagonal parameter of a cell in a `w`×`h` grid: `0` at the top-left,
/// `1` at the bottom-right. The wordmark's gradient runs along it.
#[must_use]
pub fn diagonal(x: u16, y: u16, w: u16, h: u16) -> f64 {
    let denom = f64::from(w) + f64::from(h);
    if denom <= 0.0 {
        return 0.0;
    }
    (f64::from(x) + f64::from(y)) / denom
}

/// A 4×4 Bayer threshold in `0.0..1.0` for ordered dithering (256-color
/// banding).
#[must_use]
pub fn bayer4(x: u16, y: u16) -> f64 {
    const MATRIX: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    (f64::from(MATRIX[(y % 4) as usize][(x % 4) as usize]) + 0.5) / 16.0
}

/// The nearest xterm-256 color index for an RGB triple.
#[must_use]
pub fn to_256(rgb: Rgb) -> u8 {
    let (r, g, b) = rgb;
    if r == g && g == b {
        if r < 8 {
            return 16;
        }
        if r > 248 {
            return 231;
        }
        return 232 + ((u16::from(r) - 8) * 24 / 247) as u8;
    }
    let level = |c: u8| -> u16 {
        if c < 48 {
            0
        } else if c < 115 {
            1
        } else {
            (u16::from(c) - 35) / 40
        }
    };
    (16 + 36 * level(r) + 6 * level(g) + level(b)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The correct ANSI Shadow `B` (8 columns per row). The card's first art
    /// used `R`'s lower half, which read as `RASHER` — this is the pin.
    const CORRECT_B: [&str; 6] = [
        "██████╗ ",
        "██╔══██╗",
        "██████╔╝",
        "██╔══██╗",
        "██████╔╝",
        "╚═════╝ ",
    ];

    /// The correct ANSI Shadow `R` (8 columns per row).
    const CORRECT_R: [&str; 6] = [
        "██████╗ ",
        "██╔══██╗",
        "██████╔╝",
        "██╔══██║",
        "██║  ██║",
        "╚═╝  ╚═╝",
    ];

    fn glyph(art: &[&str], columns: usize) -> Vec<String> {
        art.iter()
            .map(|row| row.chars().take(columns).collect::<String>())
            .collect()
    }

    fn glyph_at(art: &[&str], skip: usize, columns: usize) -> Vec<String> {
        art.iter()
            .map(|row| row.chars().skip(skip).take(columns).collect::<String>())
            .collect()
    }

    #[test]
    fn every_row_of_every_wordmark_is_the_same_width() {
        for (name, art) in [
            ("WORDMARK", &WORDMARK[..]),
            ("ASCII_WORDMARK", &ASCII_WORDMARK[..]),
            ("COMPACT_WORDMARK", &COMPACT_WORDMARK[..]),
        ] {
            let width = art_width(art);
            assert!(width > 0, "{name} is empty");
            for (i, row) in art.iter().enumerate() {
                assert_eq!(
                    row.chars().count() as u16,
                    width,
                    "{name} row {i} is ragged"
                );
            }
        }
    }

    #[test]
    fn the_primary_wordmark_starts_with_a_real_b_and_ends_with_a_real_r() {
        // The `B` must be the ANSI Shadow B (closed lower bowl), never R's
        // lower half — the "RASHER" regression.
        let b: Vec<String> = glyph(&WORDMARK, 8);
        assert_eq!(b, CORRECT_B, "the wordmark's B regressed to R");
        assert_ne!(
            b[4], CORRECT_R[4],
            "B and R must differ on the lower-bowl row"
        );
        assert_ne!(b[5], CORRECT_R[5], "B and R must differ on the closing row");
        // The last glyph is the real R (a leg, not a second bowl).
        let r: Vec<String> = glyph_at(&WORDMARK, 40, 8);
        assert_eq!(r, CORRECT_R, "the wordmark's R is wrong");
    }

    #[test]
    fn the_primary_wordmark_is_ascii_seven_bit_free() {
        // The Unicode art is intentionally block/box-drawing only.
        let allowed = |c: char| matches!(c, '█' | '╗' | '╔' | '╝' | '╚' | '═' | '║' | ' ');
        for row in &WORDMARK {
            assert!(row.chars().all(allowed), "unexpected glyph in {row:?}");
        }
    }

    #[test]
    fn the_ascii_fallbacks_are_pure_ascii() {
        for art in [&ASCII_WORDMARK[..], &COMPACT_WORDMARK[..]] {
            for row in art {
                assert!(row.is_ascii(), "non-ASCII glyph in {row:?}");
            }
        }
    }

    #[test]
    fn the_width_ladder_picks_the_widest_art_that_fits() {
        // A wide UTF-8 terminal gets the primary art.
        assert_eq!(wordmark_for(80, true), Some(&WORDMARK[..]));
        // A wide non-UTF-8 terminal gets the ASCII art.
        assert_eq!(wordmark_for(80, false), Some(&ASCII_WORDMARK[..]));
        // Unicode but too narrow for 48 ⇒ the compact art.
        assert_eq!(wordmark_for(44, true), Some(&COMPACT_WORDMARK[..]));
        // Non-UTF-8 and too narrow for 57 ⇒ the compact art.
        assert_eq!(wordmark_for(44, false), Some(&COMPACT_WORDMARK[..]));
        // Too narrow for even the compact art ⇒ plain text.
        assert_eq!(wordmark_for(30, true), None);
        assert_eq!(wordmark_for(30, false), None);
    }

    #[test]
    fn lerp_and_lerp3_cover_the_endpoints_and_middle() {
        assert_eq!(lerp((0, 0, 0), (255, 255, 255), 0.0), (0, 0, 0));
        assert_eq!(lerp((0, 0, 0), (255, 255, 255), 1.0), (255, 255, 255));
        assert_eq!(lerp((0, 0, 0), (255, 255, 255), 0.5), (128, 128, 128));
        assert_eq!(
            lerp3((0, 0, 0), (100, 100, 100), (200, 200, 200), 0.0),
            (0, 0, 0)
        );
        assert_eq!(
            lerp3((0, 0, 0), (100, 100, 100), (200, 200, 200), 1.0),
            (200, 200, 200)
        );
    }

    #[test]
    fn the_diagonal_runs_zero_to_one() {
        assert_eq!(diagonal(0, 0, 10, 10), 0.0);
        assert!((diagonal(10, 10, 10, 10) - 1.0).abs() < f64::EPSILON);
        assert!((diagonal(5, 5, 10, 10) - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn to_256_maps_known_colors() {
        // Pure black and white land on the cube ends.
        assert_eq!(to_256((0, 0, 0)), 16);
        assert_eq!(to_256((255, 255, 255)), 231);
        // A mid grey uses the greyscale ramp.
        assert!(to_256((128, 128, 128)) >= 232);
        // A saturated red is in the cube.
        assert_eq!(to_256((255, 0, 0)), 196);
    }
}
