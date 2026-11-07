//! The context ring: a compact one-row gauge of the model's context usage.
//!
//! The HUD is a single row tall, so a true radial gauge does not fit — this
//! is a unicode block gauge instead: five `▮`/`▯` blocks plus a percent,
//! colored green/yellow/red by threshold. It renders in the **bottom status
//! strip only** (owner decision): one gauge, one percentage, one source
//! (`(used, total)` from the app's `context_usage`).

/// Five gauge blocks, each covering 20 percentage points.
const BLOCKS: usize = 5;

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

/// The plain gauge text: five `▮`/`▯` blocks plus a percent (e.g.
/// `▮▮▮▯▯  60%`). Used by the bottom status strip.
#[must_use]
pub fn gauge(used: usize, total: usize) -> String {
    let percent = percent(used, total);
    let filled = (percent + 10) / 20; // rounded, 0..=5
    let blocks = "▮".repeat(filled) + &"▯".repeat(BLOCKS - filled);
    format!("{blocks}  {percent:>3}%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauge_percent_math() {
        assert!(gauge(50, 100).contains("50%"));
        assert!(gauge(1, 3).contains("33%"));
        assert!(gauge(2, 3).contains("66%"));
        assert!(gauge(100, 100).contains("100%"));
        // More used than total saturates at 100%.
        assert!(gauge(250, 100).contains("100%"));
        assert!(gauge(0, 100).contains("0%"));
        // Zero total is zero percent (an unset size renders no gauge at all,
        // but the math stays total).
        assert!(gauge(0, 0).contains("0%"));
    }

    #[test]
    fn gauge_block_fill_counts() {
        let filled =
            |used: usize, total: usize| gauge(used, total).chars().filter(|c| *c == '▮').count();
        assert_eq!(filled(0, 100), 0);
        assert_eq!(filled(20, 100), 1);
        assert_eq!(filled(40, 100), 2);
        assert_eq!(filled(60, 100), 3);
        assert_eq!(filled(80, 100), 4);
        assert_eq!(filled(100, 100), 5);
    }

    #[test]
    fn percent_saturates_and_handles_zero_total() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(50, 100), 50);
        assert_eq!(percent(150, 100), 100);
    }

    #[test]
    fn gauge_fits_in_twelve_characters() {
        for (used, total) in [
            (0, 0),
            (1, 100),
            (59, 100),
            (60, 100),
            (80, 100),
            (100, 100),
        ] {
            let text = gauge(used, total);
            assert!(
                text.chars().count() <= 12,
                "{used}/{total} → {text:?} is too wide"
            );
        }
    }
}
