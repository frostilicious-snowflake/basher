//! Live clock badge: `HH:MM:SS` from the local time.

use chrono::Local;

/// Format the current local time as `HH:MM:SS`.
#[must_use]
pub fn now_hms() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hms_has_expected_shape() {
        let s = now_hms();
        assert_eq!(s.len(), 8, "expected HH:MM:SS, got {s:?}");
        assert_eq!(&s[2..3], ":", "expected colon at index 2: {s:?}");
        assert_eq!(&s[5..6], ":", "expected colon at index 5: {s:?}");
    }
}
