//! Basher's themes (task 048).
//!
//! Until now the palette was three compile-time constants — the owner's
//! `ui.theme` setting was written to the config and never read. Now there are
//! four palettes (two dark, one warm dark, one light), selected by name at
//! startup and whenever the config is saved, behind accessors the render paths
//! already ask for:
//!
//! ```
//! theme::set_by_name(&config.ui.theme);
//! let background = theme::bg();
//! let red = theme::ansi(1);
//! ```
//!
//! The active palette lives in an atomic index: `bg()`/`fg()`/`ansi()` are a
//! relaxed load and an array index, so they are safe to call per cell in the
//! terminal renderer. A theme change takes effect on the next frame — the
//! terminal grid, the HUD, the strip, the wizard and every overlay read the
//! same accessors.

use ratatui::style::Color as UiColor;

/// One palette: a background, a foreground, and the 16-color ANSI ramp the
/// terminal grid and the HUD use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// The name written in `ui.theme`.
    pub name: &'static str,
    /// A one-line description for the picker.
    pub description: &'static str,
    /// Base background for every Basher surface — the terminal grid included.
    pub bg: UiColor,
    /// The top and bottom bars' background: a *subtle* step away from [`Self::bg`]
    /// (lighter on a dark theme, darker on a light one), so the bars read as
    /// Basher's chrome rather than as terminal content (task 053).
    pub bar_bg: UiColor,
    /// Default text color.
    pub fg: UiColor,
    /// The alarm/attention color: red, but hand-tuned per palette so it keeps
    /// a strong contrast against this theme's [`Self::bg`] (the live `▌ you:`
    /// lane rides on it, and a red that vanishes into a dark background is
    /// worse than no color at all). Never use the raw [`ansi`] red for a
    /// line that *must* be seen.
    pub alert: UiColor,
    /// The advisory/warning color: amber, hand-tuned per palette so it keeps
    /// a strong contrast against [`Self::bar_bg`] too (a notice rides the
    /// bottom strip). Softer than [`Self::alert`], which stays for failures.
    pub warn: UiColor,
    /// The 16-color ANSI ramp (0..7 normal, 8..15 bright).
    pub ansi: [UiColor; 16],
}

/// Tokyo Night-inspired dark (the original palette, and the default).
const TOKYO_NIGHT: Theme = Theme {
    name: "tokyo-night",
    description: "cool blue-grey dark",
    bg: UiColor::Rgb(26, 27, 38),
    bar_bg: UiColor::Rgb(36, 38, 54),
    fg: UiColor::Rgb(192, 202, 245),
    alert: UiColor::Rgb(255, 117, 127),
    warn: UiColor::Rgb(255, 203, 107),
    ansi: [
        UiColor::Rgb(50, 52, 74),
        UiColor::Rgb(255, 117, 127),
        UiColor::Rgb(195, 232, 141),
        UiColor::Rgb(255, 203, 107),
        UiColor::Rgb(130, 170, 255),
        UiColor::Rgb(199, 146, 234),
        UiColor::Rgb(134, 211, 206),
        UiColor::Rgb(192, 202, 245),
        UiColor::Rgb(97, 102, 164),
        UiColor::Rgb(255, 117, 127),
        UiColor::Rgb(195, 232, 141),
        UiColor::Rgb(255, 203, 107),
        UiColor::Rgb(130, 170, 255),
        UiColor::Rgb(199, 146, 234),
        UiColor::Rgb(134, 211, 206),
        UiColor::Rgb(232, 236, 249),
    ],
};

/// Gruvbox Dark: warm, low-contrast, easy on the eyes in a dark room.
const GRUVBOX_DARK: Theme = Theme {
    name: "gruvbox-dark",
    description: "warm amber dark",
    bg: UiColor::Rgb(40, 40, 40),
    bar_bg: UiColor::Rgb(52, 50, 45),
    fg: UiColor::Rgb(235, 219, 178),
    alert: UiColor::Rgb(255, 110, 92),
    warn: UiColor::Rgb(250, 189, 47),
    ansi: [
        UiColor::Rgb(60, 56, 54),
        UiColor::Rgb(204, 36, 29),
        UiColor::Rgb(152, 151, 26),
        UiColor::Rgb(215, 153, 33),
        UiColor::Rgb(69, 133, 136),
        UiColor::Rgb(177, 98, 134),
        UiColor::Rgb(104, 157, 106),
        UiColor::Rgb(168, 153, 132),
        UiColor::Rgb(146, 131, 116),
        UiColor::Rgb(251, 73, 52),
        UiColor::Rgb(184, 187, 38),
        UiColor::Rgb(250, 189, 47),
        UiColor::Rgb(131, 165, 152),
        UiColor::Rgb(211, 134, 155),
        UiColor::Rgb(142, 192, 124),
        UiColor::Rgb(235, 219, 178),
    ],
};

/// Nord: cool, desaturated, blue-leaning.
const NORD: Theme = Theme {
    name: "nord",
    description: "cool desaturated dark",
    bg: UiColor::Rgb(46, 52, 64),
    bar_bg: UiColor::Rgb(59, 66, 82),
    fg: UiColor::Rgb(216, 222, 233),
    alert: UiColor::Rgb(233, 140, 148),
    warn: UiColor::Rgb(235, 203, 139),
    ansi: [
        UiColor::Rgb(59, 66, 82),
        UiColor::Rgb(191, 97, 106),
        UiColor::Rgb(163, 190, 140),
        UiColor::Rgb(235, 203, 139),
        UiColor::Rgb(129, 161, 193),
        UiColor::Rgb(180, 142, 173),
        UiColor::Rgb(136, 192, 208),
        UiColor::Rgb(216, 222, 233),
        UiColor::Rgb(76, 86, 106),
        UiColor::Rgb(191, 97, 106),
        UiColor::Rgb(163, 190, 140),
        UiColor::Rgb(235, 203, 139),
        UiColor::Rgb(129, 161, 193),
        UiColor::Rgb(180, 142, 173),
        UiColor::Rgb(143, 188, 187),
        UiColor::Rgb(236, 239, 244),
    ],
};

/// Solarized Light: the light theme — a light background with a dark
/// foreground, for daylight rooms and projectors.
const SOLARIZED_LIGHT: Theme = Theme {
    name: "solarized-light",
    description: "light background",
    bg: UiColor::Rgb(253, 246, 227),
    bar_bg: UiColor::Rgb(238, 232, 213),
    fg: UiColor::Rgb(88, 110, 117),
    alert: UiColor::Rgb(203, 32, 30),
    warn: UiColor::Rgb(143, 91, 0),
    ansi: [
        UiColor::Rgb(238, 232, 213),
        UiColor::Rgb(220, 50, 47),
        UiColor::Rgb(133, 153, 0),
        UiColor::Rgb(181, 137, 0),
        UiColor::Rgb(38, 139, 210),
        UiColor::Rgb(211, 54, 130),
        UiColor::Rgb(42, 161, 152),
        UiColor::Rgb(88, 110, 117),
        UiColor::Rgb(147, 161, 161),
        UiColor::Rgb(220, 50, 47),
        UiColor::Rgb(133, 153, 0),
        UiColor::Rgb(181, 137, 0),
        UiColor::Rgb(38, 139, 210),
        UiColor::Rgb(211, 54, 130),
        UiColor::Rgb(42, 161, 152),
        UiColor::Rgb(7, 54, 66),
    ],
};

/// Every theme, in picker order (the first is the default).
pub const THEMES: [Theme; 4] = [TOKYO_NIGHT, GRUVBOX_DARK, NORD, SOLARIZED_LIGHT];

/// The index of the active palette in [`THEMES`].
static ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The index of a theme by name, accepting the historical `dark`/`light`
/// aliases (configs written before the themes existed) and any unknown name
/// (which falls back to the default rather than failing).
#[must_use]
pub fn index_of(name: &str) -> usize {
    let wanted = name.trim().to_ascii_lowercase();
    if let Some(index) = THEMES.iter().position(|theme| theme.name == wanted) {
        return index;
    }
    match wanted.as_str() {
        // The old placeholder names, mapped to a sensible palette.
        "dark" | "" => 0,
        "light" => 3,
        // Anything else: the default.
        _ => 0,
    }
}

/// Select the active palette by name (unknown names fall back to the
/// default). Cheap: an atomic store.
pub fn set_by_name(name: &str) {
    ACTIVE.store(index_of(name), std::sync::atomic::Ordering::Relaxed);
}

/// The active palette.
#[must_use]
pub fn current() -> &'static Theme {
    let index = ACTIVE.load(std::sync::atomic::Ordering::Relaxed);
    THEMES.get(index).unwrap_or(&THEMES[0])
}

/// The active palette's index in [`THEMES`].
#[must_use]
pub fn active_index() -> usize {
    ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Base background for all Basher surfaces.
#[must_use]
pub fn bg() -> UiColor {
    current().bg
}

/// The top/bottom bars' background (a subtle step from [`bg`]).
#[must_use]
pub fn bar_bg() -> UiColor {
    current().bar_bg
}

/// Default text color.
#[must_use]
pub fn fg() -> UiColor {
    current().fg
}

/// The alarm/attention color (red, tuned per theme for contrast on [`bg`]).
/// Use it for a line that must not be glanced over.
#[must_use]
pub fn alert() -> UiColor {
    current().alert
}

/// The advisory/warning color (amber, hand-tuned per theme for contrast on
/// the bars). Use it for a notice that should be noticed but is not a failure
/// — [`alert`] stays for those.
#[must_use]
pub fn warn() -> UiColor {
    current().warn
}

/// The dim style of the transcript's lane rail and other de-emphasised lane
/// text (DC-111): the ANSI-8 grey at DIM weight.
///
/// One definition for the overlay, the panel and the committed scrollback, so
/// the three cannot drift apart — `src/ai/markdown.rs` (the answer's rail) and
/// `src/app/turn_render.rs` (the head's) both ask for it here.
#[must_use]
pub fn rail_style() -> ratatui::style::Style {
    ratatui::style::Style::default()
        .fg(ansi(8))
        .add_modifier(ratatui::style::Modifier::DIM)
}

/// One entry of the active 16-color ANSI ramp (`index` wraps around 16, so an
/// out-of-range value can never panic in a render path).
#[must_use]
pub fn ansi(index: usize) -> UiColor {
    let ramp = &current().ansi;
    ramp[index % ramp.len()]
}

/// The whole active ANSI ramp (the terminal renderer copies it in bulk).
#[must_use]
pub fn ansi_ramp() -> [UiColor; 16] {
    current().ansi
}

/// The RGB triple of one ANSI ramp entry (`index` wraps, like [`ansi`]).
#[must_use]
pub fn ansi_rgb(index: usize) -> (u8, u8, u8) {
    match ansi(index) {
        UiColor::Rgb(r, g, b) => (r, g, b),
        _ => (130, 170, 255),
    }
}

/// The RGB triple of the default text color.
#[must_use]
pub fn fg_rgb() -> (u8, u8, u8) {
    match fg() {
        UiColor::Rgb(r, g, b) => (r, g, b),
        _ => (192, 202, 245),
    }
}

/// The RGB triple of the base background.
#[must_use]
pub fn bg_rgb() -> (u8, u8, u8) {
    match bg() {
        UiColor::Rgb(r, g, b) => (r, g, b),
        _ => (26, 27, 38),
    }
}

/// Three truecolor stops for the splash wordmark gradient, taken from the
/// active palette (blue → purple → cyan on tokyo-night).
#[must_use]
pub fn gradient() -> [(u8, u8, u8); 3] {
    [ansi_rgb(4), ansi_rgb(5), ansi_rgb(6)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_has_a_name_and_sixteen_colors() {
        let mut names: Vec<&str> = Vec::new();
        for theme in THEMES.iter() {
            assert_eq!(theme.ansi.len(), 16);
            assert!(!theme.name.is_empty());
            assert!(!theme.description.is_empty());
            assert!(!names.contains(&theme.name), "duplicate {}", theme.name);
            names.push(theme.name);
        }
    }

    #[test]
    fn the_default_is_the_first_theme_and_matches_the_old_palette() {
        set_by_name("tokyo-night");
        assert_eq!(bg(), UiColor::Rgb(26, 27, 38));
        assert_eq!(fg(), UiColor::Rgb(192, 202, 245));
        assert_eq!(ansi(1), UiColor::Rgb(255, 117, 127));
        assert_eq!(active_index(), 0);
    }

    #[test]
    fn names_resolve_with_aliases_and_fall_back_to_the_default() {
        set_by_name("nord");
        assert_eq!(current().name, "nord");
        set_by_name("Gruvbox-Dark"); // case-insensitive
        assert_eq!(current().name, "gruvbox-dark");
        set_by_name("light"); // the pre-048 placeholder
        assert_eq!(current().name, "solarized-light");
        set_by_name("dark");
        assert_eq!(current().name, "tokyo-night");
        set_by_name("nonsense");
        assert_eq!(current().name, "tokyo-night");
        set_by_name("");
        assert_eq!(current().name, "tokyo-night");
    }

    #[test]
    fn a_light_theme_has_a_light_background() {
        let index = index_of("solarized-light");
        let theme = THEMES[index];
        let UiColor::Rgb(r, g, b) = theme.bg else {
            panic!("expected an rgb background");
        };
        assert!(
            u16::from(r) + u16::from(g) + u16::from(b) > 600,
            "not light"
        );
    }

    #[test]
    fn an_out_of_range_ansi_index_wraps_instead_of_panicking() {
        set_by_name("tokyo-night");
        assert_eq!(ansi(16), ansi(0));
        assert_eq!(ansi(99), ansi(99 % 16));
    }

    /// The alert color exists so a "must not be missed" line stays legible on
    /// *every* palette: each theme's alert red must clear WCAG's 4.5:1 for
    /// normal text against its own background (a raw ANSI red fails this on
    /// gruvbox-dark and nord — the reason the semantic color exists).
    #[test]
    fn every_theme_alert_clears_a_readable_contrast() {
        fn linear(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        fn luminance(color: UiColor) -> f64 {
            let UiColor::Rgb(r, g, b) = color else {
                unreachable!("palettes are RGB");
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        for theme in THEMES.iter() {
            let fg = luminance(theme.alert);
            let bg = luminance(theme.bg);
            let (hi, lo) = (fg.max(bg), fg.min(bg));
            let ratio = (hi + 0.05) / (lo + 0.05);
            assert!(
                ratio >= 4.5,
                "{}: alert {:?} only reaches {ratio:.2}:1 on bg {:?}",
                theme.name,
                theme.alert,
                theme.bg
            );
        }
    }

    /// The notice row sits on the page background; the *bar* background is
    /// kept here as a stricter bound (a bar is a subtle step toward the
    /// text). `warn` is new and must clear WCAG's 4.5:1 even there; `alert`
    /// is hand-tuned for [`Theme::bg`] (its own test), so on the stricter bar
    /// its bold text only needs the large-text floor — asserted at 4.0.
    #[test]
    fn every_theme_notice_colors_clear_a_readable_contrast() {
        fn linear(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        fn luminance(color: UiColor) -> f64 {
            let UiColor::Rgb(r, g, b) = color else {
                unreachable!("palettes are RGB");
            };
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        fn ratio_of(fg: UiColor, bg: UiColor) -> f64 {
            let (fg, bg) = (luminance(fg), luminance(bg));
            let (hi, lo) = (fg.max(bg), fg.min(bg));
            (hi + 0.05) / (lo + 0.05)
        }
        for theme in THEMES.iter() {
            let warn = ratio_of(theme.warn, theme.bar_bg);
            assert!(
                warn >= 4.5,
                "{}: warn {:?} only reaches {warn:.2}:1 on bar_bg {:?}",
                theme.name,
                theme.warn,
                theme.bar_bg
            );
            let alert = ratio_of(theme.alert, theme.bar_bg);
            assert!(
                alert >= 4.0,
                "{}: alert {:?} only reaches {alert:.2}:1 on bar_bg {:?}",
                theme.name,
                theme.alert,
                theme.bar_bg
            );
        }
    }

    #[test]
    fn every_theme_separates_its_bars_from_its_page() {
        for theme in THEMES.iter() {
            assert_ne!(
                theme.bar_bg, theme.bg,
                "{}: the bars must be a visible surface",
                theme.name
            );
            let page: u32 = match theme.bg {
                UiColor::Rgb(r, g, b) => u32::from(r) + u32::from(g) + u32::from(b),
                _ => unreachable!("palettes are RGB"),
            };
            let bar: u32 = match theme.bar_bg {
                UiColor::Rgb(r, g, b) => u32::from(r) + u32::from(g) + u32::from(b),
                _ => unreachable!("palettes are RGB"),
            };
            // Dark themes step lighter, the light theme darker — and always
            // subtly: a bar is chrome, not a block of colour.
            let difference = page.abs_diff(bar);
            assert!(
                (6..=90).contains(&difference),
                "{}: the step must be subtle (got {difference})",
                theme.name
            );
            let light = theme.name.contains("light");
            if light {
                assert!(
                    bar < page,
                    "{}: a light theme's bar steps darker",
                    theme.name
                );
            } else {
                assert!(
                    bar > page,
                    "{}: a dark theme's bar steps lighter",
                    theme.name
                );
            }
        }
    }
}
