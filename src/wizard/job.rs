//! Background jobs for the wizard (card 037): connection tests and model
//! fetches run off the UI thread, so the event loop keeps painting a spinner
//! instead of freezing on a blocking HTTP call.
//!
//! The shape mirrors the app's other background work (the sidecar
//! `InstallState`): an `Arc<Mutex<…>>` the worker writes through, drained by
//! [`AsyncJob::poll`] between frames. A generation counter makes a stale
//! result unrepresentable: starting a job supersedes the previous one and a
//! late answer from it is dropped.
//!
//! Everything here is pure Rust with no terminal or network access, so the
//! tests can drive it deterministically (barriers, not sleeps).

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A one-line result of a connection test (rendered verbatim by the screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestLine {
    /// Whether the test succeeded.
    pub ok: bool,
    /// Human-readable summary ("connected · 12 models · 84 ms" / the failure).
    pub message: String,
}

impl TestLine {
    /// A successful test line.
    #[must_use]
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
        }
    }

    /// A failed test line.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
        }
    }
}

/// A job in flight: what it targets and since when (the spinner line shows
/// both: `⟳ testing http://… (3s)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlight {
    /// What the job is working on, shown to the user.
    pub target: String,
    /// When the job started.
    pub started: Instant,
}

impl InFlight {
    /// How long the job has been running.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

#[derive(Debug)]
struct Inner<T> {
    /// Bumped by every [`AsyncJob::start`]; results carry their generation.
    generation: u64,
    running: Option<InFlight>,
    last: Option<T>,
    rx: Option<Receiver<(u64, T)>>,
}

/// An async job of result type `T`.
///
/// Cheap to clone (the state is shared), which lets the shared wizard state
/// and the owning screen look at the same job.
pub struct AsyncJob<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

impl<T> Clone for AsyncJob<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

// A hand-written Debug keeps the type usable without a `T: Debug` bound.
impl<T> std::fmt::Debug for AsyncJob<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AsyncJob")
    }
}

impl<T> Default for AsyncJob<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> AsyncJob<T> {
    /// An idle job with no result yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                generation: 0,
                running: None,
                last: None,
                rx: None,
            })),
        }
    }

    /// Poison-tolerant lock: a panicked worker must not wedge the wizard.
    fn lock(&self) -> MutexGuard<'_, Inner<T>> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The job in flight, if any (drives the spinner line).
    #[must_use]
    pub fn running(&self) -> Option<InFlight> {
        self.lock().running.clone()
    }

    /// Forget the last result (leaving the job idle).
    pub fn clear(&self) {
        self.lock().last = None;
    }

    /// Record a result without running anything (a validation error, say):
    /// any job in flight is superseded and its result will be dropped.
    pub fn set(&self, value: T) {
        let mut inner = self.lock();
        inner.running = None;
        inner.rx = None;
        inner.last = Some(value);
    }
}

impl<T: Send + Clone + 'static> AsyncJob<T> {
    /// Start `job` on a background thread, superseding any job in flight.
    ///
    /// `target` is what the UI shows while it runs. The previous job's result
    /// (if it is still running) is discarded: only the newest generation can
    /// land in [`AsyncJob::last`].
    pub fn start(&self, target: impl Into<String>, job: impl FnOnce() -> T + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let generation = {
            let mut inner = self.lock();
            inner.generation = inner.generation.wrapping_add(1);
            inner.running = Some(InFlight {
                target: target.into(),
                started: Instant::now(),
            });
            // Dropping the old receiver also disconnects the superseded
            // worker's channel, so its `send` fails harmlessly.
            inner.rx = Some(rx);
            inner.last = None;
            inner.generation
        };
        std::thread::spawn(move || {
            let _ = tx.send((generation, job()));
        });
    }

    /// Apply the newest result between frames, dropping stale ones.
    ///
    /// A disconnected channel (the worker finished without sending, e.g. it
    /// panicked) clears the in-flight state rather than hanging the spinner
    /// forever.
    pub fn poll(&self) {
        let mut inner = self.lock();
        let current = inner.generation;
        let mut newest: Option<T> = None;
        let mut finished = false;
        if let Some(rx) = inner.rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok((generation, value)) => {
                        if generation == current {
                            newest = Some(value);
                            finished = true;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }
        if let Some(value) = newest {
            inner.last = Some(value);
        }
        if finished {
            inner.running = None;
            inner.rx = None;
        }
    }

    /// The last result, kept for display (cloned; the caller never owns it).
    #[must_use]
    pub fn last(&self) -> Option<T> {
        self.lock().last.clone()
    }

    /// Take the last result, leaving `None` (for a one-shot consumer such as
    /// the model-fetch hook, which must react exactly once).
    pub fn take(&self) -> Option<T> {
        self.lock().last.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn wait_for<T: Send + Clone + 'static>(
        job: &AsyncJob<T>,
        mut done: impl FnMut(&T) -> bool,
        timeout: Duration,
    ) -> Option<T> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            job.poll();
            if let Some(value) = job.last() {
                if done(&value) {
                    return Some(value);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    #[test]
    fn a_started_job_reports_in_flight_with_its_target() {
        let job: AsyncJob<String> = AsyncJob::new();
        assert!(job.running().is_none());
        job.start("http://127.0.0.1:1/v1", || "done".to_owned());
        let running = job.running().expect("in flight");
        assert_eq!(running.target, "http://127.0.0.1:1/v1");
        assert!(job.last().is_none(), "no result before poll");
    }

    #[test]
    fn poll_applies_a_finished_job_and_clears_the_spinner() {
        let job: AsyncJob<TestLine> = AsyncJob::new();
        job.start("target", || TestLine::ok("connected"));
        let line = wait_for(&job, |_| true, Duration::from_secs(5)).expect("result");
        assert!(line.ok);
        assert_eq!(line.message, "connected");
        assert!(job.running().is_none(), "spinner cleared");
    }

    #[test]
    fn take_consumes_the_result_once() {
        let job: AsyncJob<String> = AsyncJob::new();
        job.start("target", || "value".to_owned());
        wait_for(&job, |_| true, Duration::from_secs(5)).expect("result");
        assert_eq!(job.take().as_deref(), Some("value"));
        assert!(job.take().is_none(), "the second take is empty");
    }

    #[test]
    fn a_superseded_job_can_never_land_its_result() {
        let job: AsyncJob<String> = AsyncJob::new();
        // The first worker blocks until the test releases it, so it is
        // guaranteed to finish *after* the second job was started.
        let barrier = Arc::new(Barrier::new(2));
        let worker_barrier = Arc::clone(&barrier);
        job.start("old", move || {
            worker_barrier.wait();
            "old".to_owned()
        });
        job.start("new", || "new".to_owned());

        let landed = wait_for(&job, |value| value == "new", Duration::from_secs(5));
        assert_eq!(landed.as_deref(), Some("new"));
        assert_eq!(
            job.running().map(|running| running.target),
            None,
            "only the newest job's completion clears the spinner"
        );

        // Release the stale worker and give it a moment to send: its result
        // must be dropped (its channel is gone).
        barrier.wait();
        std::thread::sleep(Duration::from_millis(50));
        job.poll();
        assert_eq!(job.last().as_deref(), Some("new"));
    }

    #[test]
    fn clear_forgets_the_last_result() {
        let job: AsyncJob<String> = AsyncJob::new();
        job.start("target", || "value".to_owned());
        wait_for(&job, |_| true, Duration::from_secs(5)).expect("result");
        job.clear();
        assert!(job.last().is_none());
    }

    #[test]
    fn set_records_a_result_without_running_anything() {
        let job: AsyncJob<TestLine> = AsyncJob::new();
        job.set(TestLine::failed("set the base URL first"));
        assert!(job.running().is_none());
        assert_eq!(
            job.last().map(|line| line.message),
            Some("set the base URL first".to_owned())
        );
    }

    #[test]
    fn a_panicking_worker_clears_the_spinner_instead_of_hanging() {
        let job: AsyncJob<String> = AsyncJob::new();
        job.start("boom", || panic!("worker panic"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && job.running().is_some() {
            job.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(job.running().is_none(), "the spinner must not hang");
        assert!(job.last().is_none());
    }
}
