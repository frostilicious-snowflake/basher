//! Context compaction (task 022, DC-029).
//!
//! When a conversation's full token total crosses the auto threshold
//! (~70% of the configured context size), the *next turn start* folds
//! the oldest turns into a short LLM summary: the summary replaces the
//! oldest messages in the buffer, the most recent K exchanges stay
//! verbatim, and the summary is carried in the state's rolling-summary
//! slot (which the assembly point already includes ahead of the
//! history).
//!
//! Design notes:
//!
//! - **Between turns only.** Nothing compacts mid-turn; the check runs
//!   once per turn start, before the agent loop.
//! - **Hysteresis.** The trigger remembers the usage at the last
//!   successful compaction ([`ConversationState::last_compacted_tokens`])
//!   and only fires again once usage strictly exceeds it — a compacted
//!   conversation must not re-fire on the very next turn.
//! - **Unset never compacts.** `context_size == 0` disables the trigger
//!   entirely.
//! - **Failure is non-blocking.** A failed summary call leaves the state
//!   untouched (nothing is mutated before the call succeeds); the turn
//!   proceeds and the trigger retries on the next crossing.
//! - **The system prompt is never in the buffer**, so it can never be
//!   dropped or duplicated; the replacement cut lands on a user-message
//!   boundary, so the kept tail stays wire-valid.
//! - **The full history is preserved on disk**: the caller appends the
//!   replaced span to the session's full-history sidecar (see
//!   [`crate::ai::persistence::append_full_history`]).

use crate::agent::context::{estimate_message_tokens, ConversationBuffer};
use crate::agent::ConversationState;
use crate::error::AppError;
use crate::llm::{ChatMessage, ChatRole, LlmClient};

/// The auto-compaction threshold, as a fraction of the context size
/// (per-mille): 70%.
pub const AUTO_PERMILLE: u64 = 700;

/// How many of the most recent exchanges (a user message and everything
/// up to the next one) stay verbatim after a compaction.
pub const DEFAULT_KEEP_TURNS: usize = 4;

/// The minimum estimated tokens of the replaced span: below this, the
/// compaction saves almost nothing and is not worth a model call.
pub const MIN_REPLACED_TOKENS: usize = 256;

/// The maximum tokens the summary call may generate.
pub const SUMMARY_MAX_TOKENS: u32 = 1024;
/// The temperature of the summary call (factual, not creative).
pub const SUMMARY_TEMPERATURE: f32 = 0.2;
/// Long message contents are capped at this many characters in the
/// transcript the summary call sees.
const TRANSCRIPT_CHAR_CAP: usize = 1500;
/// The gist cap in characters (the transcript line stays one line).
const GIST_MAX_CHARS: usize = 90;

/// The auto threshold (in tokens) for a context size; `None` when the
/// size is unset (0) — an unset context size never compacts.
#[must_use]
pub fn auto_threshold(context_size: u64) -> Option<u64> {
    (context_size != 0).then_some(context_size * AUTO_PERMILLE / 1000)
}

/// The full token total of `state` (system + rolling summary + buffer)
/// as a `u64` — the trigger's "usage".
#[must_use]
pub fn usage(state: &ConversationState) -> u64 {
    state.total_tokens() as u64
}

/// Whether the auto trigger is due: usage has crossed the auto threshold
/// AND strictly exceeds the usage recorded at the last successful
/// compaction (the hysteresis). Never due when the context size is
/// unset (0).
#[must_use]
pub fn is_due(state: &ConversationState) -> bool {
    let Some(threshold) = auto_threshold(state.context_size) else {
        return false;
    };
    let current = usage(state);
    current >= threshold && current > state.last_compacted_tokens
}

/// A computed compaction: which messages get replaced by the summary and
/// by how much.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionPlan {
    /// The buffer index where the kept tail starts (always a user-message
    /// boundary, so the tail stays wire-valid).
    pub cut: usize,
    /// The replaced messages (`buffer[0..cut]`), in order.
    pub replaced: Vec<ChatMessage>,
    /// The estimated tokens of the replaced span.
    pub replaced_tokens: usize,
}

/// Compute the compaction plan for `state`, keeping the most recent
/// `keep_turns` exchanges verbatim.
///
/// `None` when: the context size is unset, there are at most
/// `keep_turns` exchanges (nothing older to fold), the cut would be 0,
/// or the replaced span is too small to be worth a model call.
#[must_use]
pub fn plan(state: &ConversationState, keep_turns: usize) -> Option<CompactionPlan> {
    if state.context_size == 0 {
        return None;
    }
    let messages = state.messages();
    let user_idx: Vec<usize> = (0..messages.len())
        .filter(|&i| messages[i].role == ChatRole::User)
        .collect();
    // The kept tail starts at the user message that opens the
    // `keep_turns`-th-from-last exchange; everything before it is
    // replaced.
    if user_idx.len() <= keep_turns {
        return None;
    }
    let cut = user_idx[user_idx.len() - keep_turns];
    if cut == 0 {
        return None;
    }
    let replaced_tokens: usize = messages[..cut].iter().map(estimate_message_tokens).sum();
    if replaced_tokens < MIN_REPLACED_TOKENS {
        return None;
    }
    Some(CompactionPlan {
        cut,
        replaced: messages[..cut].to_vec(),
        replaced_tokens,
    })
}

/// The system instruction of the summary call.
pub const SUMMARY_INSTRUCTION: &str = "You compact the conversation history of a terminal assistant so it can continue with a much smaller context.\n\
Write a dense, factual summary of the conversation below.\n\
Keep: goals and decisions, file paths, commands run and their outcomes, errors and fixes, open questions, and the state of any in-progress work.\n\
Drop: pleasantries, repeated tool noise, and anything fully superseded.\n\
The FIRST LINE must be a one-sentence gist of the whole conversation (max ~20 words). The rest is the summary body (max ~400 words). No preamble.";

/// Cap a transcript piece at [`TRANSCRIPT_CHAR_CAP`] characters.
fn cap(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= TRANSCRIPT_CHAR_CAP {
        return text.to_owned();
    }
    let cut: String = text.chars().take(TRANSCRIPT_CHAR_CAP).collect();
    format!("{cut}…[truncated]")
}

/// The chat messages of the summary call: the instruction plus one user
/// message carrying the transcript of the replaced span (user, assistant
/// and tool lines, long contents capped). `steering` is the user's
/// optional focus note, appended to the transcript when non-empty.
#[must_use]
pub fn summary_messages(plan: &CompactionPlan, steering: Option<&str>) -> Vec<ChatMessage> {
    let mut transcript = String::new();
    for message in &plan.replaced {
        match message.role {
            ChatRole::User => {
                transcript.push_str(&format!("user: {}\n", cap(&message.content)));
            }
            ChatRole::Assistant => {
                transcript.push_str(&format!("assistant: {}\n", cap(&message.content)));
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        transcript.push_str(&format!(
                            "  -> tool_call {}({})\n",
                            call.function.name,
                            cap(&call.function.arguments)
                        ));
                    }
                }
            }
            ChatRole::Tool => {
                transcript.push_str(&format!(
                    "  tool result [{}]: {}\n",
                    message.tool_call_id.as_deref().unwrap_or("?"),
                    cap(&message.content)
                ));
            }
            ChatRole::System => {}
        }
    }
    let steering_line = steering
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\nThe user asked to focus the summary on: {s}"))
        .unwrap_or_default();
    vec![
        ChatMessage::system(SUMMARY_INSTRUCTION.to_owned()),
        ChatMessage::user(format!(
            "Conversation to summarize:\n\n{transcript}{steering_line}"
        )),
    ]
}

/// Apply a successful summary to `state`: the replaced span is dropped
/// from the buffer (the kept tail is rebuilt), the summary takes the
/// rolling-summary slot, and the hysteresis marker records the usage
/// BEFORE the compaction. Returns the `(before, after)` token totals.
pub fn apply(
    state: &mut ConversationState,
    plan: &CompactionPlan,
    summary: &str,
) -> (usize, usize) {
    let before = state.total_tokens();
    let tail: Vec<ChatMessage> = state.messages()[plan.cut..].to_vec();
    state.buffer = ConversationBuffer::from_messages(tail);
    state.rolling_summary = Some(summary.to_owned());
    state.last_compacted_tokens = before as u64;
    let after = state.total_tokens();
    (before, after)
}

/// The result of a successful compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionReport {
    /// The token total before the compaction.
    pub before: usize,
    /// The token total after the compaction.
    pub after: usize,
    /// The summary text (its first non-empty line is the gist).
    pub summary: String,
    /// The replaced messages (for the full-history sidecar).
    pub replaced: Vec<ChatMessage>,
}

/// The summary call itself: one non-streaming chat request. An empty
/// reply is an error (the caller then skips the compaction).
pub fn summarize(
    client: &LlmClient,
    plan: &CompactionPlan,
    steering: Option<&str>,
) -> Result<String, AppError> {
    let messages = summary_messages(plan, steering);
    let text = client.chat_generation(&messages, SUMMARY_MAX_TOKENS, SUMMARY_TEMPERATURE)?;
    if text.trim().is_empty() {
        return Err(AppError::Llm(
            crate::i18n::t("compaction-the-model-returned-an-empty-summary").to_owned(),
        ));
    }
    Ok(text.trim().to_owned())
}

/// Run a full compaction: plan, summary call, apply. On any failure the
/// state is untouched (the plan is computed and the summary fetched
/// before anything is mutated) and the error is returned — the caller
/// shows a notice and the trigger retries on the next crossing.
pub fn compact_state(
    client: &LlmClient,
    state: &mut ConversationState,
    keep_turns: usize,
    steering: Option<&str>,
) -> Result<CompactionReport, AppError> {
    let plan = plan(state, keep_turns)
        .ok_or_else(|| AppError::Llm("nothing to compact yet".to_owned()))?;
    let summary = summarize(client, &plan, steering)?;
    let (before, after) = apply(state, &plan, &summary);
    Ok(CompactionReport {
        before,
        after,
        summary,
        replaced: plan.replaced,
    })
}

/// The gist of a summary: its first non-empty line, trimmed and capped
/// at [`GIST_MAX_CHARS`] characters.
#[must_use]
pub fn gist(summary: &str) -> String {
    let line = summary
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if line.chars().count() <= GIST_MAX_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(GIST_MAX_CHARS).collect();
    format!("{cut}…")
}

/// A compact human rendering of a token count: `950` → `"950"`,
/// `14000` → `"14k"`, `1200` → `"1.2k"`.
#[must_use]
pub fn format_tokens(n: usize) -> String {
    if n >= 1000 {
        let k = n as f64 / 1000.0;
        let rounded = (k * 10.0).round() / 10.0;
        if rounded.fract().abs() < f64::EPSILON {
            format!("{rounded:.0}k")
        } else {
            format!("{rounded:.1}k")
        }
    } else {
        n.to_string()
    }
}

/// The transcript line for a completed compaction (task 022
/// requirement 2): `┆ context compacted 14k→1.2k tokens — "gist"`.
#[must_use]
pub fn compact_line_text(before: usize, after: usize, summary: &str) -> String {
    crate::i18n::ta(
        "compaction-context-compacted-tokens",
        &[
            ("arg1", format!("{}", format_tokens(before))),
            ("arg2", format!("{}", format_tokens(after))),
            ("arg3", format!("{}", gist(summary))),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCallRecord;

    /// One exchange: a user question, an assistant answer with a tool
    /// call, and the tool result. `words` of `text` keep the span above
    /// [`MIN_REPLACED_TOKENS`] when repeated.
    fn push_exchange(state: &mut ConversationState, text: &str) {
        state.push_user(text);
        state.push_assistant_with_tool_calls(
            "let me check",
            vec![ToolCallRecord::function(
                "c1",
                "run_command",
                r#"{"command":"ls"}"#,
            )],
        );
        state.push_tool("c1", text);
    }

    /// A conversation of `n` exchanges of ~30 words each (~40 tokens of
    /// user content + ~40 of tool output each, plus call overhead).
    fn state_with(n: usize, context_size: u64) -> ConversationState {
        let mut state = ConversationState::new("conv-c", "You are Basher. Be concise.")
            .with_context_size(context_size);
        for i in 0..n {
            let text = format!("question {i}: {}", "word ".repeat(30).trim());
            push_exchange(&mut state, &text);
        }
        state
    }

    #[test]
    fn auto_threshold_is_70_percent() {
        assert_eq!(auto_threshold(10_000), Some(7000));
        assert_eq!(auto_threshold(0), None);
    }

    #[test]
    fn unset_context_size_never_due() {
        let state = state_with(10, 0);
        assert!(!is_due(&state));
    }

    #[test]
    fn below_threshold_not_due() {
        // ~240 tokens per exchange; 2 exchanges ≈ 480 + system < 70% of
        // 10_000.
        let state = state_with(2, 10_000);
        assert!(!is_due(&state));
    }

    #[test]
    fn crossing_the_threshold_is_due() {
        // 60 exchanges × ~95 tokens ≈ 5.7k > 70% of 8_000 (5.6k).
        let state = state_with(60, 8_000);
        assert!(is_due(&state));
    }

    #[test]
    fn hysteresis_suppresses_refire_at_the_same_level() {
        let mut state = state_with(60, 8_000);
        assert!(is_due(&state));
        // Simulate a successful compaction: the marker records the
        // current usage.
        state.last_compacted_tokens = usage(&state);
        assert!(!is_due(&state));
    }

    #[test]
    fn hysteresis_refires_when_usage_grows_past_the_marker() {
        let mut state = state_with(60, 8_000);
        state.last_compacted_tokens = usage(&state);
        assert!(!is_due(&state));
        // More conversation pushes the usage strictly past the marker.
        push_exchange(&mut state, "more work to do");
        assert!(is_due(&state));
    }

    #[test]
    fn plan_keeps_the_last_k_exchanges_verbatim() {
        let state = state_with(8, 20_000);
        let plan = plan(&state, 4).expect("a plan");
        // The kept tail is 4 exchanges = 12 messages.
        let kept = state.len() - plan.cut;
        assert_eq!(kept, 12);
        // The cut lands on a user-message boundary (wire-valid tail).
        assert_eq!(state.messages()[plan.cut].role, ChatRole::User);
        // Every replaced message is accounted for.
        assert_eq!(plan.replaced, state.messages()[..plan.cut].to_vec());
        assert!(plan.replaced_tokens >= MIN_REPLACED_TOKENS);
    }

    #[test]
    fn plan_is_none_with_too_few_exchanges() {
        let state = state_with(4, 20_000);
        assert!(plan(&state, 4).is_none());
        let state = state_with(3, 20_000);
        assert!(plan(&state, 4).is_none());
    }

    #[test]
    fn plan_is_none_when_the_span_is_too_small() {
        let mut state = ConversationState::new("conv-s", "sp").with_context_size(20_000);
        // 5 tiny exchanges: more than K, but the replaced span is far
        // below MIN_REPLACED_TOKENS.
        for i in 0..5 {
            state.push_user(format!("q{i}"));
            state.push_assistant(format!("a{i}"));
        }
        assert!(plan(&state, 4).is_none());
    }

    #[test]
    fn plan_is_none_with_an_unset_context_size() {
        let state = state_with(8, 0);
        assert!(plan(&state, 4).is_none());
    }

    #[test]
    fn apply_replaces_the_span_and_keeps_the_system_prompt() {
        let mut state = state_with(8, 20_000);
        let plan = plan(&state, 4).expect("a plan");
        let system = state.system_prompt.clone();
        let kept: Vec<ChatMessage> = state.messages()[plan.cut..].to_vec();
        let before_msgs = state.len();
        let (before, after) = apply(&mut state, &plan, "gist line\nbody");
        // The kept tail survived verbatim, the span did not.
        assert_eq!(state.len(), before_msgs - plan.cut);
        assert_eq!(state.messages(), &kept[..]);
        assert!(after < before);
        // The system prompt is untouched (it was never in the buffer).
        assert_eq!(state.system_prompt, system);
        // The summary takes the rolling slot; the marker is set.
        assert_eq!(state.rolling_summary.as_deref(), Some("gist line\nbody"));
        assert_eq!(state.last_compacted_tokens, before as u64);
        // The new state is no longer due (hysteresis).
        assert!(!is_due(&state));
    }

    #[test]
    fn second_compaction_folds_the_first_summary_implicitly() {
        // After the first compaction the rolling summary carries the old
        // span; a second compaction must not duplicate it — it only
        // replaces buffer messages, and the summary slot is overwritten.
        let mut state = state_with(20, 20_000);
        let plan1 = plan(&state, 4).expect("plan 1");
        apply(&mut state, &plan1, "first summary");
        // The conversation continues: four more exchanges.
        for _ in 0..4 {
            push_exchange(&mut state, "new work");
        }
        let plan2 = plan(&state, 4).expect("plan 2");
        apply(&mut state, &plan2, "second summary");
        assert_eq!(state.rolling_summary.as_deref(), Some("second summary"));
        // No summary text leaked into the buffer.
        assert!(!state
            .messages()
            .iter()
            .any(|m| m.content.contains("first summary")));
    }

    #[test]
    fn gist_is_the_first_nonempty_line_capped() {
        assert_eq!(gist("  \nGist here.\nBody"), "Gist here.");
        let long = format!("G {}", "x".repeat(200));
        let g = gist(&long);
        assert!(g.ends_with('…'));
        // The 90-char cut plus the ellipsis.
        assert_eq!(g.chars().count(), GIST_MAX_CHARS + 1);
        assert_eq!(gist(""), "");
    }

    #[test]
    fn format_tokens_renders_k_notation() {
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(14_000), "14k");
        assert_eq!(format_tokens(1_200), "1.2k");
        assert_eq!(format_tokens(10_000), "10k");
    }

    #[test]
    fn compact_line_text_has_the_card_shape() {
        let line = compact_line_text(14_000, 1_200, "Fixed the Makefile build.\nDetails.");
        assert_eq!(
            line,
            "┆ context compacted 14k→1.2k tokens — \"Fixed the Makefile build.\""
        );
    }

    #[test]
    fn summary_messages_carry_the_transcript_and_steering() {
        let state = state_with(8, 20_000);
        let plan = plan(&state, 4).expect("a plan");
        let messages = summary_messages(&plan, Some("focus on the Makefile work"));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, ChatRole::System);
        assert!(messages[0].content.contains("FIRST LINE"));
        let body = &messages[1].content;
        assert!(body.contains("user: question 0:"));
        assert!(body.contains("-> tool_call run_command("));
        assert!(body.contains("tool result [c1]:"));
        assert!(body.contains("focus on the Makefile work"));
        // The kept tail (exchanges 4 and 5) is NOT in the transcript.
        assert!(!body.contains("question 4:"));
        // Without steering the focus line is absent.
        let plain = summary_messages(&plan, None);
        assert!(!plain[1].content.contains("focus on"));
        assert!(!plain[1].content.contains("focus on the Makefile work"));
    }

    #[test]
    fn summary_messages_cap_long_contents() {
        // Four exchanges, one huge user message, four more exchanges:
        // the huge message lands in the replaced span (9 user messages
        // in total, the kept tail starts at the 5th-from-last one).
        let mut state = state_with(4, 20_000);
        state.push_user("x".repeat(5000));
        for _ in 0..4 {
            push_exchange(&mut state, "tail work");
        }
        let plan = plan(&state, 4).expect("a plan");
        assert!(plan.replaced.iter().any(|m| m.content.len() >= 5000));
        let messages = summary_messages(&plan, None);
        assert!(messages[1].content.contains("…[truncated]"));
        assert!(!messages[1]
            .content
            .contains(&"x".repeat(TRANSCRIPT_CHAR_CAP + 1)));
    }

    #[test]
    fn a_failed_summary_call_leaves_the_state_untouched() {
        let mut state = state_with(8, 20_000);
        let snapshot = state.clone();
        // A client pointed at a dead endpoint: the call fails, nothing
        // is mutated.
        let client = LlmClient::new("http://127.0.0.1:1/v1", None).with_model("stub");
        let result = compact_state(&client, &mut state, 4, None);
        assert!(result.is_err());
        assert_eq!(state, snapshot);
    }

    #[test]
    fn compact_state_is_an_error_with_too_little_history() {
        let mut state = state_with(2, 20_000);
        let client = LlmClient::new("http://127.0.0.1:1/v1", None).with_model("stub");
        assert!(compact_state(&client, &mut state, 4, None).is_err());
        assert_eq!(state.len(), 6);
    }
}
