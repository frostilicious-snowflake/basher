//! Opt-in tracing (task 047).
//!
//! `BASHER_TRACE=1` writes a timestamped log of where Basher's time goes —
//! the startup phases, slow frames, the keystroke → echo latency, turn
//! durations, the sidecars' stages and the process tree's memory — to
//! `~/.local/state/basher/trace-<unix>.log`.
//!
//! Why it exists: the owner reported an interface that "slugs" on one machine
//! but not another, and a machine-here/machine-there difference cannot be
//! guessed from the code. The log is the artifact to send back. Nothing runs
//! unless the variable is set: [`enabled`] is resolved once and every entry
//! point is a cheap no-op otherwise.

use std::io::Write;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The open trace file and the clock everything is measured against.
struct Trace {
    file: Mutex<std::fs::File>,
    start: Instant,
}

static TRACE: OnceLock<Option<Trace>> = OnceLock::new();

/// The resolved trace state: `None` when `BASHER_TRACE` is unset (or the file
/// cannot be created), in which case every function here does nothing.
fn state() -> &'static Option<Trace> {
    TRACE.get_or_init(|| {
        let flag = std::env::var("BASHER_TRACE").ok()?;
        if flag != "1" && !flag.eq_ignore_ascii_case("true") {
            return None;
        }
        let dir = crate::config::state_dir().or_else(crate::config::data_dir)?;
        std::fs::create_dir_all(&dir).ok()?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let path = dir.join(format!("trace-{stamp}.log"));
        let file = std::fs::File::create(&path).ok()?;
        // Announced before the app takes the screen over, so the user knows
        // which file to send.
        eprintln!("basher: tracing to {}", path.display());
        Some(Trace {
            file: Mutex::new(file),
            start: Instant::now(),
        })
    })
}

/// Whether tracing is on.
#[must_use]
pub fn enabled() -> bool {
    state().is_some()
}

/// Whether `period_secs` have passed since the last call that returned `true`
/// — for periodic samples (the memory line) that must not flood the log.
pub fn every(period_secs: u64) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    if !enabled() {
        return false;
    }
    let Some(state) = state() else {
        return false;
    };
    let now = state.start.elapsed().as_secs();
    let previous = LAST.load(Ordering::Relaxed);
    if now.saturating_sub(previous) >= period_secs {
        LAST.store(now, Ordering::Relaxed);
        return true;
    }
    false
}

/// Append one line: `+  12.345s  message`.
pub fn log(message: impl std::fmt::Display) {
    let Some(trace) = state() else {
        return;
    };
    let Ok(mut file) = trace.file.lock() else {
        return;
    };
    let elapsed = trace.start.elapsed().as_secs_f64();
    let _ = writeln!(file, "+{elapsed:>9.3}s  {message}");
    let _ = file.flush();
}

/// Log a measurement when it crosses `slow` (a slow frame, a slow echo, a slow
/// probe) — the threshold keeps the log about problems, not noise.
pub fn slow(label: &str, took: Duration, threshold: Duration) {
    if !enabled() {
        return;
    }
    if took >= threshold {
        log(format!("SLOW {label}: {} ms", took.as_millis()));
    }
}

/// Log a measurement in microseconds (unconditionally, while tracing is on).
///
/// [`took`] rounds to whole milliseconds, which is the right resolution for a
/// turn or a startup phase but not for the live overlay's per-frame answer
/// work (task 125): that is sub-millisecond, so every sample would read `0 ms`
/// and the frame-time trace the smoke harness asserts on would be useless.
pub fn micros(label: &str, took: Duration) {
    if enabled() {
        log(format!("{label}: {} us", took.as_micros()));
    }
}

/// Log a measurement unconditionally (turn sizes, phase timings).
pub fn took(label: &str, took: Duration) {
    if enabled() {
        log(format!("{label}: {} ms", took.as_millis()));
    }
}

/// Run `f`, logging how long it took (unconditionally).
pub fn span<T>(label: &str, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let at = Instant::now();
    let out = f();
    took(label, at.elapsed());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracing_is_off_without_the_variable() {
        // The test suite never sets BASHER_TRACE; `log` must stay a no-op
        // (and must not panic without a state directory).
        assert!(!enabled());
        log("this goes nowhere");
        slow(
            "frame",
            Duration::from_millis(500),
            Duration::from_millis(10),
        );
        let value = span("span", || 42);
        assert_eq!(value, 42);
    }
}
