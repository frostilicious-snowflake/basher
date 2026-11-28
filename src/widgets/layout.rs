//! Shared text-layout helpers (DC-114, card 166): the wizard and the settings
//! panel use the **one** value-column rule and the **one** word-wrap, so the
//! two surfaces cannot drift.

/// Break `text` into display lines of at most `width` columns, wrapping on
/// spaces and hard-breaking a single word wider than a line.
#[must_use]
pub fn wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut current = String::new();
        for word in line.split_inclusive(' ') {
            if !current.is_empty() && current.chars().count() + word.chars().count() > width {
                lines.push(current.trim_end().to_owned());
                current = word.trim_start().to_owned();
            } else {
                current.push_str(word);
            }
            // A single word wider than the row: hard-break it.
            while current.chars().count() > width {
                let cut: String = current.chars().take(width).collect();
                lines.push(cut);
                current = current.chars().skip(width).collect();
            }
        }
        if !current.trim().is_empty() {
            lines.push(current.trim_end().to_owned());
        } else if line.is_empty() {
            lines.push(String::new());
        }
    }
    lines
}

/// The rows [`wrap_lines`] yields for `text` at `width` columns — so a caller
/// can reserve space before drawing (BR-028).
#[must_use]
pub fn wrapped_rows(text: &str, width: u16) -> u16 {
    wrap_lines(text, width.max(1) as usize).len() as u16
}

/// The first column of a row's value block: `label_start` columns of leading
/// pad, then `gap` columns past the widest label, never before `min`.
///
/// The wizard draws its labels from x=2 and passes `label_start = 2`, `gap = 2`;
/// the settings panel draws from x=4 with a one-column gap and passes
/// `label_start = 4`, `gap = 1`. One rule, two consequences — a translated
/// label that grows moves the value column instead of colliding with it.
#[must_use]
pub fn value_column_after<S: AsRef<str>>(
    labels: &[S],
    label_start: u16,
    gap: u16,
    min: u16,
) -> u16 {
    let widest = labels
        .iter()
        .map(|label| label.as_ref().chars().count() as u16)
        .max()
        .unwrap_or(0);
    min.max(label_start.saturating_add(widest).saturating_add(gap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_lines_breaks_on_spaces_and_hard_breaks_long_words() {
        assert_eq!(wrap_lines("one two three", 8), vec!["one two", "three"]);
        assert_eq!(wrap_lines("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrapped_rows("", 10), 1);
    }

    #[test]
    fn value_column_is_a_gap_past_the_widest_label() {
        // The panel's rule: label-start 4, gap 1.
        assert_eq!(value_column_after(&["abcd"], 4, 1, 0), 9);
        // The floor wins for a short catalogue.
        assert_eq!(value_column_after(&["x"], 4, 1, 22), 22);
        // The wizard's rule: prefixes carry their two leading columns, gap 2.
        assert_eq!(
            value_column_after(&["  ( ) 12345678901234567890"], 2, 2, 22),
            30
        );
    }
}
