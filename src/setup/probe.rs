//! The debounced background probe shared by the wizard and the settings panel
//! (card 164, DC-114).
//!
//! DC-114 makes the endpoint/address reachability check **advisory**: it runs
//! in the background on *commit* (a field blur, or a short quiet period after
//! the last keystroke), its result is shown on the row, and it never blocks a
//! save. This module owns the *timing* — a tiny, pure [`Debounce`] — while the
//! host owns the thread that runs the probe (so tests never touch the network).
//!
//! The probe itself is **reachability-first**: it never sends the API key (see
//! [`crate::setup::llm::reachability`] and `LlmClient::reachable`). The manual
//! `[Test]` chip remains the way to run the full, authenticated check.

use std::time::{Duration, Instant};

/// How long the input must be quiet before the probe fires — short enough to
/// feel immediate, long enough that a typed URL runs one probe, not twenty.
pub const DEBOUNCE: Duration = Duration::from_millis(600);

/// A debounced trigger for one URL: `schedule` arms it for `DEBOUNCE` in the
/// future; a further `schedule` (another keystroke) pushes it back; `take_due`
/// returns the URL once the quiet period has elapsed, exactly once.
///
/// Pure and deterministic: the caller passes `now`, so the timing is testable
/// without a clock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Debounce {
    /// The address to probe (the latest one scheduled).
    url: Option<String>,
    /// When the quiet period ends (`None` = nothing pending).
    due: Option<Instant>,
}

impl Debounce {
    /// A fresh, idle debounce.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Arm (or re-arm) the probe for `url`, due `DEBOUNCE` after `now`.
    pub fn schedule(&mut self, url: impl Into<String>, now: Instant) {
        self.url = Some(url.into());
        self.due = Some(now + DEBOUNCE);
    }

    /// Cancel any pending probe (e.g. the address was cleared, or the screen
    /// was left).
    pub fn cancel(&mut self) {
        self.url = None;
        self.due = None;
    }

    /// Whether a probe is pending (the host loop polls at the cadence while
    /// this is true, so the probe fires without a key press).
    #[must_use]
    pub fn pending(&self) -> bool {
        self.due.is_some()
    }

    /// The URL to probe once the quiet period elapsed, taking it out (so it
    /// fires once). `None` while still debouncing.
    pub fn take_due(&mut self, now: Instant) -> Option<String> {
        match (self.due, self.url.clone()) {
            (Some(due), Some(url)) if now >= due => {
                self.cancel();
                Some(url)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scheduled_probe_fires_only_after_the_quiet_period() {
        let start = Instant::now();
        let mut d = Debounce::new();
        d.schedule("http://box:1234", start);
        assert!(d.pending());
        // Still debouncing: nothing due yet.
        assert_eq!(d.take_due(start + DEBOUNCE / 2), None);
        // Once the period elapses it fires, exactly once.
        assert_eq!(
            d.take_due(start + DEBOUNCE).as_deref(),
            Some("http://box:1234")
        );
        assert!(!d.pending());
        assert_eq!(d.take_due(start + DEBOUNCE), None);
    }

    #[test]
    fn a_further_keystroke_pushes_the_probe_back() {
        let start = Instant::now();
        let mut d = Debounce::new();
        d.schedule("http://box:1", start);
        // Another keystroke 100 ms later re-arms for 100 ms + DEBOUNCE.
        d.schedule("http://box:12", start + Duration::from_millis(100));
        // The first window has elapsed, but the second has not.
        assert_eq!(d.take_due(start + DEBOUNCE), None);
        assert_eq!(
            d.take_due(start + Duration::from_millis(100) + DEBOUNCE)
                .as_deref(),
            Some("http://box:12")
        );
    }

    #[test]
    fn cancel_drops_a_pending_probe() {
        let start = Instant::now();
        let mut d = Debounce::new();
        d.schedule("http://box", start);
        d.cancel();
        assert!(!d.pending());
        assert_eq!(d.take_due(start + DEBOUNCE), None);
    }
}
