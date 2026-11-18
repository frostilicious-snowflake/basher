//! The server-side agent loop engine (task 005, phase D).
//!
//! [`Agent::run`] is the whole engine: it drives a conversation between the
//! user, the model (through a [`ChatTransport`]) and the tools (through a
//! [`ToolRegistry`]) until the model gives a final answer, the round ceiling
//! is hit, the stop flag is set, or something goes wrong.
//!
//! Design notes:
//!
//! - **Synchronous and threadable.** `run` blocks until it emits its
//!   terminal [`AgentEvent::Finished`]; [`thread::AgentThread`] runs it on a
//!   background thread with events flowing through an `mpsc` channel.
//! - **Errors as events.** Model/transport failures and unproductive rounds
//!   become `Finished { reason: FinishReason::Error(..) }` events and `run`
//!   returns `Ok(())`. `Err` is reserved for unexpected internal failures.
//!   The UI chunk therefore always receives a clean terminal event.
//! - **Tool failures are data.** A failed [`ToolResult`] (unknown tool,
//!   declined approval, read-only refusal) is fed back to the model as a
//!   tool-result message; it never aborts the run.
//! - **Single assembly point.** [`assemble`] builds the request messages;
//!   the context-management chunk (phase G) refines it in one place.

pub mod compaction;
pub mod context;
pub mod events;
pub mod gate;
pub mod prompt;
pub mod subagent;
pub mod thread;
pub mod transport;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::Value;

use crate::config::Config;
use crate::error::AppError;
use crate::llm::{ChatMessage, StreamEvent, ToolCallRecord, Usage};
use crate::tools::{ToolContext, ToolRegistry, ToolResult};

pub use gate::ChannelGate;
pub use thread::AgentThread;
pub use transport::ChatTransport;

// Re-exported for the app wiring and the tests.
pub use transport::{EventSource, LlmTransport};
// Test-only re-export (no production use).
// Test-only: re-exported so the agent's unit tests can build mocks.
#[cfg(test)]
pub use transport::MockTransport;

pub use events::{display_for_tool, AgentEvent, AppAction, EventSink, FinishReason};

/// The default round ceiling for an agent run. Deliberately high: real
/// conversations usually need a handful of rounds; the ceiling exists to
/// bound runaway loops, not to shape normal behavior.
pub const DEFAULT_MAX_ROUNDS: usize = 40;

/// The maximum nesting depth of `spawn_subagent` runs (depth 0 = the
/// user-facing run; subagent runs at depth 1 may not spawn further).
pub const MAX_SUBAGENT_DEPTH: usize = 1;

/// Loop-level settings. Kept a struct (not free params) so later phases
/// (budgets, compression triggers) can extend it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentConfig {
    /// The maximum number of model rounds per run.
    pub max_rounds: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_rounds: DEFAULT_MAX_ROUNDS,
        }
    }
}

/// The user's answer to an [`AgentEvent::ApprovalRequested`] prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Run the command.
    Allow,
    /// Do not run it; the loop feeds a "declined" tool result back to the
    /// model and continues.
    Deny,
}

/// Asks the user whether a command may run. The UI chunk implements the
/// interactive prompt; tests use scripted gates.
pub trait ApprovalGate {
    /// Ask about `command` and return the decision.
    fn approve(&mut self, command: &str) -> ApprovalDecision;
}

/// When `run_command` calls require user approval (DC-017).
///
/// Every variant is reachable: the default is the safe one, `ConfirmAll` and
/// `AutoApprove` arrive from `agent.approval_policy` in the config, and `:go`
/// flips the live handle to `AutoApprove` for the session (task 109, DC-096).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovalPolicy {
    /// Ask only for commands [`is_destructive`] flags.
    #[default]
    ConfirmRiskyOnly,
    /// Ask for every command.
    ConfirmAll,
    /// Never ask (the user accepts full autonomy). The hard-deny set
    /// ([`is_hard_denied`]) and read-only mode still refuse.
    AutoApprove,
}

impl ApprovalPolicy {
    /// The wire form used by the shared live handle (an `AtomicU8`).
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::ConfirmRiskyOnly => 0,
            Self::ConfirmAll => 1,
            Self::AutoApprove => 2,
        }
    }

    /// The inverse of [`Self::as_u8`]; an unknown byte degrades to the safe
    /// default rather than panicking.
    #[must_use]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::ConfirmAll,
            2 => Self::AutoApprove,
            _ => Self::ConfirmRiskyOnly,
        }
    }
}

impl From<crate::config::ApprovalPolicyConfig> for ApprovalPolicy {
    fn from(value: crate::config::ApprovalPolicyConfig) -> Self {
        match value {
            crate::config::ApprovalPolicyConfig::ConfirmRisky => Self::ConfirmRiskyOnly,
            crate::config::ApprovalPolicyConfig::ConfirmAll => Self::ConfirmAll,
            crate::config::ApprovalPolicyConfig::Auto => Self::AutoApprove,
        }
    }
}

/// The commands that end a machine (task 109, DC-096).
///
/// A deliberately small, syntactic set — no heuristics, no false positives to
/// argue about: formatting a filesystem, writing a raw image over a block
/// device, deleting the root, or redirecting into a block device. These are
/// *hard deny*: no approval policy lifts them. Under the confirm policies they
/// take the ordinary prompt; under `AutoApprove` there is nobody watching to
/// ask, so the agent refuses them outright and names the way out (`:go off`).
#[must_use]
pub fn is_hard_denied(command: &str) -> bool {
    // A filesystem format, in any spelling.
    if has_word(command, "mkfs") {
        return true;
    }
    // `dd of=/dev/…`: writing a raw image over a device.
    if has_word(command, "dd")
        && command
            .split_whitespace()
            .any(|t| t.starts_with("of=/dev/"))
    {
        return true;
    }
    // `rm -rf /` (and `rm -rf /*`): the root itself, recursively forced.
    if has_word(command, "rm") && rm_targets_root(command) {
        return true;
    }
    // A redirect into a block device.
    redirects_into_block_device(command)
}

/// Whether an `rm` in `command` is a recursive, forced removal of `/` (or
/// `/*`). `rm -rf /tmp/x` is *not* hard-denied — the heuristic destructive set
/// still gates it.
fn rm_targets_root(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let mut recursive = false;
    let mut forced = false;
    for token in &tokens {
        match *token {
            "--recursive" => recursive = true,
            "--force" => forced = true,
            t if t.starts_with('-') && !t.starts_with("--") => {
                recursive = recursive || t.contains('r') || t.contains('R');
                forced = forced || t.contains('f');
            }
            "/" | "/*" => {
                if recursive && forced {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// True when some `>` / `>>` in `command` targets a block device (the paths a
/// stray redirect can brick). `/dev/null`, the standard streams and the tty
/// are never flagged — they are the everyday destinations.
fn redirects_into_block_device(command: &str) -> bool {
    const BLOCK_PREFIXES: &[&str] = &[
        "/dev/sd",
        "/dev/hd",
        "/dev/vd",
        "/dev/nvme",
        "/dev/mmcblk",
        "/dev/disk",
        "/dev/ram",
        "/dev/loop",
        "/dev/zero",
    ];
    let mut rest = command;
    while let Some(idx) = rest.find('>') {
        let after = &rest[idx + 1..];
        let target = after
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches([';', ')', '|', '&']);
        if BLOCK_PREFIXES
            .iter()
            .any(|prefix| target.starts_with(prefix))
        {
            return true;
        }
        rest = &rest[idx + 1..];
    }
    false
}

/// Whether `command` needs an approval prompt under `policy`.
///
/// `gate_all` (AFK mode, DC-030) widens the default policy: not only the
/// destructive set, but every command that is not [`is_read_only_command`]
/// is gated. With `gate_all` off the behavior is exactly the policy's.
///
/// The hard-deny set ([`is_hard_denied`], task 109/DC-096) always prompts
/// under the two confirm policies, even when [`is_destructive`] misses it
/// (e.g. a bare `dd of=/dev/sda`). `AutoApprove` answers `false` here on
/// purpose: under it there is nobody to ask, and [`Agent::authorize_command`]
/// refuses a hard-denied command outright instead.
#[must_use]
pub fn needs_approval(policy: ApprovalPolicy, gate_all: bool, command: &str) -> bool {
    match policy {
        ApprovalPolicy::ConfirmRiskyOnly => {
            is_destructive(command)
                || is_hard_denied(command)
                || (gate_all && !is_read_only_command(command))
        }
        ApprovalPolicy::ConfirmAll => true,
        ApprovalPolicy::AutoApprove => false,
    }
}

/// Conservative heuristic: does `command` look destructive?
///
/// A word-boundary matcher (not substring): `"killall"` must not match
/// `"kill"`, `"format"` must not match `"rm"`, `"killing"` must not match
/// `"kill"`. It errs on the side of flagging — a false positive costs one
/// approval prompt, a false negative can damage the user's system.
#[must_use]
pub fn is_destructive(command: &str) -> bool {
    // Bare command names that are destructive in (almost) any use.
    const DESTRUCTIVE_COMMANDS: &[&str] = &[
        "rm", "sudo", "mkfs", "shutdown", "reboot", "kill", "pkill", "killall", "truncate",
        // `undo` (task 014): a restore rewrites files, so the native undo
        // tool's synthesized `undo restore …` label is mutating and gets
        // the approval gate like any other destructive command.
        "undo",
    ];
    if DESTRUCTIVE_COMMANDS
        .iter()
        .any(|name| has_word(command, name))
    {
        return true;
    }

    // `dd` is only dangerous when it writes (an `if=` source implies an
    // `of=` target; flag it whenever an input is named).
    if has_word(command, "dd") && command.contains("if=") {
        return true;
    }

    // Recursive permission/ownership changes sweep whole trees.
    if (has_word(command, "chmod") || has_word(command, "chown")) && has_word(command, "-R") {
        return true;
    }

    // Git operations that discard work or rewrite published history.
    if has_word(command, "git")
        && (command.contains("reset --hard")
            || command.contains("push --force")
            || command.contains("push -f"))
    {
        return true;
    }

    // Moving into /dev/null deletes the source.
    if has_word(command, "mv") && command.contains("/dev/null") {
        return true;
    }

    // Redirects into block devices or system files.
    if redirects_to_system_path(command) {
        return true;
    }

    false
}

/// A `Command` that may be blocked without consulting the approval gate when
/// read-only mode is on (DC-017): mutating-looking shell commands.
#[must_use]
pub fn is_mutating_command(command: &str) -> bool {
    is_destructive(command)
}

/// Conservative whitelist: does `command` look read-only (task 025, DC-030)?
///
/// AFK mode auto-runs the commands that match this — everything else is
/// gated. Every `|`/`;`/`&&`/`||` segment must start with a known read-only
/// command, and no segment may redirect (`>`), run in the background (`&`),
/// or open a subshell (`(`/`)`): any of those can write. Unknown commands
/// are mutating by default (a false positive costs one approval prompt, a
/// false negative can touch the user's files).
#[must_use]
pub fn is_read_only_command(command: &str) -> bool {
    const READ_ONLY_COMMANDS: &[&str] = &[
        "ls", "dir", "pwd", "cd", "cat", "head", "tail", "less", "more", "grep", "egrep", "fgrep",
        "rg", "find", "ps", "df", "du", "stat", "file", "wc", "tree", "which", "type", "echo",
        "date", "uname", "whoami", "hostname", "uptime", "free", "jq", "xxd", "od", "strings",
        "man", "help", "history", "printenv", "env", "basename", "dirname", "readlink", "realpath",
        "sort", "uniq", "cut", "tr",
    ];
    // Read-only subcommands of tools that are also used to mutate.
    const READ_ONLY_GIT: &[&str] = &[
        "status", "log", "diff", "show", "branch", "remote", "ls-files", "shortlog", "tag",
    ];
    const READ_ONLY_DOCKER: &[&str] = &["ps", "images", "inspect", "version", "info", "logs"];
    const READ_ONLY_KUBECTL: &[&str] = &["get", "describe", "version"];

    // A backgrounded job (a `&` that is not part of a `&&` chain) can write.
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next(); // a `&&` chain: not a background job
            } else {
                return false;
            }
        }
    }

    for segment in split_command_segments(command) {
        // A redirect or a subshell can write.
        if segment.contains(['>', '(', ')']) {
            return false;
        }
        let mut words = segment.split_whitespace();
        let Some(first) = words.next() else {
            continue; // an empty segment (e.g. a trailing `;`)
        };
        let ok = match first.to_ascii_lowercase().as_str() {
            "git" => words
                .next()
                .is_some_and(|s| READ_ONLY_GIT.contains(&s.to_ascii_lowercase().as_str())),
            "docker" => words
                .next()
                .is_some_and(|s| READ_ONLY_DOCKER.contains(&s.to_ascii_lowercase().as_str())),
            "kubectl" => words
                .next()
                .is_some_and(|s| READ_ONLY_KUBECTL.contains(&s.to_ascii_lowercase().as_str())),
            name => READ_ONLY_COMMANDS.contains(&name),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Split a command line into segments at its `|`, `;`, `&&` and `||`
/// boundaries (each boundary char is consumed, including the second `&`/`|`).
fn split_command_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '|' => {
                segments.push(std::mem::take(&mut current));
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
            }
            ';' => {
                segments.push(std::mem::take(&mut current));
            }
            '&' => {
                segments.push(std::mem::take(&mut current));
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
            }
            _ => current.push(c),
        }
    }
    segments.push(current);
    segments
}

/// The tokens of `command` that its destructive detection flagged (task
/// 021) — for the approval line's red highlighting. This mirrors
/// [`is_destructive`]'s heuristics: the bare destructive command names (plus
/// `dd`/`chmod`/`chown`/`mv`, which are only dangerous with their
/// companions), the `if=`/`of=` operands, `-R` next to chmod/chown,
/// `--hard`/`--force` (and git's `-f`), and a redirect into a system path
/// (the `>` and its target).
#[must_use]
pub fn danger_tokens(command: &str) -> Vec<String> {
    const DANGER_WORDS: &[&str] = &[
        "rm", "sudo", "mkfs", "shutdown", "reboot", "kill", "pkill", "killall", "truncate", "undo",
        "dd", "chmod", "chown", "mv",
    ];
    let git_dangerous = has_word(command, "git")
        && (command.contains("reset --hard")
            || command.contains("push --force")
            || command.contains("push -f"));
    let recursive_perms = has_word(command, "chmod") || has_word(command, "chown");
    let sys_redirect = redirects_to_system_path(command);
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let token = tokens[i];
        let lower = token.to_ascii_lowercase();
        let is_redirect = token == ">" || token == ">>";
        let dangerous = DANGER_WORDS.contains(&lower.as_str())
            || lower.starts_with("if=")
            || lower.starts_with("of=")
            || (recursive_perms && lower == "-r")
            || lower == "--hard"
            || lower == "--force"
            || (git_dangerous && lower == "-f")
            || (sys_redirect && is_redirect);
        if dangerous {
            out.push(token.to_owned());
            // A dangerous redirect highlights its target too.
            if sys_redirect && is_redirect && i + 1 < tokens.len() {
                out.push(tokens[i + 1].to_owned());
                i += 1;
            }
        }
        i += 1;
    }
    out
}

/// Find `word` in `command` at word boundaries: the characters immediately
/// before and after the match must not be alphanumeric or `_`.
fn has_word(command: &str, word: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let word_chars: Vec<char> = word.chars().collect();
    let (n, m) = (chars.len(), word_chars.len());
    if m == 0 || m > n {
        return false;
    }
    for i in 0..=n - m {
        let bounded_before = i == 0 || !is_word_char(chars[i - 1]);
        let bounded_after = i + m == n || !is_word_char(chars[i + m]);
        if chars[i..i + m] == word_chars && bounded_before && bounded_after {
            return true;
        }
    }
    false
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// True when some `>` / `>>` in `command` redirects into a block device or a
/// system-file path.
fn redirects_to_system_path(command: &str) -> bool {
    let mut rest = command;
    while let Some(idx) = rest.find('>') {
        let after = &rest[idx + 1..];
        let target = after.split_whitespace().next().unwrap_or("");
        if is_system_path(target) {
            return true;
        }
        rest = &rest[idx + 1..];
    }
    false
}

/// The system paths a redirect is considered destructive into.
fn is_system_path(path: &str) -> bool {
    let p = path.trim_end_matches([';', ')', '|', '&']);
    p.starts_with("/dev/sd")
        || p.starts_with("/dev/nvme")
        || p == "/dev/zero"
        || p.starts_with("/etc/")
        || p == "/etc"
        || p.starts_with("/boot/")
        || p == "/boot"
        || p.starts_with("/sys/")
        || p.starts_with("/usr/")
        || p.starts_with("/bin/")
        || p.starts_with("/sbin/")
        || p.starts_with("/lib/")
}

/// Build the request view for one round: the system prompt, the rolling
/// summary (when set) as a user message, then the history — compressed into
/// the context window by [`context::compress_buffer`] when the total is at
/// or above the soft threshold (~60% of `context_size`; ~80% is the
/// mandatory hard threshold).
///
/// This is the single assembly point. The stored history is never mutated
/// (it keeps full fidelity for persistence); the returned view is what
/// will actually be sent, and its `tokens` count is what the context ring
/// shows. The view's token total is stored in `state.last_view_tokens`.
#[must_use]
pub fn assemble(state: &mut ConversationState) -> context::CompressedView {
    let view = context::compress_buffer(state);
    state.last_view_tokens = view.tokens;
    view
}

/// The append-only state of one conversation.
///
/// The history lives in a [`context::ConversationBuffer`] (append-only,
/// per-message token counts) and is never rewound by the loop; compression
/// happens in the assembly view, and a rolling summary (when set) is
/// included ahead of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationState {
    /// The conversation id; sent as `X-Session-Id` by the tools.
    pub session_id: String,
    /// Injected as the first message of every round.
    pub system_prompt: String,
    /// A rolling summary of earlier turns (a later refinement — an
    /// LLM-generated summary; the loop only includes it when present).
    pub rolling_summary: Option<String>,
    /// The model context size in tokens; `0` = unset, which disables
    /// compression entirely (an unset size must never trigger it).
    pub context_size: u64,
    /// The estimated token total of the last assembled (compressed) view —
    /// what the context ring shows.
    pub last_view_tokens: usize,
    /// Prompt tokens reported by the provider across all rounds so far
    /// (feeds the status-strip usage total, task 016).
    pub used_prompt_tokens: u64,
    /// Completion tokens reported by the provider across all rounds so far.
    pub used_completion_tokens: u64,
    /// The full token total at the last successful compaction (task 022,
    /// DC-029): the auto-trigger's hysteresis marker — the next
    /// compaction only fires once usage strictly exceeds this again
    /// (`0` until the first compaction).
    pub last_compacted_tokens: u64,
    /// The append-only message history with per-message token counts.
    buffer: context::ConversationBuffer,
}

impl ConversationState {
    /// A fresh conversation with no history (context size unset).
    #[must_use]
    pub fn new(session_id: impl Into<String>, system_prompt: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            system_prompt: system_prompt.into(),
            rolling_summary: None,
            context_size: 0,
            last_view_tokens: 0,
            used_prompt_tokens: 0,
            used_completion_tokens: 0,
            last_compacted_tokens: 0,
            buffer: context::ConversationBuffer::new(),
        }
    }

    /// Set the model context size (builder; `0` disables compression).
    #[must_use]
    pub fn with_context_size(mut self, context_size: u64) -> Self {
        self.context_size = context_size;
        self
    }

    /// Append a `user` message.
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.buffer.push_message(ChatMessage::user(text));
    }

    /// Append a plain `assistant` message.
    pub fn push_assistant(&mut self, text: impl Into<String>) {
        self.buffer.push_message(ChatMessage::assistant(text));
    }

    /// Append an `assistant` message echoing the model's tool calls (the
    /// history stays wire-valid for the next round).
    pub fn push_assistant_with_tool_calls(
        &mut self,
        content: impl Into<String>,
        tool_calls: Vec<ToolCallRecord>,
    ) {
        self.buffer
            .push_message(ChatMessage::assistant_with_tool_calls(content, tool_calls));
    }

    /// Append a `tool` result message answering `call_id`.
    pub fn push_tool(&mut self, call_id: impl Into<String>, output: impl Into<String>) {
        self.buffer.push_message(ChatMessage::tool(call_id, output));
    }

    /// Append an arbitrary wire message (computes its token count).
    // Exercised by the tests.
    #[allow(dead_code)]
    pub fn push_message(&mut self, message: ChatMessage) {
        self.buffer.push_message(message);
    }

    /// The append-only message history.
    // Exercised by the tests (and by persistence in phase I).
    #[allow(dead_code)]
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        self.buffer.messages()
    }

    /// The number of stored messages.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// The estimated token count of the message at `index`.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn token_count(&self, index: usize) -> usize {
        self.buffer.token_count(index)
    }

    /// The total estimated tokens of a full request: the system prompt,
    /// the rolling summary (when set), and the history.
    // Exercised by the tests.
    #[allow(dead_code)]
    #[must_use]
    pub fn total_tokens(&self) -> usize {
        context::full_token_total(self)
    }

    /// The buffer (for the assembly point and persistence).
    #[must_use]
    pub fn buffer(&self) -> &context::ConversationBuffer {
        &self.buffer
    }

    /// Total tokens the provider reported across all rounds so far
    /// (prompt + completion). `0` when the provider reported nothing.
    #[must_use]
    pub fn used_total_tokens(&self) -> u64 {
        self.used_prompt_tokens
            .saturating_add(self.used_completion_tokens)
    }
}

/// The mutable dependencies of one [`Agent::run`] call.
pub struct AgentDeps<'a> {
    /// The model to talk to.
    pub transport: &'a mut dyn ChatTransport,
    /// The tools the model may call.
    pub registry: &'a mut ToolRegistry,
    /// The approval prompt (consulted only for commands the policy flags).
    pub approval: &'a mut dyn ApprovalGate,
}

/// The agent loop engine.
///
/// Stateless between runs except the approval-prompt counter; everything
/// else (model access, tools, approval, conversation) arrives per call via
/// [`AgentDeps`] and [`ConversationState`], which is what lets the same
/// engine run a parent run and a nested subagent run.
/// A shareable sink over the loop's mutable emitter (task 111, DC-094). The
/// registry hands tools `&ToolContext` — a shared reference — so the hook
/// must be callable through `&self`; the `Mutex` provides the interior
/// mutability a `FnMut` needs. Only the agent thread ever calls it, so there
/// is no contention in practice. The field is a *reborrow* of the loop
/// emitter, not a move, so the loop keeps emitting after the dispatch.
struct LoopSink<'a> {
    emit: Mutex<&'a mut (dyn FnMut(AgentEvent) + Send + 'a)>,
}

impl<'a> EventSink<'a> for LoopSink<'a> {
    fn emit(&self, event: AgentEvent) {
        let mut guard = self
            .emit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (**guard)(event);
    }
}

/// Install the loop's sink, stop flag and call id on the context and
/// dispatch the tool (task 111, DC-094). The caller owns the [`LoopSink`]
/// and scopes it to the dispatch, so the sink's reborrow of the loop emitter
/// ends when the dispatch returns and the loop can emit the `ToolFinished`
/// right after.
fn dispatch_with_sink<'s>(
    registry: &mut ToolRegistry,
    sink: &'s dyn EventSink<'s>,
    stop: &Arc<AtomicBool>,
    ctx: &mut ToolContext<'s>,
    name: &str,
    args: &Value,
    call_id: &str,
) -> ToolResult {
    ctx.on_event = Some(sink);
    ctx.stop = Some(Arc::clone(stop));
    ctx.call_id = Some(call_id.to_owned());
    match registry.dispatch(name, args, ctx) {
        Ok(result) => result,
        Err(err) => ToolResult::fail(format!("tool '{name}' failed: {err}")),
    }
}

#[derive(Debug, Clone)]
pub struct Agent {
    /// Snapshot of the config; handed to tools as [`ToolContext::config`].
    config: Config,
    /// When `run_command` needs approval (DC-017). A *shared* handle (task
    /// 109, DC-096): the UI keeps a clone, so `:go` / `:go off` flips the
    /// policy of a turn that is already running. Read once per command — an
    /// atomic load, never a lock in the hot path.
    policy: Arc<AtomicU8>,
    /// Read-only mode (DC-017): mutating tools refuse inside the registry,
    /// and mutating-looking commands are auto-denied here without asking.
    read_only: bool,
    /// AFK mode (task 025, DC-030): gate every non-read-only command, not
    /// just the destructive set.
    gate_all: bool,
    /// Working directory the conversation's commands run in (the PTY cwd at
    /// turn start); handed to tools for the journal (DC-024). `None` for
    /// sub-agents, which have no PTY of their own.
    cwd: Option<std::path::PathBuf>,
    /// Monotonic counter for [`AgentEvent::ApprovalRequested`] ids.
    approval_ids: u64,
    /// The human lane's lease (task 110, DC-095), handed to `run_command`
    /// through the [`ToolContext`]: set while a shell command the user typed
    /// in the lane is running. `None` when the caller has no lane (tests,
    /// sub-agents).
    human_busy: Option<Arc<AtomicBool>>,
}

impl Agent {
    /// An agent with the given config snapshot, approval policy and
    /// read-only mode.
    #[must_use]
    pub fn new(config: Config, policy: ApprovalPolicy, read_only: bool) -> Self {
        Self {
            config,
            policy: Arc::new(AtomicU8::new(policy.as_u8())),
            read_only,
            gate_all: false,
            cwd: None,
            approval_ids: 0,
            human_busy: None,
        }
    }

    /// Share the caller's live policy handle (task 109, DC-096): the agent
    /// then reads the *current* policy before every command, so `:go` and
    /// `:go off` apply to a turn that is already running. The UI owns the
    /// handle and keeps a clone of it for the whole app's life.
    #[must_use]
    pub fn with_policy_handle(mut self, handle: Arc<AtomicU8>) -> Self {
        self.policy = handle;
        self
    }

    /// Hand the human lane's lease to the tools (task 110, DC-095): a
    /// `run_command` waits while it is set, so the agent's command cannot
    /// race the user's own on the same working tree. `None` (the default)
    /// means there is no lane to wait for.
    #[must_use]
    pub fn with_human_lease(mut self, human_busy: Option<Arc<AtomicBool>>) -> Self {
        self.human_busy = human_busy;
        self
    }

    /// Set the working directory the conversation's commands run in (the
    /// PTY shell's cwd captured at turn start). Used by the journal
    /// (DC-024) to resolve relative paths in `run_command` lines.
    #[must_use]
    pub fn with_cwd(mut self, cwd: Option<std::path::PathBuf>) -> Self {
        self.cwd = cwd;
        self
    }

    /// Enable AFK gating (task 025, DC-030): every non-read-only command
    /// asks for approval, not only the destructive ones.
    #[must_use]
    pub fn with_afk(mut self, afk: bool) -> Self {
        self.gate_all = afk;
        self
    }

    /// The approval policy in effect *right now* — read from the shared
    /// handle, so a `:go` that landed mid-turn is visible here.
    #[must_use]
    pub fn policy(&self) -> ApprovalPolicy {
        ApprovalPolicy::from_u8(self.policy.load(Ordering::Relaxed))
    }

    /// Whether read-only mode is on.
    #[allow(dead_code)]
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Run the loop for one user turn, until it emits `Finished`.
    ///
    /// `user_input` is appended to `state` first. `stop` is checked between
    /// rounds, before every tool execution, and *inside* tools that poll for
    /// long work (task 111, DC-094: the flag is handed to the tool through
    /// the context); when set, the run ends with `Finished { Stopped }`.
    /// `emit` receives every event in order, `Finished` last — and, through
    /// the context's event hook, events a tool emits while it runs (a
    /// `CommandStarted` the moment the process id exists).
    ///
    /// Returns `Ok(())` for every controlled outcome (final answer, round
    /// ceiling, stop, model error) — the outcome is in the events. `Err` is
    /// reserved for unexpected internal failures.
    pub fn run(
        &mut self,
        mut deps: AgentDeps<'_>,
        cfg: AgentConfig,
        state: &mut ConversationState,
        user_input: &str,
        stop: &Arc<AtomicBool>,
        emit: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AppError> {
        state.push_user(user_input);

        let mut empty_retries = 0usize;

        for _round in 0..cfg.max_rounds {
            // Stop check between rounds.
            if stop.load(Ordering::Relaxed) {
                emit(AgentEvent::finished(FinishReason::Stopped));
                return Ok(());
            }

            // Assemble the request view (compressing the context when the
            // total is at/above the soft threshold). A compression is a
            // per-round notice, not an answer.
            let view = assemble(state);
            if view.compressed {
                emit(AgentEvent::notice(crate::i18n::ta(
                    "mod-compressing-messages-tokens",
                    &[
                        ("arg1", format!("{}", view.removed_messages)),
                        ("arg2", format!("{}", view.removed_tokens)),
                    ],
                )));
            }
            let messages = view.messages;
            let tools = deps.registry.build_tools_spec();

            let mut source = match deps.transport.stream(&messages, &tools, None) {
                Ok(source) => source,
                Err(err) => {
                    emit(AgentEvent::finished(FinishReason::Error(err.to_string())));
                    return Ok(());
                }
            };

            // Consume the round: forward deltas, accumulate the answer,
            // buffer the tool calls. The round ends when the source is
            // exhausted (the `Done` event is just a marker).
            let mut content = String::new();
            let mut tool_calls: Vec<(String, String, String)> = Vec::new();
            let mut round_usage: Option<Usage> = None;
            while let Some(event) = source.next_event() {
                // Task 086 (DC-073): a stop must land *mid-stream*, not at the
                // next round boundary. A plain answer is a single round, so the
                // between-rounds check below never sees a stop that arrives
                // while the model is still writing — Esc looked like a no-op.
                // Checked per streamed event; the partial answer is kept (it is
                // what the user already read) and nothing buffered from this
                // round is recorded, so the history stays wire-valid.
                if stop.load(Ordering::Relaxed) {
                    if !content.trim().is_empty() {
                        state.push_assistant(content);
                    }
                    emit(AgentEvent::finished(FinishReason::Stopped));
                    return Ok(());
                }
                match event {
                    StreamEvent::Reasoning(text) => {
                        emit(AgentEvent::ReasoningDelta(text));
                    }
                    StreamEvent::ContentDelta(text) => {
                        content.push_str(&text);
                        emit(AgentEvent::ContentDelta(text));
                    }
                    StreamEvent::ToolCall { id, name, args } => {
                        tool_calls.push((id, name, args));
                    }
                    // A marker; exhaustion of the source ends the round.
                    StreamEvent::Done { usage, .. } => {
                        round_usage = usage;
                    }
                }
            }
            // Accumulate the provider's usage for this round (task 016
            // status strip). Providers that omit usage contribute nothing.
            if let Some(usage) = round_usage {
                state.used_prompt_tokens =
                    state.used_prompt_tokens.saturating_add(usage.prompt_tokens);
                state.used_completion_tokens = state
                    .used_completion_tokens
                    .saturating_add(usage.completion_tokens);
            }

            // No tool calls: this is (or must be) the final answer.
            if tool_calls.is_empty() {
                if content.trim().is_empty() {
                    // Defensive: an empty round. Retry once, then report.
                    if empty_retries < 1 {
                        empty_retries += 1;
                        emit(AgentEvent::notice(crate::i18n::t(
                            "mod-the-model-returned-an-empty-response-retrying",
                        )));
                        continue;
                    }
                    emit(AgentEvent::finished(FinishReason::Error(
                        crate::i18n::t("mod-the-model-returned-an-empty-response").to_owned(),
                    )));
                    return Ok(());
                }
                state.push_assistant(content);
                emit(AgentEvent::finished(FinishReason::FinalAnswer));
                return Ok(());
            }

            // Echo the calls in the assistant message so the history stays
            // wire-valid, then execute each call in order.
            let records: Vec<ToolCallRecord> = tool_calls
                .iter()
                .map(|(id, name, args)| ToolCallRecord::function(id, name, args))
                .collect();
            state.push_assistant_with_tool_calls(content, records);

            // Execute each call in order.
            let calls: Vec<(String, String, String)> = tool_calls;
            for index in 0..calls.len() {
                let (call_id, name, args) = (
                    calls[index].0.clone(),
                    calls[index].1.clone(),
                    calls[index].2.clone(),
                );

                // Stop check before each tool execution. The echoed tool
                // calls must still be answered (wire-valid history): fill
                // every call that will not run with a synthetic result.
                if stop.load(Ordering::Relaxed) {
                    for (missed_id, _, _) in &calls[index..] {
                        state.push_tool(missed_id, "the run was stopped before this tool ran.");
                    }
                    emit(AgentEvent::finished(FinishReason::Stopped));
                    return Ok(());
                }

                let args_value = parse_tool_args(&args);
                let display = display_for_tool(&name, &args_value);

                // Approval (DC-017/DC-024): `run_command` with a flagged
                // command, and `undo restore` (a filesystem mutation), go
                // through the gate. A denial is a tool result, never an
                // abort. `undo list` is read-only: no gate.
                let blocked = if name == "run_command" {
                    self.authorize_command(
                        args_value
                            .get("command")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                        deps.approval,
                        emit,
                    )
                } else if name == "undo"
                    && args_value.get("op").and_then(Value::as_str) == Some("restore")
                {
                    let target = args_value
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|i| format!("#{i}"))
                        .or_else(|| {
                            args_value
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_default();
                    self.authorize_command(&format!("undo restore {target}"), deps.approval, emit)
                } else {
                    None
                };

                let result = match blocked {
                    Some(result) => result,
                    None => {
                        emit(AgentEvent::ToolStarted {
                            call_id: call_id.clone(),
                            name: name.clone(),
                            display,
                        });
                        let started = Instant::now();
                        // Task 111 (DC-094): the tool gets the event sink,
                        // the turn's stop flag and the call id, so long
                        // work can announce itself (`CommandStarted`, the
                        // moment the process id exists) and stop between
                        // polls when the user cancels. The dispatch goes
                        // through a helper so the sink's borrow of `emit`
                        // ends when the tool returns — the loop keeps
                        // emitting (`ToolFinished`) right after.
                        let result = {
                            // The tool may publish `CommandStarted` mid-dispatch
                            // (task 111, DC-094). The sink is a *reborrow* of the
                            // loop emitter, scoped to the dispatch, so the loop
                            // can emit the `ToolFinished` right after.
                            let sink = LoopSink {
                                emit: Mutex::new(&mut *emit),
                            };
                            let mut ctx = self.tool_ctx(state);
                            dispatch_with_sink(
                                &mut deps.registry,
                                &sink,
                                stop,
                                &mut ctx,
                                &name,
                                &args_value,
                                &call_id,
                            )
                        };
                        let duration_ms = started.elapsed().as_millis() as u64;
                        emit(AgentEvent::ToolFinished {
                            call_id: call_id.clone(),
                            name,
                            ok: result.ok,
                            output: result.output.clone(),
                            duration_ms,
                        });
                        state.push_tool(&call_id, &result.output);
                        continue;
                    }
                };

                // A blocked command is reported as a tool result without
                // executing anything.
                emit(AgentEvent::ToolFinished {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    ok: result.ok,
                    output: result.output.clone(),
                    duration_ms: 0,
                });
                state.push_tool(&call_id, &result.output);
            }
        }

        // The ceiling: a controlled stop, not a failure.
        emit(AgentEvent::notice(crate::i18n::ta(
            "mod-reached-the-round-limit-rounds-stopping",
            &[("arg1", format!("{}", cfg.max_rounds))],
        )));
        emit(AgentEvent::finished(FinishReason::MaxRounds));
        Ok(())
    }

    /// Decide whether a `run_command` call may execute.
    ///
    /// Returns `Some(result)` when the command must NOT run (the result is
    /// fed to the model as a failed tool result), `None` when it may.
    fn authorize_command(
        &mut self,
        command: &str,
        gate: &mut dyn ApprovalGate,
        emit: &mut dyn FnMut(AgentEvent),
    ) -> Option<ToolResult> {
        // Read-only mode (DC-017): mutating-looking commands are denied
        // outright — no prompt, the user must turn the mode off.
        if self.read_only && is_mutating_command(command) {
            return Some(ToolResult::fail(
                "read-only mode is on: this command looks mutating, so it was not run. \
                 Ask the user to turn read-only mode off to allow it.",
            ));
        }

        // The hard-deny set (task 109, DC-096): no policy lifts it. Under
        // AUTO nobody is watching to answer a prompt, so the command is
        // refused outright — with the way out named. (Under the confirm
        // policies it takes the ordinary prompt below.)
        let policy = self.policy();
        if policy == ApprovalPolicy::AutoApprove && is_hard_denied(command) {
            return Some(ToolResult::fail(
                "AUTO is on and this command is on the hard-deny list (it could end the \
                 machine), so it was not run and nothing will ask. Turn AUTO off (`:go off`) \
                 and run it yourself.",
            ));
        }

        if needs_approval(policy, self.gate_all, command) {
            let id = self.next_approval_id();
            emit(AgentEvent::ApprovalRequested {
                id,
                command: command.to_owned(),
            });
            return match gate.approve(command) {
                ApprovalDecision::Allow => None,
                ApprovalDecision::Deny => {
                    Some(ToolResult::fail("the user declined to run this command"))
                }
            };
        }

        None
    }

    fn next_approval_id(&mut self) -> u64 {
        self.approval_ids = self.approval_ids.saturating_add(1);
        self.approval_ids
    }

    /// A [`ToolContext`] for a tool call in this conversation. The sink
    /// lifetime is the caller's: the dispatch scopes it to the call, and the
    /// context's other fields are owned, so any `'a` works.
    fn tool_ctx<'a>(&self, state: &ConversationState) -> ToolContext<'a> {
        let mut ctx = ToolContext::new(&state.session_id, self.config.clone());
        ctx.read_only = self.read_only;
        ctx.cwd = self.cwd.clone();
        ctx.human_busy = self.human_busy.clone();
        // The journal's origin (task 109, DC-096): under AUTO every command
        // that runs went through no gate at all, and the record says so.
        ctx.auto_run = self.policy() == ApprovalPolicy::AutoApprove;
        ctx
    }
}

/// Parse a tool call's raw JSON `args` string into a `Value`. Empty input
/// becomes an empty object (tools report missing arguments themselves);
/// malformed input becomes `Null` (which tools likewise report).
fn parse_tool_args(args: &str) -> Value {
    if args.trim().is_empty() {
        return Value::Object(serde_json::Map::new());
    }
    serde_json::from_str(args).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Tool;
    use std::sync::Arc;

    /// A fake tool returning a scripted result.
    struct FakeTool {
        name: String,
        result: ToolResult,
    }

    impl Tool for FakeTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "a fake tool"
        }
        fn parameters(&self) -> Value {
            serde_json::json!({"type": "object", "properties": {}})
        }
        fn execute(&mut self, _args: &Value, _ctx: &ToolContext) -> Result<ToolResult, AppError> {
            Ok(self.result.clone())
        }
    }

    fn fake_tool(name: &str, ok: bool, output: &str) -> Box<dyn Tool> {
        Box::new(FakeTool {
            name: name.to_owned(),
            result: ToolResult {
                ok,
                output: output.to_owned(),
            },
        })
    }

    /// A scripted approval gate that records the commands it was asked about.
    struct ScriptedGate {
        decisions: std::collections::VecDeque<ApprovalDecision>,
        seen: Vec<String>,
    }

    impl ScriptedGate {
        fn new(decisions: &[ApprovalDecision]) -> Self {
            Self {
                decisions: decisions.iter().copied().collect(),
                seen: Vec::new(),
            }
        }
    }

    impl ApprovalGate for ScriptedGate {
        fn approve(&mut self, command: &str) -> ApprovalDecision {
            self.seen.push(command.to_owned());
            self.decisions.pop_front().unwrap_or(ApprovalDecision::Deny)
        }
    }

    struct H {
        mock: MockTransport,
        registry: ToolRegistry,
        gate: ScriptedGate,
        events: Vec<AgentEvent>,
        stop: Arc<AtomicBool>,
    }

    fn harness(mock: MockTransport, registry: ToolRegistry, decisions: &[ApprovalDecision]) -> H {
        H {
            mock,
            registry,
            gate: ScriptedGate::new(decisions),
            events: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn run_harness(
        h: &mut H,
        agent: Agent,
        state: &mut ConversationState,
        input: &str,
        cfg: AgentConfig,
    ) -> Result<(), AppError> {
        let mut agent = agent;
        agent.run(
            AgentDeps {
                transport: &mut h.mock,
                registry: &mut h.registry,
                approval: &mut h.gate,
            },
            cfg,
            state,
            input,
            &h.stop,
            &mut |event| h.events.push(event),
        )
    }

    fn final_answer() -> Agent {
        Agent::new(Config::default(), ApprovalPolicy::default(), false)
    }

    fn round_content(text: &str) -> Vec<StreamEvent> {
        vec![
            StreamEvent::ContentDelta(text.to_owned()),
            StreamEvent::Done {
                finish_reason: "stop".to_owned(),
                usage: None,
            },
        ]
    }

    fn round_tool_call(id: &str, name: &str, args: &str) -> Vec<StreamEvent> {
        vec![
            StreamEvent::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                args: args.to_owned(),
            },
            StreamEvent::Done {
                finish_reason: "tool_calls".to_owned(),
                usage: None,
            },
        ]
    }

    fn state() -> ConversationState {
        ConversationState::new("conv-1", "You are Basher.")
    }

    fn events_summary(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .map(|event| match event {
                AgentEvent::ReasoningDelta(t) => format!("reasoning:{t}"),
                AgentEvent::ToolStarted {
                    call_id,
                    name,
                    display,
                } => {
                    format!("started:{call_id}:{name}:{display}")
                }
                AgentEvent::ToolFinished {
                    call_id,
                    name,
                    ok,
                    output,
                    ..
                } => format!("finished:{call_id}:{name}:ok={ok}:{output}"),
                AgentEvent::CommandStarted {
                    call_id,
                    process_id,
                    command,
                } => format!("command:{call_id}:{process_id}:{command}"),
                AgentEvent::ApprovalRequested { id, command } => {
                    format!("approval:{id}:{command}")
                }
                AgentEvent::AppActionRequested { action } => format!("app:{action:?}"),
                AgentEvent::Notice(t) => format!("notice:{t}"),
                AgentEvent::ContentDelta(t) => format!("content:{t}"),
                AgentEvent::Compacted {
                    before,
                    after,
                    summary,
                } => format!("compacted:{before}:{after}:{summary}"),
                AgentEvent::Finished { reason } => format!("finished:{reason:?}"),
            })
            .collect()
    }

    #[test]
    fn final_answer_run_shape() {
        let mut h = harness(
            MockTransport::new(vec![round_content("hello back")]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        )
        .expect("run");

        assert_eq!(
            events_summary(&h.events),
            vec![
                "content:hello back".to_owned(),
                "finished:FinalAnswer".to_owned()
            ]
        );
        assert_eq!(state.messages().len(), 2);
        assert_eq!(state.messages()[0], ChatMessage::user("hi"));
        assert_eq!(state.messages()[1], ChatMessage::assistant("hello back"));
        assert_eq!(h.mock.call_count(), 1);
    }

    #[test]
    fn message_sequence_shape_user_assistant_tool_assistant() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("call_1", "read_file", r#"{"path":"a.txt"}"#),
                round_content("all done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("read_file", true, "file contents"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "read a.txt",
            AgentConfig::default(),
        )
        .expect("run");

        // Round 1 request: system + user.
        let first = &h.mock.record()[0].messages;
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].role, crate::llm::ChatRole::System);
        assert_eq!(first[0].content, "You are Basher.");
        assert_eq!(first[1], ChatMessage::user("read a.txt"));

        // Round 2 request: system + user + assistant(echo) + tool(result).
        let second = &h.mock.record()[1].messages;
        assert_eq!(second.len(), 4);
        assert_eq!(second[2].role, crate::llm::ChatRole::Assistant);
        assert_eq!(
            second[2].tool_calls,
            Some(vec![ToolCallRecord::function(
                "call_1",
                "read_file",
                r#"{"path":"a.txt"}"#
            )])
        );
        assert_eq!(second[3], ChatMessage::tool("call_1", "file contents"));

        // History: user, assistant(echo), tool, assistant(final).
        assert_eq!(state.messages().len(), 4);
        assert_eq!(state.messages()[3], ChatMessage::assistant("all done"));
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::FinalAnswer))
        );
    }

    #[test]
    fn tool_result_ids_pair_with_calls() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("id_a", "alpha", "{}"),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("alpha", true, "alpha out"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");

        let tool_msgs: Vec<&ChatMessage> = state
            .messages()
            .iter()
            .filter(|m| m.role == crate::llm::ChatRole::Tool)
            .collect();
        assert_eq!(tool_msgs.len(), 1);
        assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("id_a"));
        assert_eq!(tool_msgs[0].content, "alpha out");
    }

    #[test]
    fn multi_tool_call_round_runs_in_order() {
        let mut h = harness(
            MockTransport::new(vec![
                vec![
                    StreamEvent::ToolCall {
                        id: "a".to_owned(),
                        name: "alpha".to_owned(),
                        args: "{}".to_owned(),
                    },
                    StreamEvent::ToolCall {
                        id: "b".to_owned(),
                        name: "beta".to_owned(),
                        args: "{}".to_owned(),
                    },
                    StreamEvent::Done {
                        finish_reason: "tool_calls".to_owned(),
                        usage: None,
                    },
                ],
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("alpha", true, "alpha out"));
                r.register(fake_tool("beta", true, "beta out"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");

        // The assistant echo carries both calls, in order.
        let echo = &state.messages()[1];
        assert_eq!(echo.tool_calls.as_ref().map(Vec::len), Some(2));
        assert_eq!(echo.tool_calls.as_ref().unwrap()[0].id, "a");
        assert_eq!(echo.tool_calls.as_ref().unwrap()[1].id, "b");

        // Two tool results in order.
        let tool_msgs: Vec<&ChatMessage> = state
            .messages()
            .iter()
            .filter(|m| m.role == crate::llm::ChatRole::Tool)
            .collect();
        assert_eq!(tool_msgs[0].tool_call_id.as_deref(), Some("a"));
        assert_eq!(tool_msgs[0].content, "alpha out");
        assert_eq!(tool_msgs[1].tool_call_id.as_deref(), Some("b"));
        assert_eq!(tool_msgs[1].content, "beta out");

        let summary = events_summary(&h.events);
        let started = summary.iter().filter(|s| s.starts_with("started:")).count();
        assert_eq!(started, 2);
    }

    /// A round whose provider reported `usage` (task 016 status strip).
    fn round_content_with_usage(text: &str, prompt: u64, completion: u64) -> Vec<StreamEvent> {
        vec![
            StreamEvent::ContentDelta(text.to_owned()),
            StreamEvent::Done {
                finish_reason: "stop".to_owned(),
                usage: Some(Usage {
                    prompt_tokens: prompt,
                    completion_tokens: completion,
                    total_tokens: prompt + completion,
                }),
            },
        ]
    }

    #[test]
    fn usage_accumulates_across_rounds() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "alpha", "{}"),
                round_content_with_usage("done", 100, 40),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("alpha", true, "out"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");

        // The tool-call round reported no usage; only the final round counts.
        assert_eq!(state.used_prompt_tokens, 100);
        assert_eq!(state.used_completion_tokens, 40);
        assert_eq!(state.used_total_tokens(), 140);
    }

    #[test]
    fn usage_stays_zero_when_provider_reports_none() {
        let mut h = harness(
            MockTransport::new(vec![round_content("done")]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");

        assert_eq!(state.used_total_tokens(), 0);
    }

    #[test]
    fn runaway_ceiling_emits_max_rounds() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "alpha", "{}"),
                round_tool_call("c2", "alpha", "{}"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("alpha", true, "out"));
                r
            },
            &[],
        );
        let mut state = state();
        let result = run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig { max_rounds: 2 },
        );
        result.expect("max rounds is a controlled stop, not an error");

        assert_eq!(h.mock.call_count(), 2);
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.starts_with("notice:reached the round limit")));
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::MaxRounds))
        );
    }

    #[test]
    fn stop_flag_before_run_stops_immediately() {
        let mut h = harness(
            MockTransport::new(vec![round_content("never")]),
            ToolRegistry::new(),
            &[],
        );
        h.stop.store(true, Ordering::Relaxed);
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        )
        .expect("run");

        assert_eq!(h.mock.call_count(), 0);
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Stopped))
        );
    }

    #[test]
    fn stop_flag_between_rounds_stops_before_next_stream() {
        // A tool that trips the stop flag while executing: the loop must
        // notice it before starting the next round.
        struct StopperTool {
            stop: Arc<AtomicBool>,
        }
        impl Tool for StopperTool {
            fn name(&self) -> &str {
                "stopper"
            }
            fn description(&self) -> &str {
                "trips the stop flag"
            }
            fn parameters(&self) -> Value {
                serde_json::json!({"type": "object", "properties": {}})
            }
            fn execute(
                &mut self,
                _args: &Value,
                _ctx: &ToolContext,
            ) -> Result<ToolResult, AppError> {
                self.stop.store(true, Ordering::Relaxed);
                Ok(ToolResult::ok("tripped"))
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "stopper", "{}"),
                round_content("never reached"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(Box::new(StopperTool { stop: stop.clone() }));
                r
            },
            &[],
        );
        // The tool trips the same flag the harness hands to the loop.
        h.stop = stop;
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");

        // Round 1 ran; the loop stopped before round 2's stream call.
        assert_eq!(h.mock.call_count(), 1);
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Stopped))
        );
    }

    /// A transport whose round trips the stop flag after `trip_after` events —
    /// the mid-stream stop (task 086, DC-073).
    struct TrippingTransport {
        round: Vec<StreamEvent>,
        stop: Arc<AtomicBool>,
        trip_after: usize,
    }

    struct TrippingSource {
        events: std::vec::IntoIter<StreamEvent>,
        stop: Arc<AtomicBool>,
        trip_after: usize,
        seen: usize,
    }

    impl EventSource for TrippingSource {
        fn next_event(&mut self) -> Option<StreamEvent> {
            let event = self.events.next()?;
            self.seen += 1;
            if self.seen == self.trip_after {
                self.stop.store(true, Ordering::Relaxed);
            }
            Some(event)
        }
    }

    impl ChatTransport for TrippingTransport {
        fn stream(
            &mut self,
            _messages: &[ChatMessage],
            _tools: &[crate::llm::ToolSpec],
            _tool_choice: Option<String>,
        ) -> Result<Box<dyn EventSource + '_>, AppError> {
            Ok(Box::new(TrippingSource {
                events: self.round.clone().into_iter(),
                stop: self.stop.clone(),
                trip_after: self.trip_after,
                seen: 0,
            }))
        }
    }

    /// Task 086 (DC-073): the stop is checked *inside* the streaming loop. A
    /// plain answer is a single round, so before this the between-rounds (and
    /// before-tool) checks never saw a stop that arrived mid-answer: the owner
    /// pressed Esc and the answer kept streaming to the end.
    #[test]
    fn stop_mid_stream_ends_the_run_and_keeps_the_partial_answer() {
        let stop = Arc::new(AtomicBool::new(false));
        // Two events: the content delta is consumed, then the check before the
        // `Done` marker sees the stop.
        let mut transport = TrippingTransport {
            round: round_content("the answer so far"),
            stop: stop.clone(),
            trip_after: 2,
        };
        let mut h = harness(MockTransport::new(Vec::new()), ToolRegistry::new(), &[]);
        h.stop = stop;
        let mut state = state();
        let mut agent = final_answer();
        agent
            .run(
                AgentDeps {
                    transport: &mut transport,
                    registry: &mut h.registry,
                    approval: &mut h.gate,
                },
                AgentConfig::default(),
                &mut state,
                "go",
                &h.stop,
                &mut |event| h.events.push(event),
            )
            .expect("run");

        // The run ended as a user stop, with only the streamed delta before it.
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Stopped))
        );
        assert_eq!(
            h.events
                .iter()
                .filter(|event| matches!(event, AgentEvent::ContentDelta(_)))
                .count(),
            1,
            "only the delta before the stop: {:?}",
            h.events
        );
        // The partial answer is what the user already read: it is kept.
        assert_eq!(state.messages().len(), 2);
        assert_eq!(
            state.messages()[1],
            ChatMessage::assistant("the answer so far")
        );
    }

    /// A stop mid-stream drops the round's buffered tool calls: recording them
    /// would leave a dangling `tool_calls` message in a wire-invalid history.
    #[test]
    fn a_mid_stream_stop_drops_buffered_tool_calls() {
        let stop = Arc::new(AtomicBool::new(false));
        let mut transport = TrippingTransport {
            round: round_tool_call("c1", "noop", "{}"),
            stop: stop.clone(),
            trip_after: 2,
        };
        let mut h = harness(MockTransport::new(Vec::new()), ToolRegistry::new(), &[]);
        h.stop = stop;
        let mut state = state();
        let mut agent = final_answer();
        agent
            .run(
                AgentDeps {
                    transport: &mut transport,
                    registry: &mut h.registry,
                    approval: &mut h.gate,
                },
                AgentConfig::default(),
                &mut state,
                "go",
                &h.stop,
                &mut |event| h.events.push(event),
            )
            .expect("run");

        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Stopped))
        );
        // No tool ever ran, and nothing was recorded from the dropped round.
        assert!(
            !h.events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolStarted { .. })),
            "no tool ran: {:?}",
            h.events
        );
        assert_eq!(state.messages().len(), 1, "only the user message");
    }

    #[test]
    fn stop_mid_tool_loop_keeps_history_wire_valid() {
        // Two tool calls in one round; the first trips the stop flag. The
        // echoed assistant tool_calls must still be answered by a tool
        // message for EVERY call id, so the next request stays valid.
        struct StopperTool {
            stop: Arc<AtomicBool>,
        }
        impl Tool for StopperTool {
            fn name(&self) -> &str {
                "stopper"
            }
            fn description(&self) -> &str {
                "trips the stop flag"
            }
            fn parameters(&self) -> Value {
                serde_json::json!({"type": "object", "properties": {}})
            }
            fn execute(
                &mut self,
                _args: &Value,
                _ctx: &ToolContext,
            ) -> Result<ToolResult, AppError> {
                self.stop.store(true, Ordering::Relaxed);
                Ok(ToolResult::ok("tripped"))
            }
        }

        let stop = Arc::new(AtomicBool::new(false));
        let mut h = harness(
            MockTransport::new(vec![vec![
                StreamEvent::ToolCall {
                    id: "c1".to_owned(),
                    name: "stopper".to_owned(),
                    args: "{}".to_owned(),
                },
                StreamEvent::ToolCall {
                    id: "c2".to_owned(),
                    name: "stopper".to_owned(),
                    args: "{}".to_owned(),
                },
                StreamEvent::Done {
                    finish_reason: "tool_calls".to_owned(),
                    usage: None,
                },
            ]]),
            {
                let mut r = ToolRegistry::new();
                r.register(Box::new(StopperTool { stop: stop.clone() }));
                r
            },
            &[],
        );
        h.stop = stop;
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "go",
            AgentConfig::default(),
        )
        .expect("run");
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Stopped))
        );

        // The echoed assistant message is followed by exactly one tool
        // message per call id (c1 executed, c2 synthetic).
        let tool_ids: Vec<Option<&String>> = state
            .messages()
            .iter()
            .filter(|m| m.role == crate::llm::ChatRole::Tool)
            .map(|m| m.tool_call_id.as_ref())
            .collect();
        assert_eq!(
            tool_ids,
            vec![Some(&"c1".to_owned()), Some(&"c2".to_owned())]
        );
    }

    #[test]
    fn risky_command_requests_approval_and_denial_is_data() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /"}"#),
                round_content("understood, I will leave it"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "SHOULD NOT RUN"));
                r
            },
            &[ApprovalDecision::Deny],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "clean up",
            AgentConfig::default(),
        )
        .expect("run");

        let summary = events_summary(&h.events);
        assert!(
            summary.iter().any(|s| s == "approval:1:rm -rf /"),
            "expected an approval prompt, got {summary:?}"
        );
        // The denial is fed back as a failed tool result; the tool itself
        // never ran (no "SHOULD NOT RUN" anywhere).
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=false")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
        let tool_msgs: Vec<&ChatMessage> = state
            .messages()
            .iter()
            .filter(|m| m.role == crate::llm::ChatRole::Tool)
            .collect();
        assert_eq!(
            tool_msgs[0].content,
            "the user declined to run this command"
        );
        // The loop continued to a final answer.
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::FinalAnswer))
        );
    }

    #[test]
    fn risky_command_allows_execution() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"sudo apt install x"}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "installed"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "install",
            AgentConfig::default(),
        )
        .expect("run");

        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=true:installed")));
        assert_eq!(h.gate.seen, vec!["sudo apt install x".to_owned()]);
    }

    #[test]
    fn safe_command_needs_no_approval() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"ls -la"}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "files"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "list",
            AgentConfig::default(),
        )
        .expect("run");

        assert!(h.gate.seen.is_empty(), "no prompt for a safe command");
        assert!(h
            .events
            .iter()
            .all(|e| !matches!(e, AgentEvent::ApprovalRequested { .. })));
    }

    #[test]
    fn confirm_all_policy_prompts_for_safe_commands() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::ConfirmAll, false);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"ls"}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "ok"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "list", AgentConfig::default()).expect("run");
        assert_eq!(h.gate.seen, vec!["ls".to_owned()]);
    }

    #[test]
    fn auto_approve_never_prompts() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::AutoApprove, false);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /tmp/x"}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "gone"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "rm", AgentConfig::default()).expect("run");
        assert!(h.gate.seen.is_empty());
        assert!(h
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolFinished { ok: true, .. })));
    }

    #[test]
    fn read_only_auto_denies_mutating_commands_without_the_gate() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::default(), true);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /tmp/x"}"#),
                round_content("understood"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "SHOULD NOT RUN"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "clean", AgentConfig::default()).expect("run");

        assert!(h.gate.seen.is_empty(), "no prompt in read-only mode");
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=false") && s.contains("read-only")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
    }

    /// DC-028: the read-only refusal happens on the agent thread BEFORE the
    /// approval gate — so a session trust rule can never bypass it. The
    /// rule is built by hand (a `rm` prefix rule can never be *stored* —
    /// the hard deny prevents that) to prove the interplay: even a matching
    /// rule changes nothing, the command is refused without a prompt.
    #[test]
    fn read_only_refuses_destructive_even_with_a_matching_trust_rule() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::default(), true);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /tmp/x"}"#),
                round_content("understood"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "SHOULD NOT RUN"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "clean", AgentConfig::default()).expect("run");

        assert!(
            h.gate.seen.is_empty(),
            "no prompt: the refusal precedes the gate"
        );
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=false") && s.contains("read-only")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
        // And the UI side agrees: the auto-approve check also refuses it.
        let mut rules = crate::ai::trust::TrustRules::new();
        rules.push_rule(crate::ai::trust::TrustRule::new(vec!["rm".to_owned()]));
        assert!(!rules.auto_approves("rm -rf /tmp/x"));
    }

    // --- AUTO: the hard-deny set and the live policy handle (task 109,
    // DC-096) ---

    /// The hard-deny set is deliberately small and syntactic.
    #[test]
    fn the_hard_deny_set_is_the_commands_that_end_a_machine() {
        for command in [
            "mkfs.ext4 /dev/sda1",
            "sudo mkfs -t ext4 /dev/nvme0n1",
            "dd of=/dev/sda if=image.img",
            "dd of=/dev/sda",
            "rm -rf /",
            "rm -rf /*",
            "rm -fr / --no-preserve-root",
            "echo hi > /dev/sda",
            "cat x >> /dev/nvme0n1",
        ] {
            assert!(is_hard_denied(command), "{command} should be hard-denied");
        }
        // Everything else is *not* hard-denied — the ordinary destructive
        // heuristic still gates those, which is a different question.
        for command in [
            "rm -rf /tmp/build",
            "rm -rf ./target",
            "sudo apt install foo",
            "dd if=image.img of=/tmp/out",
            "echo hi > /dev/null",
            "ls -la",
        ] {
            assert!(
                !is_hard_denied(command),
                "{command} should not be hard-denied"
            );
        }
    }

    /// The confirm policies prompt for the hard-deny set even when the
    /// destructive heuristic misses it (a bare `dd of=/dev/sda`); `auto`
    /// never prompts (the refusal happens instead).
    #[test]
    fn needs_approval_prompts_for_the_hard_deny_set() {
        assert!(needs_approval(
            ApprovalPolicy::ConfirmRiskyOnly,
            false,
            "dd of=/dev/sda"
        ));
        assert!(needs_approval(
            ApprovalPolicy::ConfirmRiskyOnly,
            false,
            "mkfs.ext4 /dev/sda1"
        ));
        assert!(!needs_approval(
            ApprovalPolicy::AutoApprove,
            false,
            "dd of=/dev/sda"
        ));
    }

    /// Requirement 5: even in go mode the hard-deny set stays refused — and
    /// refused outright, because under AUTO nobody is watching to answer a
    /// prompt. The gate is never consulted.
    #[test]
    fn auto_refuses_the_hard_deny_set_without_asking() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::AutoApprove, false);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /"}"#),
                round_content("understood"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "SHOULD NOT RUN"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(
            &mut h,
            agent,
            &mut state,
            "clean up",
            AgentConfig::default(),
        )
        .expect("run");

        assert!(h.gate.seen.is_empty(), "AUTO never prompts");
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=false") && s.contains("hard-deny")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
    }

    /// Requirement 5: read-only mode survives go mode — the `:ro` refusal
    /// comes first, with no prompt.
    #[test]
    fn auto_still_honours_read_only_mode() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::AutoApprove, true);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"rm -rf /tmp/x"}"#),
                round_content("understood"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("run_command", true, "SHOULD NOT RUN"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(
            &mut h,
            agent,
            &mut state,
            "clean up",
            AgentConfig::default(),
        )
        .expect("run");

        assert!(h.gate.seen.is_empty(), "read-only refuses before the gate");
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:run_command:ok=false") && s.contains("read-only")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
    }

    /// Requirement 5's mirror image: under AUTO an ordinary (non-hard-denied)
    /// command runs with no prompt at all, and the tool context says its
    /// origin is the go mode, so the journal can record it as `go`.
    #[test]
    fn auto_runs_an_ordinary_command_with_no_prompt_and_marks_the_context() {
        struct OriginProbe;
        impl Tool for OriginProbe {
            fn name(&self) -> &str {
                "run_command"
            }
            fn description(&self) -> &str {
                "probe"
            }
            fn parameters(&self) -> Value {
                serde_json::json!({"type": "object", "properties": {}})
            }
            fn execute(
                &mut self,
                _args: &Value,
                ctx: &ToolContext,
            ) -> Result<ToolResult, AppError> {
                Ok(ToolResult::ok(if ctx.auto_run {
                    "auto_run=true"
                } else {
                    "auto_run=false"
                }))
            }
        }
        let agent = Agent::new(Config::default(), ApprovalPolicy::AutoApprove, false);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "run_command", r#"{"command":"sudo apt install foo"}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(Box::new(OriginProbe));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            agent,
            &mut state,
            "install it",
            AgentConfig::default(),
        )
        .expect("run");

        assert!(h.gate.seen.is_empty(), "AUTO runs without asking");
        let summary = events_summary(&h.events);
        assert!(
            summary
                .iter()
                .any(|s| s.contains("finished:c1:run_command:ok=true:auto_run=true")),
            "{summary:?}"
        );
    }

    /// Task 109 (DC-096): the policy is a shared handle, so `:go` reaches a
    /// turn that is already running. This is what makes the live application
    /// real rather than a promise.
    #[test]
    fn the_policy_handle_is_live() {
        let handle = Arc::new(AtomicU8::new(ApprovalPolicy::ConfirmRiskyOnly.as_u8()));
        let agent = Agent::new(Config::default(), ApprovalPolicy::ConfirmAll, false)
            .with_policy_handle(Arc::clone(&handle));
        // The handle wins over the construction-time value.
        assert_eq!(agent.policy(), ApprovalPolicy::ConfirmRiskyOnly);
        // `:go` on the UI thread…
        handle.store(ApprovalPolicy::AutoApprove.as_u8(), Ordering::Relaxed);
        // …is visible to the agent without any further plumbing.
        assert_eq!(agent.policy(), ApprovalPolicy::AutoApprove);
        // …and `:go off` comes back.
        handle.store(ApprovalPolicy::ConfirmAll.as_u8(), Ordering::Relaxed);
        assert_eq!(agent.policy(), ApprovalPolicy::ConfirmAll);
    }

    #[test]
    fn approval_policy_round_trips_through_its_wire_form() {
        for policy in [
            ApprovalPolicy::ConfirmRiskyOnly,
            ApprovalPolicy::ConfirmAll,
            ApprovalPolicy::AutoApprove,
        ] {
            assert_eq!(ApprovalPolicy::from_u8(policy.as_u8()), policy);
        }
        // An unknown byte degrades to the safe default, never a panic.
        assert_eq!(
            ApprovalPolicy::from_u8(200),
            ApprovalPolicy::ConfirmRiskyOnly
        );
    }

    /// The config field maps onto the runtime policy (task 109, DC-096):
    /// `auto` in the config *is* go mode.
    #[test]
    fn the_config_policy_maps_onto_the_runtime_policy() {
        use crate::config::ApprovalPolicyConfig;
        assert_eq!(
            ApprovalPolicy::from(ApprovalPolicyConfig::ConfirmRisky),
            ApprovalPolicy::ConfirmRiskyOnly
        );
        assert_eq!(
            ApprovalPolicy::from(ApprovalPolicyConfig::ConfirmAll),
            ApprovalPolicy::ConfirmAll
        );
        assert_eq!(
            ApprovalPolicy::from(ApprovalPolicyConfig::Auto),
            ApprovalPolicy::AutoApprove
        );
    }

    #[test]
    fn danger_tokens_marks_the_destructive_set() {
        assert_eq!(danger_tokens("rm -rf /tmp/x"), vec!["rm"]);
        assert_eq!(danger_tokens("sudo apt install x"), vec!["sudo"]);
        assert_eq!(danger_tokens("git push --force"), vec!["--force"]);
        assert_eq!(danger_tokens("git push -f origin main"), vec!["-f"]);
        assert_eq!(danger_tokens("git reset --hard HEAD~1"), vec!["--hard"]);
        assert_eq!(danger_tokens("chmod -R 777 /etc"), vec!["chmod", "-R"]);
        assert_eq!(
            danger_tokens("dd if=/dev/sda of=/dev/sdb"),
            vec!["dd", "if=/dev/sda", "of=/dev/sdb"]
        );
        assert_eq!(
            danger_tokens("echo boom > /etc/passwd"),
            vec![">", "/etc/passwd"]
        );
        assert_eq!(danger_tokens("mv a /dev/null"), vec!["mv"]);
    }

    #[test]
    fn danger_tokens_clean_command_has_no_tokens() {
        assert_eq!(danger_tokens("ls -la"), Vec::<String>::new());
        assert_eq!(danger_tokens("git status"), Vec::<String>::new());
        // `ls -R` is not a recursive permission change.
        assert_eq!(danger_tokens("ls -R"), Vec::<String>::new());
        // A redirect into a plain file is not a system path.
        assert_eq!(danger_tokens("echo x > out.txt"), Vec::<String>::new());
    }

    #[test]
    fn read_only_write_file_refusal_is_data_and_loop_continues() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::default(), true);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "write_file", r#"{"path":"a.txt","content":"x"}"#),
                round_content("noted"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool(
                    "write_file",
                    false,
                    "read-only mode is on: files cannot be modified",
                ));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "write", AgentConfig::default()).expect("run");

        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:write_file:ok=false") && s.contains("read-only")));
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::FinalAnswer))
        );
    }

    // --- the native `undo` tool (task 014, DC-024) ---

    #[test]
    fn undo_restore_goes_through_the_approval_gate() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "undo", r#"{"op":"restore","index":1}"#),
                round_content("done"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("undo", true, "restored"));
                r
            },
            &[ApprovalDecision::Allow],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "undo my edit",
            AgentConfig::default(),
        )
        .expect("run");

        assert_eq!(h.gate.seen, vec!["undo restore #1".to_owned()]);
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:undo:ok=true:restored")));
    }

    #[test]
    fn undo_restore_denial_is_data_and_tool_does_not_run() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "undo", r#"{"op":"restore","id":"abc123"}"#),
                round_content("understood"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("undo", true, "SHOULD NOT RUN"));
                r
            },
            &[ApprovalDecision::Deny],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "undo",
            AgentConfig::default(),
        )
        .expect("run");

        assert_eq!(h.gate.seen, vec!["undo restore abc123".to_owned()]);
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:undo:ok=false")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
    }

    #[test]
    fn undo_list_needs_no_approval() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "undo", r#"{"op":"list"}"#),
                round_content("here are the ops"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("undo", true, "1. rm a.txt"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "what can I undo?",
            AgentConfig::default(),
        )
        .expect("run");

        assert!(h.gate.seen.is_empty(), "no prompt for a read-only list");
        assert!(h
            .events
            .iter()
            .all(|e| !matches!(e, AgentEvent::ApprovalRequested { .. })));
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:undo:ok=true")));
    }

    #[test]
    fn read_only_denies_undo_restore_without_the_gate() {
        let agent = Agent::new(Config::default(), ApprovalPolicy::default(), true);
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "undo", r#"{"op":"restore","index":1}"#),
                round_content("noted"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("undo", true, "SHOULD NOT RUN"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(&mut h, agent, &mut state, "undo", AgentConfig::default()).expect("run");

        assert!(h.gate.seen.is_empty(), "no prompt in read-only mode");
        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.contains("finished:c1:undo:ok=false") && s.contains("read-only")));
        assert!(!summary.iter().any(|s| s.contains("SHOULD NOT RUN")));
    }

    #[test]
    fn unknown_tool_is_fed_back_and_loop_continues() {
        let mut h = harness(
            MockTransport::new(vec![
                round_tool_call("c1", "no_such_tool", "{}"),
                round_content("apologies"),
            ]),
            {
                let mut r = ToolRegistry::new();
                r.register(fake_tool("alpha", true, "alpha"));
                r
            },
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "mystery",
            AgentConfig::default(),
        )
        .expect("run");

        let summary = events_summary(&h.events);
        assert!(
            summary
                .iter()
                .any(|s| s.contains("finished:c1:no_such_tool:ok=false")
                    && s.contains("unknown tool"))
        );
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::FinalAnswer))
        );
    }

    #[test]
    fn empty_round_retries_once_then_succeeds() {
        let mut h = harness(
            MockTransport::new(vec![
                vec![StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                }],
                round_content("here it is"),
            ]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        )
        .expect("run");

        let summary = events_summary(&h.events);
        assert!(summary
            .iter()
            .any(|s| s.starts_with("notice:the model returned an empty response")));
        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::FinalAnswer))
        );
    }

    #[test]
    fn empty_round_twice_is_an_error_terminal() {
        let mut h = harness(
            MockTransport::new(vec![
                vec![StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                }],
                vec![StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                }],
            ]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        )
        .expect("a model error is an event, not an Err");

        assert_eq!(
            h.events.last(),
            Some(&AgentEvent::finished(FinishReason::Error(
                crate::i18n::t("mod-the-model-returned-an-empty-response").to_owned()
            )))
        );
    }

    #[test]
    fn transport_error_becomes_error_terminal_event() {
        let mut h = harness(
            MockTransport::new(Vec::new()), // any stream() call → "mock exhausted"
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        let result = run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        );
        result.expect("transport errors are events, not Err");

        match h.events.last() {
            Some(AgentEvent::Finished {
                reason: FinishReason::Error(message),
            }) => assert!(message.contains("mock exhausted")),
            other => panic!("expected an Error terminal, got {other:?}"),
        }
    }

    #[test]
    fn reasoning_deltas_are_forwarded() {
        let mut h = harness(
            MockTransport::new(vec![vec![
                StreamEvent::Reasoning("hmm ".to_owned()),
                StreamEvent::Reasoning("let me think".to_owned()),
                StreamEvent::ContentDelta("answer".to_owned()),
                StreamEvent::Done {
                    finish_reason: "stop".to_owned(),
                    usage: None,
                },
            ]]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "hi",
            AgentConfig::default(),
        )
        .expect("run");

        let summary = events_summary(&h.events);
        assert_eq!(summary[0], "reasoning:hmm ");
        assert_eq!(summary[1], "reasoning:let me think");
        assert_eq!(summary[2], "content:answer");
    }

    #[test]
    fn rolling_summary_is_included_in_requests() {
        let mut h = harness(
            MockTransport::new(vec![round_content("ok")]),
            ToolRegistry::new(),
            &[],
        );
        let mut state = state();
        state.rolling_summary = Some("earlier we discussed X".to_owned());
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "more",
            AgentConfig::default(),
        )
        .expect("run");

        let messages = &h.mock.record()[0].messages;
        assert_eq!(messages.len(), 3);
        assert_eq!(
            messages[1],
            ChatMessage::user("Summary of the earlier conversation: earlier we discussed X")
        );
    }

    #[test]
    fn assemble_is_centralized_and_pure() {
        let mut state = ConversationState::new("s", "sys");
        state.push_user("u");
        let view = assemble(&mut state);
        assert_eq!(
            view.messages,
            vec![ChatMessage::system("sys"), ChatMessage::user("u")]
        );
        assert!(!view.compressed);
        // The view's token total is stored for the context ring.
        assert_eq!(state.last_view_tokens, view.tokens);
        assert!(state.last_view_tokens > 0);
    }

    #[test]
    fn compressing_run_emits_the_notice_and_sends_the_marker() {
        // A scripted conversation above the hard threshold with a tiny
        // context size: the round's request must contain the compression
        // marker, and the loop must emit the "(compressing: …)" notice.
        let mut state = ConversationState::new("conv-c", "You are Basher.").with_context_size(200);
        state.push_user("old question");
        state.push_assistant_with_tool_calls(
            "",
            vec![ToolCallRecord::function(
                "c1",
                "read_file",
                r#"{"path":"a"}"#,
            )],
        );
        state.push_tool("c1", "x".repeat(400));
        state.push_assistant("earlier final answer");

        let mut h = harness(
            MockTransport::new(vec![round_content("new answer")]),
            ToolRegistry::new(),
            &[],
        );
        run_harness(
            &mut h,
            final_answer(),
            &mut state,
            "new question",
            AgentConfig::default(),
        )
        .expect("run");

        // The notice is in the events.
        let summary = events_summary(&h.events);
        assert!(
            summary
                .iter()
                .any(|s| s.starts_with("notice:(compressing:")),
            "expected a compression notice, got {summary:?}"
        );

        // The request carries the marker, and the old tool output is gone
        // from it; the new question and the final answer survive.
        let request = &h.mock.record()[0].messages;
        let marker = request
            .iter()
            .find(|m| m.content.starts_with("[context compressed]"))
            .expect("a compression marker in the request");
        assert_eq!(marker.role, crate::llm::ChatRole::User);
        assert!(request.iter().all(|m| m.content != "x".repeat(400)));
        assert!(request.contains(&ChatMessage::user("new question")));
        // The stored history keeps full fidelity.
        assert!(state
            .messages()
            .iter()
            .any(|m| m.content == "x".repeat(400)));
    }

    #[test]
    fn conversation_state_counts_track_the_buffer() {
        let mut state = ConversationState::new("s", "sys").with_context_size(4096);
        assert_eq!(state.context_size, 4096);
        assert_eq!(state.len(), 0);
        let tokens = context::estimate_tokens("hello there");
        state.push_user("hello there");
        assert_eq!(state.messages().len(), 1);
        assert_eq!(state.token_count(0), tokens);
        assert_eq!(
            state.total_tokens(),
            context::estimate_tokens("sys") + tokens
        );
    }

    // --- is_destructive heuristics ---

    #[test]
    fn is_destructive_positive_cases() {
        for command in [
            "rm file.txt",
            "rm -rf /",
            "sudo apt install x",
            "mkfs.ext4 /dev/sda1",
            "dd if=/dev/zero of=/dev/sda",
            "chmod -R 777 /",
            "chown -R user:group /home",
            "shutdown -h now",
            "reboot",
            "kill 1234",
            "pkill node",
            "killall Xorg",
            "cat img > /dev/sda",
            "echo junk > /etc/passwd",
            "git reset --hard",
            "git push --force origin main",
            "truncate -s 0 big.log",
            "mv important.txt /dev/null",
        ] {
            assert!(
                is_destructive(command),
                "expected {command:?} to be destructive"
            );
        }
    }

    #[test]
    fn is_destructive_negative_cases() {
        for command in [
            "ls -la",
            "echo hello world",
            "cat file.txt",
            "grep -r pattern .",
            "git status",
            "git push origin main",
            "echo data > out.txt",
            "echo log > /tmp/app.log",
            // Substring traps: no word-boundary matches.
            "format document.docx",
            "echo killing two birds",
            "echo killed process earlier",
            "cat information.txt",
            "echo rebooting is fine",
            "ls skillz",
            "ddump something",
            "echo mv is a word",
            "chmod 644 file.txt",
            "chown user file.txt",
        ] {
            assert!(
                !is_destructive(command),
                "expected {command:?} NOT to be destructive"
            );
        }
    }

    #[test]
    fn needs_approval_follows_the_policy() {
        assert!(needs_approval(
            ApprovalPolicy::ConfirmRiskyOnly,
            false,
            "rm -rf /"
        ));
        assert!(!needs_approval(
            ApprovalPolicy::ConfirmRiskyOnly,
            false,
            "ls"
        ));
        assert!(needs_approval(ApprovalPolicy::ConfirmAll, false, "ls"));
        assert!(!needs_approval(
            ApprovalPolicy::AutoApprove,
            false,
            "rm -rf /"
        ));
    }

    #[test]
    fn needs_approval_with_afk_gates_every_non_read_only_command() {
        let default = ApprovalPolicy::ConfirmRiskyOnly;
        // AFK on: a plain mutating command is gated (the task 021
        // inertness fix), read-only commands are not.
        assert!(needs_approval(default, true, "touch new-file"));
        assert!(needs_approval(default, true, "git commit -m x"));
        assert!(!needs_approval(default, true, "ls -la"));
        assert!(!needs_approval(default, true, "git status"));
        // Destructive stays gated either way.
        assert!(needs_approval(default, true, "rm -rf /"));
        assert!(needs_approval(default, false, "rm -rf /"));
    }

    #[test]
    fn is_read_only_command_positive_cases() {
        for command in [
            "ls -la",
            "cat README.md",
            "head -n 5 file.txt",
            "grep -r foo src/",
            "ps aux",
            "df -h",
            "du -sh .",
            "pwd",
            "whoami",
            "date",
            "echo hello",
            "wc -l file.txt",
            "find . -name '*.rs'",
            "git status",
            "git log --oneline -5",
            "git diff",
            "docker ps",
            "docker images",
            "kubectl get pods",
            "jq . config.json",
            "ls | grep rs",
            "cd /tmp && ls",
            "pwd; whoami",
            "ls && pwd",
            "ps aux | grep bash",
            "ls || echo none",
        ] {
            assert!(
                is_read_only_command(command),
                "expected {command:?} to be read-only"
            );
        }
    }

    #[test]
    fn is_read_only_command_negative_cases() {
        for command in [
            "touch new-file",
            "mkdir out",
            "cp a b",
            "git commit -m x",
            "git push",
            "git reset --hard",
            "docker run nginx",
            "curl https://example.com",
            "wget http://example.com/x",
            "ls > out.txt",
            "ls >> out.txt",
            "echo hi > f",
            "ls &",
            "ls && rm x",
            "(ls)",
            "sed -i s/a/b/ f",
            "tee out.txt",
            "rsync a b",
        ] {
            assert!(
                !is_read_only_command(command),
                "expected {command:?} NOT to be read-only"
            );
        }
    }

    #[test]
    fn conversation_state_helpers() {
        let mut state = ConversationState::new("s1", "sys");
        state.push_user("u");
        state.push_assistant("a");
        state.push_tool("c1", "t");
        assert_eq!(state.session_id, "s1");
        assert_eq!(state.messages().len(), 3);
        assert_eq!(state.messages()[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(state.rolling_summary, None);
        assert_eq!(state.context_size, 0);
    }

    #[test]
    fn default_agent_config_uses_the_default_ceiling() {
        let cfg = AgentConfig::default();
        assert_eq!(cfg.max_rounds, DEFAULT_MAX_ROUNDS);
        assert_eq!(DEFAULT_MAX_ROUNDS, 40);
    }

    #[test]
    fn parse_tool_args_variants() {
        assert_eq!(parse_tool_args(""), serde_json::json!({}));
        assert_eq!(parse_tool_args("   "), serde_json::json!({}));
        assert_eq!(parse_tool_args(r#"{"a":1}"#), serde_json::json!({"a":1}));
        assert_eq!(parse_tool_args("not json"), serde_json::json!(null));
    }
}
