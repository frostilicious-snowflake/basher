//! Basher's default dark theme (Tokyo Night-inspired).
//!
//! Used everywhere Basher paints "empty" or "default-colored" surface: the PTY
//! grid's default cells (`terminal/render.rs`), the splash screen, HUD, and the
//! shell-exited screen. Without an explicit dark background, plain text cells
//! would inherit the parent terminal's colors and are unreadable on light
//! terminal profiles (white-on-white).
//!
//! Palette: `#1a1b26` background, `#c0caf5` foreground, with the full 16-color
//! ANSI ramp themed after Tokyo Night so shell prompt colors stay coherent.

use ratatui::style::Color as UiColor;

/// Base background for all Basher surfaces.
pub const BG: UiColor = UiColor::Rgb(26, 27, 38);
/// Default text color.
pub const FG: UiColor = UiColor::Rgb(192, 202, 245);

/// The 16-color ANSI ramp (indices 0..7 normal, 8..15 bright), Tokyo Night-styled.
pub const ANSI: [UiColor; 16] = [
    UiColor::Rgb(50, 52, 74),    // 0  black
    UiColor::Rgb(255, 117, 127), // 1  red
    UiColor::Rgb(195, 232, 141), // 2  green
    UiColor::Rgb(255, 203, 107), // 3  yellow
    UiColor::Rgb(130, 170, 255), // 4  blue
    UiColor::Rgb(199, 146, 234), // 5  magenta
    UiColor::Rgb(134, 211, 206), // 6  cyan
    UiColor::Rgb(192, 202, 245), // 7  white
    UiColor::Rgb(97, 102, 164),  // 8  bright black
    UiColor::Rgb(255, 117, 127), // 9  bright red
    UiColor::Rgb(195, 232, 141), // 10 bright green
    UiColor::Rgb(255, 203, 107), // 11 bright yellow
    UiColor::Rgb(130, 170, 255), // 12 bright blue
    UiColor::Rgb(199, 146, 234), // 13 bright magenta
    UiColor::Rgb(134, 211, 206), // 14 bright cyan
    UiColor::Rgb(232, 236, 249), // 15 bright white
];
