//! The context ring: a compact one-row gauge of the model's context usage.
//!
//! The HUD is a single row tall, so a true radial gauge does not fit — this
//! is a unicode block gauge instead: five `▮`/`▯` blocks plus a percent,
//! colored green/yellow/red by threshold, with a `!` marker at the hard
//! threshold (≥ 80%).
//!
//! The color returned is an index into [`crate::theme::ANSI`].

use crate::theme;

/// Five gauge blocks, each covering 20 percentage points.
const BLOCKS: usize = 5;

/// The soft threshold (percent): at or above it, compression is eligible.
pub const SOFT_PERCENT: usize = 60;
/// The hard threshold (percent): at or above it, compression is mandatory
/// and the ring gets the `!` marker.
pub const HARD_PERCENT: usize = 80;

/// The context usage as a percentage 0..=100 (`total == 0` is 0% — an
/// unset context size never compresses).
#[must_use]
pub fn percent(used: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        // u128 math so a huge `used` cannot overflow; saturate at 100.
        let ratio = (used as u128 * 100) / (total as u128);
        ratio.min(100) as usize
    }
}

/// The plain gauge text without the `!` marker: five `▮`/`▯` blocks plus
/// a percent (e.g. `▮▮▮▯▯  60%`). Shared by the topbar ring and the
/// bottom status strip (task 016).
#[must_use]
pub fn gauge(used: usize, total: usize) -> String {
    let percent = percent(used, total);
    let filled = (percent + 10) / 20; // rounded, 0..=5
    let blocks = "▮".repeat(filled) + &"▯".repeat(BLOCKS - filled);
    format!("{blocks}  {percent:>3}%")
}

/// Compose the ring gauge for `used` of `total` tokens.
///
/// Returns the gauge text (≤ 12 characters, e.g. `▮▮▮▯▯  60%` or
/// `▮▮▮▮▮ 100%!`) and a color index into [`crate::theme::ANSI`]
/// (green < 60%, yellow 60–80%, red ≥ 80%).
#[must_use]
pub fn ring_parts(used: usize, total: usize) -> (String, usize) {
    let p = percent(used, total);
    let bang = if p >= HARD_PERCENT { "!" } else { "" };
    let color = if p < SOFT_PERCENT {
        2 // green
    } else if p < HARD_PERCENT {
        3 // yellow
    } else {
        1 // red
    };
    (format!("{}{bang}", gauge(used, total)), color)
}

/// The ring as a styled HUD span fragment, or `None` when there is no
/// conversation (the caller shows nothing).
#[must_use]
pub fn span(used: usize, total: usize) -> ratatui::text::Span<'static> {
    let (text, color) = ring_parts(used, total);
    ratatui::text::Span::styled(
        text,
        ratatui::style::Style::default()
            .fg(theme::ANSI[color])
            .bg(theme::BG)
            .bold(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_zero_total_is_zero_percent() {
        let (text, color) = ring_parts(0, 0);
        assert!(text.contains("0%"), "{text}");
        assert_eq!(color, 2); // green
        let chars = text.chars().count();
        assert!(chars <= 12, "{text} is {chars} chars");
    }

    #[test]
    fn ring_percent_math() {
        assert!(ring_parts(50, 100).0.contains("50%"));
        assert!(ring_parts(1, 3).0.contains("33%"));
        assert!(ring_parts(2, 3).0.contains("66%"));
        assert!(ring_parts(100, 100).0.contains("100%"));
        // More used than total saturates at 100%.
        assert!(ring_parts(250, 100).0.contains("100%"));
        assert!(ring_parts(0, 100).0.contains("0%"));
    }

    #[test]
    fn ring_threshold_colors() {
        // green < 60
        assert_eq!(ring_parts(0, 100).1, 2);
        assert_eq!(ring_parts(59, 100).1, 2);
        // yellow 60–79
        assert_eq!(ring_parts(60, 100).1, 3);
        assert_eq!(ring_parts(79, 100).1, 3);
        // red ≥ 80
        assert_eq!(ring_parts(80, 100).1, 1);
        assert_eq!(ring_parts(100, 100).1, 1);
    }

    #[test]
    fn ring_bang_only_at_the_hard_threshold() {
        assert!(!ring_parts(79, 100).0.contains('!'));
        assert!(ring_parts(80, 100).0.contains('!'));
        assert!(ring_parts(100, 100).0.contains('!'));
    }

    #[test]
    fn ring_block_fill_counts() {
        let filled = |used: usize, total: usize| {
            ring_parts(used, total)
                .0
                .chars()
                .filter(|c| *c == '▮')
                .count()
        };
        assert_eq!(filled(0, 100), 0);
        assert_eq!(filled(20, 100), 1);
        assert_eq!(filled(40, 100), 2);
        assert_eq!(filled(60, 100), 3);
        assert_eq!(filled(80, 100), 4);
        assert_eq!(filled(100, 100), 5);
    }

    #[test]
    fn gauge_matches_the_ring_without_the_bang() {
        for (used, total) in [
            (0, 0),
            (34, 100),
            (79, 100),
            (80, 100),
            (100, 100),
            (250, 100),
        ] {
            let gauge = gauge(used, total);
            let (ring, _) = ring_parts(used, total);
            assert!(
                ring.starts_with(&gauge),
                "{used}/{total}: {ring} vs {gauge}"
            );
            assert!(!gauge.contains('!'), "{gauge}");
        }
        assert_eq!(gauge(34, 100), "▮▮▯▯▯   34%");
    }

    #[test]
    fn percent_saturates_and_handles_zero_total() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(50, 100), 50);
        assert_eq!(percent(150, 100), 100);
    }

    #[test]
    fn ring_fits_in_twelve_characters() {
        for (used, total) in [
            (0, 0),
            (1, 100),
            (59, 100),
            (60, 100),
            (80, 100),
            (100, 100),
        ] {
            let (text, _) = ring_parts(used, total);
            assert!(
                text.chars().count() <= 12,
                "{used}/{total} → {text:?} is too wide"
            );
        }
    }
}
