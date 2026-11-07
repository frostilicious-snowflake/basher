//! Context management: the token-counted message buffer and the compression
//! view (task 005, phase G, DC-015).
//!
//! Design notes:
//!
//! - **Token counts are estimates.** [`estimate_tokens`] is a cheap
//!   heuristic (`max(words × 1.3, chars / 4)`, rounded up) — a proxy, not a
//!   tokenizer. A real tokenizer can replace it later without touching the
//!   buffer, which only stores the number.
//! - **The store keeps full fidelity.** [`ConversationBuffer`] is
//!   append-only and never mutates history. Compression happens in the
//!   *view*: [`compress_buffer`] is a pure function over the buffer that
//!   returns the request messages (what will actually be sent). The stored
//!   history stays intact for persistence (phase I persists the full log —
//!   it is the conversation record), and the view is deterministic given
//!   the buffer.
//! - **Wire validity is preserved.** A `tool` message must be paired with
//!   the assistant message echoing its call, so compression removes whole
//!   groups (an assistant tool-call echo and all of its tool results
//!   together), never one side of a pair.

use crate::llm::{ChatMessage, ChatRole, ToolCallRecord};

use super::ConversationState;

/// Soft compression threshold, as a fraction of the context size (per-mille).
const SOFT_PERMILLE: u64 = 600;
/// Hard compression threshold, as a fraction of the context size (per-mille).
const HARD_PERMILLE: u64 = 800;

/// The prefix of the compression marker message (tests and the UI can match
/// on it).
pub const COMPRESSION_MARKER_PREFIX: &str = "[context compressed]";

/// The placeholder content for a duplicate tool result (dedup pass).
pub const DUPLICATE_PLACEHOLDER: &str = "(duplicate of an earlier identical call)";

/// Estimate the token count of `text` with a cheap heuristic:
/// `max(words × 1.3, chars / 4)`, rounded up.
///
/// This is an *estimate*, not a tokenizer — it is stable, cheap, and good
/// enough for threshold decisions (a real tokenizer can arrive later with
/// the LLM integration). Empty text is 0.
#[must_use]
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let words = text.split_whitespace().count();
    // ceil(words * 1.3) in integer math.
    let word_estimate = (words * 13).div_ceil(10);
    // ceil(chars / 4) in integer math.
    let char_estimate = text.chars().count().div_ceil(4);
    word_estimate.max(char_estimate)
}

/// Estimate the token count of one chat message: its content plus, for an
/// assistant message, the name and raw arguments of each echoed tool call.
#[must_use]
pub fn estimate_message_tokens(message: &ChatMessage) -> usize {
    let mut tokens = estimate_tokens(&message.content);
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            tokens += estimate_tokens(&call.function.name);
            tokens += estimate_tokens(&call.function.arguments);
        }
    }
    tokens
}

/// An append-only message buffer with per-message token counts.
///
/// Backs [`ConversationState`]. The messages and their counts live in
/// parallel vectors (always the same length); nothing ever removes or
/// rewrites an entry. The compression view (see [`compress_buffer`]) is
/// computed from the buffer at assembly time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationBuffer {
    messages: Vec<ChatMessage>,
    /// The estimated token count of each stored message (see
    /// [`estimate_message_tokens`]), in the same order.
    counts: Vec<usize>,
}

impl ConversationBuffer {
    /// An empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A buffer built from existing wire messages, each with its token
    /// count computed. Compaction (task 022, DC-029) rebuilds the buffer
    /// from the kept tail this way — the only place a buffer is ever
    /// "rewound" (the discarded span lives on in the full-history
    /// sidecar, not in the buffer).
    #[must_use]
    pub fn from_messages(messages: Vec<ChatMessage>) -> Self {
        let counts = messages.iter().map(estimate_message_tokens).collect();
        Self { messages, counts }
    }

    /// Append a message built from its parts. Returns the computed token
    /// count.
    // Exercised by the tests (the loop pushes through the message
    // constructors on `ConversationState`).
    #[allow(dead_code)]
    pub fn push(
        &mut self,
        role: ChatRole,
        content: impl Into<String>,
        tool_call_id: Option<String>,
        tool_calls: Option<Vec<ToolCallRecord>>,
    ) -> usize {
        let message = ChatMessage {
            role,
            content: content.into(),
            tool_call_id,
            tool_calls,
        };
        self.push_message(message)
    }

    /// Append an existing wire message, computing its token count.
    /// Returns the computed token count.
    pub fn push_message(&mut self, message: ChatMessage) -> usize {
        let tokens = estimate_message_tokens(&message);
        self.messages.push(message);
        self.counts.push(tokens);
        tokens
    }

    /// The stored wire messages, in append order.
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// The number of stored messages.
    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Whether the buffer is empty.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// The wire message at `index`.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn message(&self, index: usize) -> &ChatMessage {
        &self.messages[index]
    }

    /// The stored token count of the message at `index`.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn token_count(&self, index: usize) -> usize {
        self.counts[index]
    }

    /// The sum of the stored per-message token counts.
    ///
    /// (The system prompt's and the rolling summary's counts are tracked
    /// separately by [`ConversationState`].)
    #[must_use]
    pub fn total_tokens(&self) -> usize {
        self.counts.iter().sum()
    }
}

/// The result of compressing one [`ConversationState`] into a request view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedView {
    /// The messages to send (system prompt + rolling summary included).
    pub messages: Vec<ChatMessage>,
    /// Whether anything was compressed (a notice should be emitted).
    pub compressed: bool,
    /// The total estimated tokens of the view — what will actually be sent.
    pub tokens: usize,
    /// How many history messages were folded into markers.
    pub removed_messages: usize,
    /// How many estimated tokens the view saves compared to sending the
    /// full history (markers and dedup placeholders included).
    pub removed_tokens: usize,
}

/// The soft threshold (in tokens) for a context size; `None` when the size
/// is unset (0) — an unset context size must never trigger compression.
#[must_use]
pub fn soft_threshold(context_size: u64) -> Option<u64> {
    (context_size != 0).then_some(context_size * SOFT_PERMILLE / 1000)
}

/// The hard threshold (in tokens) for a context size; `None` when unset.
// Exercised by the tests and reserved for the hard-threshold refinement
// (a later compression pass may act differently at the hard threshold).
#[allow(dead_code)]
#[must_use]
pub fn hard_threshold(context_size: u64) -> Option<u64> {
    (context_size != 0).then_some(context_size * HARD_PERMILLE / 1000)
}

/// The full token budget of a request: the system prompt, the rolling
/// summary (when present), and the full history.
// Exercised by the tests (and by `ConversationState::total_tokens`).
#[allow(dead_code)]
#[must_use]
pub fn full_token_total(state: &ConversationState) -> usize {
    let mut total = estimate_tokens(&state.system_prompt);
    if let Some(summary) = &state.rolling_summary {
        total += estimate_tokens(&format!("Summary of the earlier conversation: {summary}"));
    }
    total += state.buffer().total_tokens();
    total
}

/// Compress `state` into the request view that will be sent.
///
/// Pure and deterministic given the buffer: the stored history is never
/// mutated. When the total is at or above the soft threshold (~60% of the
/// context size), the compressible span is folded into marker messages;
/// below it, the view is the untouched history. `context_size == 0`
/// (unset) never compresses.
///
/// What is compressed (all of it, once eligible — at the hard threshold
/// ~80% compression is mandatory, and this same operation satisfies it; a
/// later refinement may summarize more aggressively there): old tool
/// outputs (always removed together with the assistant echo that carries
/// their calls, so the view stays wire-valid), and intermediate assistant
/// messages (reasoning / finished sub-task blocks) that are not part of
/// the latest turn.
///
/// What is never compressed: the system prompt (never in the buffer), user
/// messages, and the latest turn — the last user message and everything
/// after it (the current in-flight content).
///
/// Each maximal compressible span is replaced by a single `user`-role
/// marker message naming how many messages and ~how many tokens were
/// summarized away. In addition, a dedup pass (count-preserving) replaces
/// the output of repeated identical tool calls (same name + args) with a
/// short placeholder.
#[must_use]
pub fn compress_buffer(state: &ConversationState) -> CompressedView {
    let history = state.buffer();
    let system_tokens = estimate_tokens(&state.system_prompt);
    let summary_tokens = state
        .rolling_summary
        .as_ref()
        .map(|s| estimate_tokens(&format!("Summary of the earlier conversation: {s}")))
        .unwrap_or(0);

    let total = system_tokens + summary_tokens + history.total_tokens();
    // No compression: the view is system + summary + the full history.
    let unchanged = CompressedView {
        messages: view_messages(state, history),
        compressed: false,
        tokens: total,
        removed_messages: 0,
        removed_tokens: 0,
    };

    let Some(soft) = soft_threshold(state.context_size) else {
        return unchanged;
    };
    if total < soft as usize {
        return unchanged;
    }

    // Compression is eligible (and, at the hard threshold, mandatory).
    let original_tokens: usize = history.messages().iter().map(estimate_message_tokens).sum();
    let mut view = view_messages(state, history);
    dedup_tool_outputs(&mut view);

    // The protected tail: the last user message and everything after it.
    let Some(tail) = view.iter().rposition(|m| {
        m.role == ChatRole::User && !m.content.starts_with(COMPRESSION_MARKER_PREFIX)
    }) else {
        // No user message at all: nothing compressible, nothing protected.
        let tokens = view_tokens(&view) + system_tokens + summary_tokens;
        return CompressedView {
            messages: view,
            compressed: false,
            tokens,
            removed_messages: 0,
            removed_tokens: 0,
        };
    };

    let mut compressed: Vec<ChatMessage> = Vec::with_capacity(tail + 2);
    let mut removed_messages = 0usize;
    let mut i = 0usize;
    while i < tail {
        // The end (exclusive) of the compressible unit starting at `i`:
        // a tool-call echo and all of its tool results form one
        // wire-valid group; a plain assistant message is a unit of one.
        let unit_end = match view[i].role {
            ChatRole::Assistant if view[i].tool_calls.is_some() => {
                let mut end = i + 1;
                while end < tail && view[end].role == ChatRole::Tool {
                    end += 1;
                }
                end
            }
            ChatRole::Assistant => i + 1,
            // User messages are never compressed; a lone tool message
            // (no visible echo) must stay — removing it would break the
            // pairing with its call.
            _ => {
                compressed.push(view[i].clone());
                i += 1;
                continue;
            }
        };

        // Extend over consecutive compressible units: one maximal span
        // becomes one marker.
        let mut span_end = unit_end;
        while span_end < tail && view[span_end].role == ChatRole::Assistant {
            let next_end = if view[span_end].tool_calls.is_some() {
                let mut end = span_end + 1;
                while end < tail && view[end].role == ChatRole::Tool {
                    end += 1;
                }
                end
            } else {
                span_end + 1
            };
            span_end = next_end;
        }

        let span_tokens: usize = view[i..span_end].iter().map(estimate_message_tokens).sum();
        removed_messages += span_end - i;
        compressed.push(marker(span_end - i, span_tokens));
        i = span_end;
    }
    compressed.extend_from_slice(&view[tail..]);

    let kept_tokens: usize = compressed
        .iter()
        .filter(|m| !m.content.starts_with(COMPRESSION_MARKER_PREFIX))
        .map(estimate_message_tokens)
        .sum();
    let marker_tokens = removed_tokens_of_markers(&compressed);

    CompressedView {
        messages: compressed,
        compressed: removed_messages > 0,
        tokens: kept_tokens + marker_tokens + system_tokens + summary_tokens,
        removed_messages,
        removed_tokens: original_tokens.saturating_sub(kept_tokens),
    }
}

/// The 3-tuple entry point over [`compress_buffer`]: the view messages,
/// whether anything was compressed, and the view's total token count.
// Part of the context-management API (exercised by the tests); `assemble`
// uses the richer struct form.
#[allow(dead_code)]
#[must_use]
pub fn compress_view(state: &ConversationState) -> (Vec<ChatMessage>, bool, usize) {
    let view = compress_buffer(state);
    (view.messages, view.compressed, view.tokens)
}

/// System prompt + rolling summary + the history messages.
fn view_messages(state: &ConversationState, history: &ConversationBuffer) -> Vec<ChatMessage> {
    let mut messages = Vec::with_capacity(2 + history.len());
    messages.push(ChatMessage::system(&state.system_prompt));
    if let Some(summary) = &state.rolling_summary {
        messages.push(ChatMessage::user(format!(
            "Summary of the earlier conversation: {summary}"
        )));
    }
    messages.extend(history.messages().iter().cloned());
    messages
}

/// The sum of the estimated tokens of the messages in a view.
fn view_tokens(view: &[ChatMessage]) -> usize {
    view.iter().map(estimate_message_tokens).sum()
}

/// The estimated tokens carried by the marker messages of a view.
fn removed_tokens_of_markers(view: &[ChatMessage]) -> usize {
    view.iter()
        .filter(|m| m.content.starts_with(COMPRESSION_MARKER_PREFIX))
        .map(estimate_message_tokens)
        .sum()
}

/// The compression marker replacing one compressible span.
fn marker(messages: usize, tokens: usize) -> ChatMessage {
    ChatMessage::user(format!(
        "{COMPRESSION_MARKER_PREFIX} earlier tool outputs and intermediate reasoning were \
         summarized away ({messages} messages, ~{tokens} tokens)"
    ))
}

/// The (name, args) key of one tool call.
type CallKey = (String, String);

/// Count-preserving dedup: a tool result whose call (same name + same args)
/// already appeared earlier in the view gets a short placeholder instead of
/// its full output. Message count and wire pairing are unchanged.
fn dedup_tool_outputs(view: &mut [ChatMessage]) {
    let mut call_keys: Vec<(String, CallKey)> = Vec::new();
    let mut seen: Vec<CallKey> = Vec::new();
    for message in view.iter_mut() {
        match message.role {
            ChatRole::Assistant => {
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        call_keys.push((
                            call.id.clone(),
                            (call.function.name.clone(), call.function.arguments.clone()),
                        ));
                    }
                }
            }
            ChatRole::Tool => {
                let Some(id) = message.tool_call_id.clone() else {
                    continue;
                };
                let Some(key) = call_keys
                    .iter()
                    .find(|(call_id, _)| *call_id == id)
                    .map(|(_, key)| key.clone())
                else {
                    continue;
                };
                if !seen.contains(&key) {
                    seen.push(key);
                } else {
                    message.content = DUPLICATE_PLACEHOLDER.to_owned();
                }
            }
            ChatRole::System | ChatRole::User => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRecord;

    fn state_with(context_size: u64, messages: Vec<ChatMessage>) -> ConversationState {
        let mut state =
            ConversationState::new("conv-test", "You are Basher.").with_context_size(context_size);
        for message in messages {
            state.push_message(message);
        }
        state
    }

    fn echo(call_id: &str, name: &str, args: &str) -> ChatMessage {
        ChatMessage::assistant_with_tool_calls(
            "",
            vec![ToolCallRecord::function(call_id, name, args)],
        )
    }

    /// ~400-char tool output (a big blob by test standards).
    fn big_output() -> String {
        "x".repeat(400)
    }

    #[test]
    fn estimate_tokens_empty_is_zero() {
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn estimate_tokens_matches_the_documented_formula() {
        for text in [
            "",
            "a",
            "hello world",
            "   spaced    out   ",
            "the quick brown fox jumps over the lazy dog",
            &"word ".repeat(1000),
            &"äöüß-unicode-çà".repeat(50),
        ] {
            let words = text.split_whitespace().count() as f64;
            let chars = text.chars().count() as f64;
            let expected = (words * 1.3).ceil().max((chars / 4.0).ceil()) as usize;
            assert_eq!(
                estimate_tokens(text),
                expected,
                "formula mismatch for {text:?}"
            );
        }
    }

    #[test]
    fn estimate_tokens_is_monotonic() {
        let base = "the quick brown fox";
        let additions = [
            "",
            " jumps",
            " over the lazy dog",
            " and a very long extra clause",
            "×42",
        ];
        let mut previous = estimate_tokens(base);
        let mut text = base.to_owned();
        for addition in additions {
            text.push_str(addition);
            let current = estimate_tokens(&text);
            assert!(
                current >= previous,
                "estimate decreased: {previous} → {current}"
            );
            previous = current;
        }
    }

    #[test]
    fn buffer_push_tracks_counts_and_total() {
        let mut buffer = ConversationBuffer::new();
        assert!(buffer.is_empty());
        let first = buffer.push_message(ChatMessage::user("hello there"));
        let second = buffer.push_message(ChatMessage::tool("c1", "abc def"));
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.message(0), &ChatMessage::user("hello there"));
        assert_eq!(buffer.token_count(0), first);
        assert_eq!(buffer.token_count(1), second);
        assert_eq!(buffer.total_tokens(), first + second);
        assert_eq!(first, estimate_tokens("hello there"));
    }

    #[test]
    fn buffer_push_from_parts_computes_the_count() {
        let mut buffer = ConversationBuffer::new();
        let tokens = buffer.push(ChatRole::Tool, "tool output", Some("c9".to_owned()), None);
        assert_eq!(buffer.message(0).tool_call_id.as_deref(), Some("c9"));
        assert_eq!(tokens, estimate_tokens("tool output"));
    }

    #[test]
    fn compress_below_soft_returns_the_untouched_history() {
        let state = state_with(
            1000,
            vec![
                ChatMessage::user("old question"),
                echo("c1", "read_file", r#"{"path":"a"}"#),
                ChatMessage::tool("c1", big_output()),
            ],
        );
        let view = compress_buffer(&state);
        assert!(!view.compressed);
        assert_eq!(view.removed_messages, 0);
        assert_eq!(view.removed_tokens, 0);
        // System + the full history, untouched.
        assert_eq!(view.messages.len(), 4);
        assert_eq!(view.messages[2].role, ChatRole::Assistant);
        assert_eq!(view.messages[3].content, big_output());
    }

    #[test]
    fn compress_above_hard_replaces_old_tool_outputs_and_keeps_users_and_tail() {
        // context_size 200 → soft 120, hard 160. The seeded history blows
        // well past the hard threshold.
        let state = state_with(
            200,
            vec![
                ChatMessage::user("old question"),
                echo("c1", "read_file", r#"{"path":"a"}"#),
                ChatMessage::tool("c1", "x".repeat(600)),
                ChatMessage::assistant("earlier final answer"),
                ChatMessage::user("the new question"),
                echo("c2", "read_file", r#"{"path":"b"}"#),
                ChatMessage::tool("c2", "tail output"),
            ],
        );
        assert!(full_token_total(&state) >= hard_threshold(200).unwrap() as usize);

        let view = compress_buffer(&state);
        assert!(view.compressed);

        // The old span (echo + tool result + old answer) is one marker.
        let marker_positions: Vec<usize> = view
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.content.starts_with(COMPRESSION_MARKER_PREFIX))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(marker_positions, vec![2]);
        let marker = &view.messages[2];
        assert_eq!(marker.role, ChatRole::User);
        assert!(
            marker.content.contains("3 messages"),
            "marker: {}",
            marker.content
        );

        // User messages survive verbatim, in order.
        let users: Vec<&str> = view
            .messages
            .iter()
            .filter(|m| {
                m.role == ChatRole::User && !m.content.starts_with(COMPRESSION_MARKER_PREFIX)
            })
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(users, vec!["old question", "the new question"]);

        // The latest turn (last user message + everything after) is intact.
        assert_eq!(view.messages[3], ChatMessage::user("the new question"));
        assert_eq!(view.messages[4].tool_calls.as_ref().map(Vec::len), Some(1));
        assert_eq!(view.messages[5], ChatMessage::tool("c2", "tail output"));
        assert_eq!(view.messages.len(), 6);
    }

    #[test]
    fn compress_keeps_the_view_wire_valid() {
        // After compression, every tool message's echo is present in the
        // view (no orphaned tool results).
        let state = state_with(
            100,
            vec![
                ChatMessage::user("one"),
                echo("a", "t", "{}"),
                ChatMessage::tool("a", big_output()),
                ChatMessage::user("two"),
                echo("b", "t", "{}"),
                ChatMessage::tool("b", big_output()),
                ChatMessage::assistant("done two"),
                ChatMessage::user("three"),
            ],
        );
        let view = compress_buffer(&state);
        let echoes: Vec<String> = view
            .messages
            .iter()
            .flat_map(|m| m.tool_calls.as_deref().into_iter().flatten())
            .map(|c| c.id.clone())
            .collect();
        for message in &view.messages {
            if message.role == ChatRole::Tool {
                let id = message.tool_call_id.clone().unwrap_or_default();
                assert!(echoes.contains(&id), "orphaned tool message: {message:?}");
            }
        }
    }

    #[test]
    fn compress_context_size_zero_never_compresses() {
        let state = state_with(
            0,
            vec![
                ChatMessage::user("old"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", "y".repeat(10_000)),
                ChatMessage::user("new"),
            ],
        );
        let view = compress_buffer(&state);
        assert!(!view.compressed);
        assert_eq!(view.messages.len(), 5); // system + 4, untouched
        assert!(view
            .messages
            .iter()
            .all(|m| !m.content.starts_with(COMPRESSION_MARKER_PREFIX)));
    }

    #[test]
    fn compress_marker_names_the_span_size() {
        let state = state_with(
            100,
            vec![
                ChatMessage::user("old"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", big_output()),
                ChatMessage::user("new"),
            ],
        );
        let view = compress_buffer(&state);
        assert!(view.compressed);
        let marker = view
            .messages
            .iter()
            .find(|m| m.content.starts_with(COMPRESSION_MARKER_PREFIX))
            .expect("a marker is present");
        // The span was the echo + the tool result.
        assert!(
            marker.content.contains("2 messages"),
            "marker: {}",
            marker.content
        );
        assert!(marker.content.contains("~"), "marker: {}", marker.content);
        assert!(view.removed_messages >= 2);
    }

    #[test]
    fn compress_shrinks_the_token_total() {
        let state = state_with(
            100,
            vec![
                ChatMessage::user("old"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", big_output()),
                ChatMessage::user("new"),
            ],
        );
        let full = full_token_total(&state);
        let view = compress_buffer(&state);
        assert!(
            view.tokens < full,
            "view {} should be < full {full}",
            view.tokens
        );
        assert!(view.removed_tokens > 0);
    }

    #[test]
    fn dedup_collapses_repeated_identical_calls() {
        // The repeated calls sit in the latest turn (the protected tail,
        // which is never compressed) so the dedup is directly observable;
        // the old turn's big output pushes the total past the soft
        // threshold so the view pass runs at all.
        let state = state_with(
            100,
            vec![
                ChatMessage::user("old"),
                echo("c1", "read_file", r#"{"path":"z"}"#),
                ChatMessage::tool("c1", "x".repeat(600)),
                ChatMessage::user("new"),
                echo("d1", "read_file", r#"{"path":"a"}"#),
                ChatMessage::tool("d1", "out one"),
                echo("d2", "read_file", r#"{"path":"a"}"#),
                ChatMessage::tool("d2", "out two"),
            ],
        );
        let view = compress_buffer(&state);
        assert!(view.compressed); // the old span is compressed too
        let tool_contents: Vec<&str> = view
            .messages
            .iter()
            .filter(|m| m.role == ChatRole::Tool)
            .map(|m| m.content.as_str())
            .collect();
        // The first identical call keeps its output; the duplicate is
        // collapsed to the placeholder.
        assert_eq!(tool_contents, vec!["out one", DUPLICATE_PLACEHOLDER]);
    }

    #[test]
    fn dedup_does_not_run_below_the_soft_threshold() {
        let state = state_with(
            10_000,
            vec![
                ChatMessage::user("q"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", "out"),
                echo("c2", "t", "{}"),
                ChatMessage::tool("c2", "out"),
            ],
        );
        let view = compress_buffer(&state);
        assert!(!view.compressed);
        let tool_contents: Vec<&str> = view
            .messages
            .iter()
            .filter(|m| m.role == ChatRole::Tool)
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(tool_contents, vec!["out", "out"]);
    }

    #[test]
    fn compress_view_tuple_matches_the_struct() {
        let state = state_with(
            100,
            vec![
                ChatMessage::user("old"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", big_output()),
                ChatMessage::user("new"),
            ],
        );
        let (messages, compressed, tokens) = compress_view(&state);
        let view = compress_buffer(&state);
        assert_eq!(messages, view.messages);
        assert_eq!(compressed, view.compressed);
        assert_eq!(tokens, view.tokens);
    }

    #[test]
    fn compress_is_deterministic_given_the_buffer() {
        let state = state_with(
            100,
            vec![
                ChatMessage::user("old"),
                echo("c1", "t", "{}"),
                ChatMessage::tool("c1", big_output()),
                ChatMessage::user("new"),
            ],
        );
        assert_eq!(compress_buffer(&state), compress_buffer(&state));
    }

    #[test]
    fn rolling_summary_counts_into_the_total() {
        let summary_text = "Summary of the earlier conversation: a summary of earlier turns";
        let mut state = state_with(1000, vec![ChatMessage::user("hello world foo bar")]);
        let without_summary = full_token_total(&state);
        state.rolling_summary = Some("a summary of earlier turns".to_owned());
        let (messages, _, tokens) = compress_view(&state);
        assert_eq!(messages[1], ChatMessage::user(summary_text));
        // The summary's tokens are part of the (uncompressed) total.
        assert_eq!(tokens, without_summary + estimate_tokens(summary_text));
        assert_eq!(full_token_total(&state), tokens);
    }

    #[test]
    fn thresholds_follow_the_documented_percentages() {
        assert_eq!(soft_threshold(1000), Some(600));
        assert_eq!(hard_threshold(1000), Some(800));
        assert_eq!(soft_threshold(0), None);
        assert_eq!(hard_threshold(0), None);
        // Rounding down for odd sizes (per-mille integer math).
        assert_eq!(soft_threshold(101), Some(60));
        assert_eq!(hard_threshold(101), Some(80));
    }

    #[test]
    fn no_user_message_means_nothing_is_compressed() {
        let state = state_with(
            100,
            vec![echo("c1", "t", "{}"), ChatMessage::tool("c1", big_output())],
        );
        let view = compress_buffer(&state);
        assert!(!view.compressed);
        assert_eq!(view.messages.len(), 3);
    }
}
