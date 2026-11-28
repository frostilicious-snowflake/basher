# Plan: Basher — Initial Architecture & Task Roadmap

> **Status**: DRAFT 2026-11-04
> This plan consolidates research findings, proposes the project's architectural decisions, and suggests task cards for Phase 1–3 implementation.

---

## Part 1: Research Summary

### External Services — Licensing & Deployment

| Service | License | Bundle? | Deploy as Docker Sidecar? |
|---|---|---|---|
| **SearXNG** | AGPL-3.0-or-later | ❌ (copyleft risk if embedded) | ✅ Yes — HTTP boundary, separate process |
| **Crawl4AI** | Apache 2.0 + attribution | ✅ (with NOTICE file) | ✅ Preferred as external service |
| **Open Terminal** | Custom license (non-OSI) | ❌ (branding clause, not OSI-approved) | ✅ Yes — HTTP boundary, ≤50 users exemption |
| **llama.cpp** | MIT | ✅ (compiled into binary) | N/A — native library, compiled in |

**Key insight**: All Python-based services communicate via HTTP/WebSocket. AGPL Section 13: network interaction is NOT "conveying." Each service remains its own process — no derivative work is created. This is the same pattern used by Docker Compose with mixed-license services and VS Code Dev Containers.

The onboarding wizard can provision all three as Docker containers, saving connection details to `~/.config/basher/config.json`. Users always have the option to use external/deployed services instead.

### Open WebUI License Detail

Open WebUI v0.6.5 and earlier: BSD-3-Clause (fully permissive).
Open WebUI v0.6.6+ (April 2025): Custom "Open WebUI License" — branding clause for deployments >50 users/30 days. Not OSI-approved open source anymore.

For Basher's use case: local user installs are ≤1 user, well under the 50-user threshold. The Open Terminal Docker image retains its branding internally (which is fine — it's the user's own instance). No enterprise license needed.

### Dynamic Context Pruning Inspiration (DCP)

Source: `Tarquinen/opencode-dynamic-context-pruning` — AGPL-3.0-or-later, 4.5k stars.

**What DCP does**: Reduces token usage in LLM sessions via intelligent context management.

**Key mechanisms (inspired from, NOT copied):**
1. **Range compression** — Compress contiguous spans of conversation into high-fidelity summaries instead of static compaction at max context
2. **Message compression** (experimental) — Compress individual messages surgically
3. **Deduplication** — Identify repeated tool calls with same arguments, keep only most recent output
4. **Error purging** — Prune large inputs from errored tool calls after configurable turns
5. **Protected content** — Never compress user messages, task cards, or protected tools

**Our adaptation for Basher**: Write from scratch in Rust. The concepts are sound and well-designed. Key ideas to borrow:
- Model-driven compression (the LLM decides what's stale) rather than static thresholds
- Nested compression (overlapping ranges preserve information through multiple compressions)
- Protected content lists (user messages, decision documents never compressed)
- Turn-based triggers (compress after N turns of inactivity)

---

## Part 2: Context Compression Mechanism Design for Basher

### The Problem

Basher's AI agent accumulates conversation context across many tool calls and interactions. Without management:
- Token costs grow linearly with session length
- "Lost in the middle" effect degrades quality (research confirms U-shaped attention)
- Prompt cache invalidates on every structural change
- Eventually hits model limits

### Recommended Approach: Hybrid Sliding Window + Model-Driven Summarization

This combines three proven techniques from production research:

```
┌──────────────────────────────────────────────────┐
│  Basher Context Manager                          │
│                                                  │
│  ┌─────────────┐   ┌────────────────────────┐   │
│  │ Recent View  │   │  Rolling Summary       │   │
│  │ (full fidelity)│ │  (compressed history)  │   │
│  │ Last N turns │──▶│  Phase-based summaries│   │
│  │ ~10-20K tokens│   │  Preserves:           │   │
│  └─────────────┘   │  - Key decisions        │   │
│                    │  - Active tasks         │   │
│                    │  - Unresolved issues    │   │
│                    │  - User preferences     │   │
│                    │  - Tool outcomes        │   │
│                    └────────────────────────┘   │
│                                                  │
│  Trigger: When (Recent + Summary) > 60% of      │
│           context window → compress Recent      │
│           into Summary via LLM call.            │
└──────────────────────────────────────────────────┘
```

### Three-Layer Architecture

**Layer 1: Structured Message Buffer (in-memory, Rust)**

Each conversation turn is stored as a structured record, not raw text:

```rust
struct Message {
    role: Role,        // user / assistant / tool_result / system
    content: String,   // the actual message
    tokens: usize,     // pre-computed token count
    tool_calls: Vec<ToolCall>, // if this was an AI turn with tool calls
    metadata: MessageMetadata, // timestamp, phase, etc.
}

struct ToolCall {
    tool_name: String,
    arguments: String,
    result: Option<String>,
    tokens: usize,
    errored: bool,
}
```

**Layer 2: Compression Engine (on-demand)**

When context exceeds threshold:
1. Identify compressible ranges (completed task phases, old tool outputs)
2. Skip protected content (user messages, system prompt, active decisions)
3. Send range to a small summarizer model with schema-anchored instructions
4. Replace compressed range with structured summary in the rolling buffer

**What to compress:**
- Old tool results (especially large shell outputs)
- Intermediate AI reasoning steps (keep final answers)
- Completed conversation phases ("I was debugging X, now I'm on Y")

**What to NEVER compress:**
- User messages (verbatim preservation)
- System prompt / project context
- Active task cards and their IDs
- Decision documents (DC-xxx references)
- Recent turns (last 3–5)

**Layer 3: Context Assembly (before every LLM call)**

Before each LLM request, assemble the final prompt:
```
1. System prompt (always present)
2. Rolling summary of completed phases
3. Recent conversation (full fidelity)
4. Active task cards / open questions
5. Current user input
```

### Implementation Details

**Compression trigger thresholds:**
- `soft`: 60% of context window → run compression check
- `hard`: 80% of context window → force compress (no choice)
- `compress_budget`: target output ≤ 40% of max window

**Compression prompt schema (anchored summarization):**

```
You are a conversation archivist. Compress the following conversation
turns into a structured summary. Preserve:
1. Key decisions made (with DC-xxx references if applicable)
2. Active tasks and their current state
3. Tool outcomes that affected the working directory or config
4. User preferences and constraints mentioned
5. Unresolved issues that need follow-up

Do NOT preserve:
- Casual conversation / pleasantries
- Intermediate reasoning steps (keep conclusions)
- Repeated tool calls with same arguments
- Failed tool outputs (unless they revealed important constraints)
```

**Deduplication pass:**

Before sending to the LLM, scan for repeated tool calls with identical arguments. Keep only the most recent output. This can save thousands of tokens when the agent retries failed commands.

**Error purging:**

After 3 consecutive turns where a tool call errored, purge the input content of those calls from context (keep just the error message and the final resolution). Large file contents in tool inputs are the biggest waste.

### Rust Implementation Sketch

```rust
// crates/context/src/lib.rs
mod buffer;       // MessageBuffer — append-only log with token tracking
mod compress;     // CompressionEngine — identifies ranges, calls summarizer
mod assemble;     // ContextAssembler — builds final prompt from layers
mod dedup;        // Deduplicator — collapses repeated tool calls

// crates/context/src/buffer.rs
pub struct MessageBuffer {
    messages: Vec<Message>,
    total_tokens: usize,
    max_tokens: usize,
}

impl MessageBuffer {
    pub fn append(&mut self, msg: Message) -> CompressionCheck;
    pub fn compress_range(&mut self, range: Range<usize>) -> Summary;
    pub fn protect_from_compress(&mut self, predicate: impl Fn(&Message) -> bool);
}

// crates/context/src/compress.rs
pub struct CompressionEngine {
    summarizer_model: String,  // e.g., "gpt-4o-mini" for compression tasks
    max_output_tokens: usize,
    protected_predicate: Box<dyn Fn(&Message) -> bool>,
}

impl CompressionEngine {
    pub fn check_and_compress(&self, buffer: &mut MessageBuffer);
    pub fn compress_range(&self, buffer: &MessageBuffer, range: Range<usize>) -> Summary;
}
```

### Token Budget for Compression

Compression itself costs tokens (the summarizer call). Budget it:
- Target compression ratio: 5–10x (input → output)
- Expected cost: ~500–2000 tokens per compression event
- Frequency: every 10–30 turns depending on session activity
- Net savings: if a session has 50K tokens in context, one compression saves ~40–45K tokens at the cost of ~1K → **98%+ ROI**

### Integration with Existing Architecture

```
Basher TUI (ratatui)
├── Prompt & Input Pipeline
│   ├── Shell dispatcher (/bin/bash)
│   └── LLM fallback
│       └── Context Manager ← NEW CRATE
│           ├── MessageBuffer (append-only log)
│           ├── CompressionEngine (on-demand compression)
│           ├── Deduplicator (repeat detection)
│           └── ContextAssembler (prompt building)
├── Config Manager (~/.config/basher/config.json)
├── Tool Registry (Open Terminal, SearXNG, Crawl4AI, Basher)
└── Session State (current task, active phases)
```

---

## Part 3: Proposed Task Cards

### Phase 1 — Core TUI & Shell Execution

| # | Card Title | Description |
|---|-----------|-------------|
| **001** | Rust project scaffolding | `cargo init`, add dependencies (ratatui, crossterm, serde, tokio), set up directory structure under `src/` with modules: `main.rs`, `app/`, `tui/`, `shell/`, `config/`, `llm/`, `context/` |
| **002** | Config file reader | Read/write JSON config from `~/.config/basher/config.json`. Schema: LLM endpoint, API key, tool toggles. Include validation + sensible defaults. |
| **003** | Bash-like prompt renderer | Render the TUI with `user@device:$PATH` prompt using ratatui. Handle terminal resize events. Show cursor at prompt. |
| **004** | Shell command dispatcher | When user enters a command, spawn `/bin/bash -c "command"`, capture stdout/stderr, render output in the TUI below the prompt (like a real terminal). Non-zero exit → fall back to AI. |
| **005** | Scrollback buffer | Render multiple pages of terminal history above the prompt. Support scroll with keyboard or mouse. Limit buffer size to N KB. |

### Phase 2 — LLM Integration

| # | Card Title | Description |
|---|-----------|-------------|
| **006** | OpenAI-compatible LLM client | Single abstraction for LLM calls: OpenAI API (primary), local llama.cpp server (secondary). Streaming support. Token counting on every call. |
| **007** | AI response renderer | Render LLM responses in the TUI with markdown formatting, ANSI colors, and proper terminal handling. Support streaming (text appears as it arrives). |
| **008** | Onboarding wizard | First-launch flow: collect API key, model selection, suggest service installation (Docker). Save config. `basher --wizard` flag for manual re-entry. |
| **009** | Settings page | In-TUI settings editor (`:settings`). Edit LLM config, toggle tools, manage services. Save and hot-reload without restart. |
| **010** | Context manager v1 | Basic message buffer with append-only log, token counting per message, and a simple sliding window (drop oldest messages when exceeding threshold). No compression yet. |

### Phase 3 — Tool Integration & Context Compression

| # | Card Title | Description |
|---|-----------|-------------|
| **011** | MCP-style tool registry | Define the tool interface trait, register tools dynamically. Each tool has a name, description, parameters schema, and execute function. |
| **012** | Open Terminal integration | Connect Basher to Open Terminal service (embedded Docker or external). LLM can execute shell commands via this tool with streaming output. |
| **013** | SearXNG web search tool | LLM can search the web via SearXNG. Returns formatted results in context. Optional/external by default. |
| **014** | Context compression engine | Implement the full compression system from Part 2: range detection, protected content, model-driven summarization, deduplication, error purging. |
| **015** | Session persistence | Save/load conversation state across restarts. Recent turns + rolling summary stored in `~/.config/basher/sessions/`. Auto-restore on launch. |

### Phase 4 — Polish & Cross-Platform

| # | Card Title | Description |
|---|-----------|-------------|
| **016** | Custom themes | Color scheme system. Default: terminal-emulator-aware (inverts for light/dark). Configurable via `~/.config/basher/themes/`. |
| **017** | Keyboard shortcuts & bindings | Vim-style navigation, tmux-like pane splitting, custom keybindings. Configurable in JSON. |
| **018** | macOS / Windows support | Test and fix platform-specific issues: signal handling, terminal capabilities, file paths, config directory. |

---

## Part 4: Dependencies & Crate Plan

```toml
# Cargo.toml (proposed)
[dependencies]
ratatui = "0.29"          # TUI framework
crossterm = "0.28"        # Terminal I/O
serde = { version = "1", features = ["derive"] }
serde_json = "1"           # Config file format
tokio = { version = "1", features = ["full"] }
reqwest = { version = "0.12", features = ["json", "streaming"] }  # LLM API + tools
ureq = "2"                # Lightweight fallback for simple HTTP calls
thiserror = "2"           # Error handling
clap = { version = "4", features = ["derive"] }  # CLI args
dirs = "6"                 # Config directory resolution
unicode-width = "0.2"      # Terminal width calculations
textwrap = "0.16"          # Text wrapping for terminal output
```

**Native library (not a Rust crate):**
- `llama.cpp` — compiled as a static C library, linked via `bindgen`. MIT license. Build with platform-specific features enabled at compile time.

---

## Part 5: Open Questions / Research Needed Before Coding

1. **Rust TUI terminal emulation**: Should we use `crossterm` (simpler, cross-platform) or `termwiz` (more feature-rich, Unix-first)? `crossterm` is the ratatui default and recommended for cross-platform.

2. **Shell process management**: When running commands via `/bin/bash -c`, how do we handle interactive processes? The shell-first approach works for non-interactive commands. Interactive commands (like `vim`, `htop`) would need a full PTY — this is complex. Should we:
   - Option A: Only support non-interactive commands in the shell path, fall back to TUI mode for interactive ones?
   - Option B: Use a PTY-based approach for everything (more like a real terminal emulator)?

3. **Compression model**: For the compression summarizer, should we use the same model as the main LLM (wasteful) or a smaller/faster model (gpt-4o-mini, llama 3.2 1B)? A separate small model for compression is more cost-efficient.

4. **Docker integration level**: Should Basher's Rust binary directly call `docker` CLI (via `std::process::Command`) or should the onboarding wizard generate a `docker-compose.yml` that users run separately? Direct CLI gives better UX but adds complexity and Docker dependency.

---

## Next Steps

1. Review this plan and adjust task ordering / scope
2. Create `tasks/001-rust-project-scaffolding.md` and begin coding Phase 1
3. Run `python3 scripts/tokens.py` when session ends
