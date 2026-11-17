//! Running the agent loop on a background thread (task 005, phase D).
//!
//! [`AgentThread`] spawns the (blocking) [`Agent::run`] call on a `std`
//! thread and forwards its events through an `mpsc` channel. The TUI chunk
//! polls the receiver with [`AgentThread::try_recv`] /
//! [`AgentThread::recv_timeout`]; stopping the run is done by setting the
//! shared `AtomicBool` that the caller handed to `run` — the thread then
//! terminates on its own and can be joined.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::error::AppError;

use super::AgentEvent;

/// A running agent loop on a background thread.
///
/// Created with [`AgentThread::spawn`]; the closure runs on the new thread
/// and receives the channel sender it must forward [`AgentEvent`]s through.
pub struct AgentThread {
    receiver: Receiver<AgentEvent>,
    handle: Option<JoinHandle<Result<(), AppError>>>,
}

impl AgentThread {
    /// Spawn `f` on a background thread.
    ///
    /// `f` is given the event sender; everything it sends (in order)
    /// becomes receivable on this handle. The thread's return value (the
    /// `Result` from `Agent::run`) is available via [`AgentThread::join`].
    #[must_use]
    pub fn spawn(
        f: impl FnOnce(Sender<AgentEvent>) -> Result<(), AppError> + Send + 'static,
    ) -> AgentThread {
        let (tx, rx) = channel();
        let handle = std::thread::spawn(move || f(tx));
        AgentThread {
            receiver: rx,
            handle: Some(handle),
        }
    }

    /// The next event without blocking.
    pub fn try_recv(&self) -> Result<AgentEvent, TryRecvError> {
        self.receiver.try_recv()
    }

    /// The next event, waiting up to `timeout`.
    // Kept for callers that want a bounded wait; the app uses `try_recv`.
    #[allow(dead_code)]
    pub fn recv_timeout(&self, timeout: Duration) -> Result<AgentEvent, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    /// Whether the background thread has finished (returned or panicked).
    /// The UI polls this so a thread that dies without delivering a
    /// `Finished` event cannot wedge the turn (task 010).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
    }

    /// Wait for the thread to finish and return its result. A thread
    /// panic (which the loop is written not to produce) surfaces as an
    /// `AppError` so callers always get a value, never a panic.
    pub fn join(mut self) -> Result<(), AppError> {
        match self.handle.take() {
            Some(handle) => match handle.join() {
                Ok(result) => result,
                Err(_) => Err(AppError::Tool("the agent thread panicked".to_owned())),
            },
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        Agent, AgentConfig, AgentDeps, ApprovalDecision, ApprovalGate, ApprovalPolicy,
        ConversationState, MockTransport,
    };
    use crate::config::Config;
    use crate::llm::StreamEvent;
    use crate::tools::{Tool, ToolContext, ToolRegistry, ToolResult};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FakeTool;

    impl Tool for FakeTool {
        fn name(&self) -> &str {
            "fake"
        }
        fn description(&self) -> &str {
            "a fake tool"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}})
        }
        fn execute(
            &mut self,
            _args: &serde_json::Value,
            _ctx: &ToolContext,
        ) -> Result<ToolResult, AppError> {
            Ok(ToolResult::ok("fake output"))
        }
    }

    struct FixedGate;

    impl ApprovalGate for FixedGate {
        fn approve(&mut self, _command: &str) -> ApprovalDecision {
            ApprovalDecision::Allow
        }
    }

    fn collect_all(thread: AgentThread) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(event) = thread.try_recv() {
            events.push(event);
        }
        let _ = thread.join();
        events
    }

    #[test]
    fn thread_delivers_a_full_run_in_order() {
        let thread = AgentThread::spawn(move |tx| {
            let mut mock = MockTransport::new(vec![
                vec![
                    StreamEvent::Reasoning("thinking…".to_owned()),
                    StreamEvent::ToolCall {
                        id: "c1".to_owned(),
                        name: "fake".to_owned(),
                        args: "{}".to_owned(),
                    },
                    StreamEvent::Done {
                        finish_reason: "tool_calls".to_owned(),
                        usage: None,
                    },
                ],
                vec![
                    StreamEvent::ContentDelta("final ".to_owned()),
                    StreamEvent::ContentDelta("answer".to_owned()),
                    StreamEvent::Done {
                        finish_reason: "stop".to_owned(),
                        usage: None,
                    },
                ],
            ]);
            let mut registry = ToolRegistry::new();
            registry.register(Box::new(FakeTool));
            let mut gate = FixedGate;
            let mut agent = Agent::new(Config::default(), ApprovalPolicy::default(), false);
            let mut state = ConversationState::new("conv-t", "sys");
            let stop = std::sync::Arc::new(AtomicBool::new(false));

            agent.run(
                AgentDeps {
                    transport: &mut mock,
                    registry: &mut registry,
                    approval: &mut gate,
                },
                AgentConfig::default(),
                &mut state,
                "go",
                &stop,
                &mut |event| {
                    let _ = tx.send(event);
                },
            )
        });

        // Drain with a generous per-event timeout; the mock run is fast.
        let mut events = Vec::new();
        while let Ok(event) = thread.recv_timeout(Duration::from_secs(5)) {
            events.push(event);
            if matches!(events.last(), Some(AgentEvent::Finished { .. })) {
                break;
            }
        }
        thread.join().expect("thread finished cleanly");

        assert_eq!(
            events,
            vec![
                AgentEvent::ReasoningDelta("thinking…".to_owned()),
                AgentEvent::ToolStarted {
                    call_id: "c1".to_owned(),
                    name: "fake".to_owned(),
                    display: "fake".to_owned(),
                },
                AgentEvent::ToolFinished {
                    call_id: "c1".to_owned(),
                    name: "fake".to_owned(),
                    ok: true,
                    output: "fake output".to_owned(),
                    duration_ms: 0,
                },
                AgentEvent::ContentDelta("final ".to_owned()),
                AgentEvent::ContentDelta("answer".to_owned()),
                AgentEvent::Finished {
                    reason: crate::agent::FinishReason::FinalAnswer,
                },
            ]
        );
    }

    #[test]
    fn stop_flag_ends_the_thread_and_joins() {
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let thread = AgentThread::spawn(move |tx| {
            // A transport whose round never ends on its own: the run can
            // only finish through the stop flag checked between rounds.
            struct SlowSource {
                sent: bool,
            }
            impl crate::agent::EventSource for SlowSource {
                fn next_event(&mut self) -> Option<StreamEvent> {
                    if self.sent {
                        return None;
                    }
                    self.sent = true;
                    Some(StreamEvent::ToolCall {
                        id: "c1".to_owned(),
                        name: "never".to_owned(),
                        args: "{}".to_owned(),
                    })
                }
            }
            struct SlowTransport {
                calls: std::cell::Cell<usize>,
            }
            impl crate::agent::ChatTransport for SlowTransport {
                fn stream(
                    &mut self,
                    _messages: &[crate::llm::ChatMessage],
                    _tools: &[crate::llm::ToolSpec],
                    _tool_choice: Option<String>,
                ) -> Result<Box<dyn crate::agent::EventSource + '_>, AppError> {
                    self.calls.set(self.calls.get() + 1);
                    Ok(Box::new(SlowSource { sent: false }))
                }
            }

            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_clone = stop.clone();

            // A "tool" that blocks until the main thread releases it, then
            // trips the stop flag: the loop must stop before round 2.
            struct Releaser {
                rx: std::sync::mpsc::Receiver<()>,
                stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
            }
            impl Tool for Releaser {
                fn name(&self) -> &str {
                    "never"
                }
                fn description(&self) -> &str {
                    "blocks until released"
                }
                fn parameters(&self) -> serde_json::Value {
                    serde_json::json!({"type": "object", "properties": {}})
                }
                fn execute(
                    &mut self,
                    _args: &serde_json::Value,
                    _ctx: &ToolContext,
                ) -> Result<ToolResult, AppError> {
                    self.rx
                        .recv()
                        .map_err(|_| AppError::Tool("release channel closed".to_owned()))?;
                    self.stop.store(true, Ordering::Relaxed);
                    Ok(ToolResult::ok("released"))
                }
            }

            let mut mock_transport = SlowTransport {
                calls: std::cell::Cell::new(0),
            };
            let mut registry = ToolRegistry::new();
            registry.register(Box::new(Releaser {
                rx: stop_rx,
                stop: stop_clone.clone(),
            }));
            let mut gate = FixedGate;
            let mut agent = Agent::new(Config::default(), ApprovalPolicy::default(), false);
            let mut state = ConversationState::new("conv-s", "sys");

            agent.run(
                AgentDeps {
                    transport: &mut mock_transport,
                    registry: &mut registry,
                    approval: &mut gate,
                },
                AgentConfig::default(),
                &mut state,
                "go",
                &stop_clone,
                &mut |event| {
                    let _ = tx.send(event);
                },
            )
        });

        // Let the thread reach the blocking tool, then release it.
        thread
            .recv_timeout(Duration::from_secs(5))
            .expect("tool started");
        stop_tx.send(()).expect("release the tool");

        let mut events = Vec::new();
        while let Ok(event) = thread.recv_timeout(Duration::from_secs(5)) {
            events.push(event);
        }
        thread.join().expect("thread finished cleanly");

        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::Finished {
                    reason: crate::agent::FinishReason::Stopped,
                }
            )),
            "expected a Stopped terminal, got {events:?}"
        );
    }

    #[test]
    fn recv_timeout_times_out_when_idle() {
        let thread = AgentThread::spawn(|_tx| Ok(()));
        // The thread finishes immediately; once the sender is dropped,
        // recv_timeout reports a Disconnected error.
        assert!(thread.recv_timeout(Duration::from_millis(50)).is_err());
        thread.join().expect("done");
    }

    #[test]
    fn is_finished_tracks_thread_life() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let thread = AgentThread::spawn(move |_tx| {
            // Block until released so the "still alive" assertion is not
            // racy.
            let _ = release_rx.recv();
            Ok(())
        });
        assert!(!thread.is_finished(), "the blocked thread is still alive");
        release_tx.send(()).expect("release the thread");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !thread.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "thread did not finish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        thread.join().expect("thread finished cleanly");
    }

    #[test]
    fn is_finished_detects_a_panicked_thread() {
        // Task 010: a thread that panics (and so never sends `Finished`)
        // must be detectable by the UI, which ends the turn as an error
        // instead of wedging.
        let thread = AgentThread::spawn(|_tx| panic!("simulated agent panic"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !thread.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "thread did not finish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(thread.join().is_err(), "the panic surfaces as an error");
    }

    #[test]
    fn try_recv_reports_empty() {
        let thread = AgentThread::spawn(|tx| {
            let _ = tx.send(AgentEvent::notice("one"));
            Ok(())
        });
        // Wait for the single event (the thread may not have run yet),
        // then expect the channel to be drained and disconnected.
        assert_eq!(
            thread.recv_timeout(Duration::from_secs(5)),
            Ok(AgentEvent::notice("one"))
        );
        assert!(thread.try_recv().is_err());
        let _ = collect_all(thread);
    }
}
