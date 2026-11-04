//! Live RAM usage badge: the process's resident set size (`VmRSS`).
//!
//! On Linux this is read from `/proc/self/status`. The parsing is split into a
//! pure function so it can be unit-tested without touching the filesystem.

/// Parse the `VmRSS` value (in kB) from the contents of a `/proc/*/status` file.
///
/// Returns `None` when the field is absent.
#[must_use]
pub fn parse_vm_rss_kb(status: &str) -> Option<usize> {
    for line in status.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            // The value is whitespace-padded and followed by a unit (e.g. " kB");
            // trim then take the leading number.
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            return digits.parse::<usize>().ok();
        }
    }
    None
}

/// Read the current process's `VmRSS` in kB from `/proc/self/status`.
#[must_use]
pub fn current_rss_kb() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_vm_rss_kb(&status)
}

/// Format a kilobyte count as a human-readable string (`kB`, `MB`, `GB`).
#[must_use]
pub fn format_kib(kb: usize) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.1} GB", kb as f64 / (1024.0 * 1024.0))
    } else if kb >= 1024 {
        format!("{:.1} MB", kb as f64 / 1024.0)
    } else {
        format!("{kb} kB")
    }
}

/// The RAM badge text, or a placeholder when the value cannot be determined.
#[must_use]
pub fn badge() -> String {
    match current_rss_kb() {
        Some(kb) => format_kib(kb),
        None => "—".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_rss() {
        let status = "Name:\tbasher\nUmask:\t0022\nVmRSS:\t 12345 kB\nState:\tS\n";
        assert_eq!(parse_vm_rss_kb(status), Some(12345));
    }

    #[test]
    fn parses_vm_rss_no_leading_space() {
        let status = "VmRSS:42 kB\n";
        assert_eq!(parse_vm_rss_kb(status), Some(42));
    }

    #[test]
    fn missing_vm_rss_returns_none() {
        let status = "Name:\tbasher\nState:\tS\n";
        assert_eq!(parse_vm_rss_kb(status), None);
    }

    #[test]
    fn formats_kib_units() {
        assert_eq!(format_kib(500), "500 kB");
        assert_eq!(format_kib(2048), "2.0 MB");
        assert_eq!(format_kib(3 * 1024 * 1024), "3.0 GB");
    }
}
