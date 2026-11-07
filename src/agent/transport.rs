//! The LLM abstraction the agent loop depends on (task 005, phase D).
//!
//! The loop talks to models exclusively through [`ChatTransport`], so tests
//! can substitute [`MockTransport`] (scripted rounds + recorded requests)
//! for the real [`LlmTransport`] (which adapts [`crate::llm::LlmClient`]'s
//! streaming `ChatStream` to an [`EventSource`]).

#[cfg(test)]
use std::collections::VecDeque;

use crate::error::AppError;
use crate::llm::{ChatMessage, ChatStream, LlmClient, StreamEvent, ToolSpec};

/// A one-shot source of streaming events for one model round. A round ends
/// when `next_event` returns `None` (the `Done` event is a marker the loop
/// may ignore).
pub trait EventSource {
    /// The next event, or `None` when the round's stream is exhausted.
    fn next_event(&mut self) -> Option<StreamEvent>;
}

/// A one-call-at-a-time handle to a chat model. The loop calls `stream` once
/// per round; the returned source is consumed to exhaustion.
pub trait ChatTransport {
    /// Open a streaming round with `messages` and `tools` (`tool_choice`
    /// `None` means "the model decides").
    fn stream(
        &mut self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tool_choice: Option<String>,
    ) -> Result<Box<dyn EventSource + '_>, AppError>;
}

/// The real transport: adapts [`LlmClient::chat_stream`] to
/// [`ChatTransport`].
#[derive(Debug, Clone)]
pub struct LlmTransport {
    client: LlmClient,
}

impl LlmTransport {
    /// Wrap a client (already configured with an endpoint, key and model).
    #[must_use]
    pub fn new(client: LlmClient) -> Self {
        Self { client }
    }
}

/// An [`EventSource`] over a live [`ChatStream`].
struct LlmEventSource {
    stream: ChatStream,
}

impl EventSource for LlmEventSource {
    fn next_event(&mut self) -> Option<StreamEvent> {
        self.stream.next()
    }
}

impl ChatTransport for LlmTransport {
    fn stream(
        &mut self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tool_choice: Option<String>,
    ) -> Result<Box<dyn EventSource + '_>, AppError> {
        let stream = self.client.chat_stream(messages, tools, tool_choice)?;
        Ok(Box::new(LlmEventSource { stream }))
    }
}

// Test-only mock transport (used by the agent's unit tests).
#[cfg(test)]
/// A snapshot of one request the mock received (for assertions).
#[derive(Debug, Clone, PartialEq)]
pub struct MockRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: Option<String>,
}

/// A scripted [`ChatTransport`] for tests.
///
/// Each call to `stream` pops the next scripted round (a vector of
/// [`StreamEvent`]s, usually ending in `Done`) and records a snapshot of the
/// request it received. A call beyond the script is an error ("mock
/// exhausted") so an unexpected extra round fails loudly.
#[cfg(test)]
#[derive(Debug)]
pub struct MockTransport {
    rounds: VecDeque<Vec<StreamEvent>>,
    requests: Vec<MockRequest>,
}

#[cfg(test)]
impl MockTransport {
    /// A mock whose `stream` calls return `rounds` in order.
    #[must_use]
    pub fn new(rounds: Vec<Vec<StreamEvent>>) -> Self {
        Self {
            rounds: rounds.into(),
            requests: Vec::new(),
        }
    }

    /// Append one scripted round.
    pub fn push_round(&mut self, events: Vec<StreamEvent>) {
        self.rounds.push_back(events);
    }

    /// The requests `stream` received, in order.
    #[must_use]
    pub fn record(&self) -> &[MockRequest] {
        &self.requests
    }

    /// How many `stream` calls the mock served.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.requests.len()
    }
}

/// An [`EventSource`] that replays a fixed vector of events.
#[cfg(test)]
struct ScriptedSource {
    events: std::vec::IntoIter<StreamEvent>,
}

#[cfg(test)]
impl EventSource for ScriptedSource {
    fn next_event(&mut self) -> Option<StreamEvent> {
        self.events.next()
    }
}

#[cfg(test)]
impl ChatTransport for MockTransport {
    fn stream(
        &mut self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tool_choice: Option<String>,
    ) -> Result<Box<dyn EventSource + '_>, AppError> {
        self.requests.push(MockRequest {
            messages: messages.to_vec(),
            tools: tools.to_vec(),
            tool_choice,
        });
        let Some(round) = self.rounds.pop_front() else {
            return Err(AppError::Llm(format!(
                "mock exhausted: {} scripted round(s), but stream was called {} times",
                self.rounds.len(),
                self.requests.len()
            )));
        };
        Ok(Box::new(ScriptedSource {
            events: round.into_iter(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_replays_rounds_in_order() {
        let mut mock = MockTransport::new(vec![
            vec![StreamEvent::ContentDelta("one".to_owned())],
            vec![StreamEvent::ContentDelta("two".to_owned())],
        ]);

        {
            let mut first = mock.stream(&[], &[], None).expect("first round");
            assert_eq!(
                first.next_event(),
                Some(StreamEvent::ContentDelta("one".to_owned()))
            );
            assert_eq!(first.next_event(), None);
        }

        let mut second = mock.stream(&[], &[], None).expect("second round");
        assert_eq!(
            second.next_event(),
            Some(StreamEvent::ContentDelta("two".to_owned()))
        );
        assert_eq!(second.next_event(), None);
    }

    #[test]
    fn mock_records_requests() {
        let messages = vec![ChatMessage::user("hi")];
        let tools = vec![ToolSpec::function("t", "d", serde_json::json!({}))];
        let mut mock = MockTransport::new(vec![vec![StreamEvent::Done {
            finish_reason: "stop".to_owned(),
            usage: None,
        }]]);

        mock.stream(&messages, &tools, Some("auto".to_owned()))
            .expect("stream");

        let record = mock.record();
        assert_eq!(record.len(), 1);
        assert_eq!(record[0].messages, messages);
        assert_eq!(record[0].tools, tools);
        assert_eq!(record[0].tool_choice.as_deref(), Some("auto"));
        assert_eq!(mock.call_count(), 1);
    }

    #[test]
    fn mock_exhaustion_is_an_error() {
        let mut mock = MockTransport::new(Vec::new());
        let err = match mock.stream(&[], &[], None) {
            Ok(_) => panic!("expected exhaustion to be an error"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("mock exhausted"));
    }

    #[test]
    fn mock_push_round_extends_the_script() {
        let mut mock = MockTransport::new(Vec::new());
        mock.push_round(vec![StreamEvent::ContentDelta("late".to_owned())]);
        let mut source = mock.stream(&[], &[], None).expect("stream");
        assert_eq!(
            source.next_event(),
            Some(StreamEvent::ContentDelta("late".to_owned()))
        );
    }
}
