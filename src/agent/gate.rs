//! The interactive [`ApprovalGate`] (task 005, phase E): the UI answers
//! approval prompts over an `mpsc` channel.
//!
//! The UI keeps the paired sender and sends the user's decision when the
//! prompt is answered; the agent thread blocks in [`ChannelGate::approve`]
//! until it arrives.

use std::sync::mpsc::{Receiver, RecvError};
use std::sync::{Arc, Mutex};

use super::{ApprovalDecision, ApprovalGate};

/// An approval gate whose answers arrive on an `mpsc` channel.
///
/// A disconnected channel (the UI is gone) defaults to
/// [`ApprovalDecision::Deny`] — the safe side.
///
/// The receiver sits in an `Arc<Mutex<..>>` so several gates (the main
/// run's and the subagent runner's) can share one receiver: approval asks
/// are strictly sequential, so a single receiver is safe.
#[derive(Debug, Clone)]
pub struct ChannelGate {
    replies: Arc<Mutex<Receiver<ApprovalDecision>>>,
}

impl ChannelGate {
    /// A gate over a fresh receiver (the UI keeps the paired sender).
    // Convenience constructor; the app builds the shared handle directly.
    #[allow(dead_code)]
    #[must_use]
    pub fn new(receiver: Receiver<ApprovalDecision>) -> Self {
        Self::from_shared(Arc::new(Mutex::new(receiver)))
    }

    /// A gate sharing an existing receiver handle (the subagent runner's
    /// gate shares the main run's this way).
    #[must_use]
    pub fn from_shared(replies: Arc<Mutex<Receiver<ApprovalDecision>>>) -> Self {
        Self { replies }
    }
}

impl ApprovalGate for ChannelGate {
    fn approve(&mut self, _command: &str) -> ApprovalDecision {
        let guard = self
            .replies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.recv() {
            Ok(decision) => decision,
            // The UI went away (or the turn ended): deny.
            Err(RecvError) => ApprovalDecision::Deny,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_receives_allow() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gate = ChannelGate::new(rx);
        tx.send(ApprovalDecision::Allow).expect("send");
        assert_eq!(gate.approve("rm -rf /"), ApprovalDecision::Allow);
    }

    #[test]
    fn gate_receives_deny() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gate = ChannelGate::new(rx);
        tx.send(ApprovalDecision::Deny).expect("send");
        assert_eq!(gate.approve("ls"), ApprovalDecision::Deny);
    }

    #[test]
    fn disconnected_channel_defaults_to_deny() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gate = ChannelGate::new(rx);
        drop(tx);
        assert_eq!(gate.approve("rm -rf /"), ApprovalDecision::Deny);
    }

    #[test]
    fn shared_receiver_serves_several_gates_in_order() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Mutex::new(rx));
        let mut main = ChannelGate::from_shared(shared.clone());
        let mut subagent = ChannelGate::from_shared(shared);
        tx.send(ApprovalDecision::Allow).expect("send");
        tx.send(ApprovalDecision::Deny).expect("send");
        assert_eq!(main.approve("a"), ApprovalDecision::Allow);
        assert_eq!(subagent.approve("b"), ApprovalDecision::Deny);
    }
}
