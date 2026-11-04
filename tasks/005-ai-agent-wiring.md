# Task 003: AI Agent Wiring

## Overview

Wire up Basher's AI end-to-end: the **Open Terminal sidecar** (Basher-managed: uv + pinned Open Terminal, dynamic port, owned lifecycle), the **LLM client** (native tool-calling, streaming), the **MCP-style tool system**, the **server-side agent loop** (mirroring Open WebUI), the **sticky conversation model**, the **system prompt + read-only mode + safety**, **context management** (buffer + compressor + topbar context ring), the **AI-panel rendering** (collapsible reasoning trace), and **conversation persistence**.

After this task, typing something the shell doesn't recognize hands it to a real agent that can inspect the workspace, run commands, edit files, search the web, and offload sub-tasks — with every action visible in a transparent, collapsible trace.

This is the largest task. It is written as one card for design coherence, but at implementation time it will be split into sub-cards by phase (A–I below).

## Context

- **Two-shell model (DC-010/014):** the user's interactive `bash` (task 001) is where *they* type; the AI's shell is **Open Terminal**, a separate service. Bare-metal, so the AI acts on the user's real files/environment.
- **Control layer / action layer (DC-015):** Basher is the control layer (prompts, context, tools, state, permissions, rendering). Open Terminal is the action layer (shell + filesystem). The LLM reasons; Basher orchestrates.
- **Why Open WebUI feels smooth:** it runs a server-side, multi-round **native** tool-calling loop and streams structured events (reasoning, tool calls + outputs, final text) that render as collapsible blocks. We mirror that exactly.
- **Sticky conversation (DC-016):** the AI conversation persists across non-command inputs and ends when the user runs a real command (which also clears the context — a big, free context release).

### Architecture

```
┌────────────────────────────────────────────────────────────────┐
│  Basher TUI                                                     │
│  ┌─────────────────────────┐     ┌──────────────────────────┐  │
│  │ User's interactive bash │     │  Agent Loop (control)    │  │
│  │  (PTY, task 001)        │     │  reason→tool→observe     │  │
│  │   the user types here   │     └──┬─────────────────────┬──┘│
│  └───────────┬─────────────┘        │ tool calls          │  │
│              │ "command not found" ──┘                     │  │
└──────────────┼─────────────────────────────────────────────┼──┘
               │ (real shell)                        ┌───────▼────────┐
                                                    │     LLM API     │
                                                    │ (OpenAI-compat, │
                                                    │  native tools,  │
                                                    │  streaming)     │
                                                    └───────┬─────────┘
                                                            │ tool call
                                                            ▼
                                                    ┌────────────────────┐
                                                    │  Open Terminal svc │
                                                    │ (Basher-managed    │
                                                    │  sidecar, bare-metal│
                                                    │  127.0.0.1:<free>) │
                                                    └────────────────────┘
```

## Acceptance Criteria

**Open Terminal sidecar**
- [ ] On first run, Basher installs `uv` into a Basher-private location (not the system PATH) if absent.
- [ ] Basher runs a **pinned** `open-terminal` version via `uvx open-terminal@<pin> run` (constant in code).
- [ ] Basher allocates a **free port** (bind port 0), binds Open Terminal to `127.0.0.1` on it, and generates a random API key.
- [ ] Basher health-checks `GET /health` (Bearer) until ready, and stores runtime state `{pid, port, api_key, version}` in `~/.config/basher/open-terminal.json`.
- [ ] On relaunch, Basher reuses a healthy instance or starts a fresh one; on exit it terminates it (SIGTERM).
- [ ] No system-wide Python or uv dependency is assumed.

**LLM client (agent edition)**
- [ ] Extends the task-002 client with `chat(..., tools, tool_choice)` and **streaming** (SSE).
- [ ] Yields structured events: content deltas, `tool_call` (name + args), and reasoning blocks when the model provides them.
- [ ] Single client path (no `if model == …`); errors surface as human-readable reasons.

**Tool system (MCP-style)**
- [ ] A `Tool` trait (`name`, `description`, `parameters` JSON schema, `execute`) and a `ToolRegistry` that builds the `tools[]` array and dispatches by name.
- [ ] Open Terminal tools: `run_command` (wraps `POST /execute`), `read_file`, `write_file`, `list_dir` (glob), `search` (grep); sends `X-Session-Id` = conversation id for a stateful cwd.
- [ ] `web_search` (SearXNG, only if enabled); `spawn_subagent(task) -> summary` (fresh context, same model, same tools); Basher self-management tools.

**Agent loop**
- [ ] Server-side multi-round native tool-calling loop: assemble prompt (system + rolling summary + history + input + tools) → stream LLM → on `tool_calls`, execute each and append results, continue; on final content, stop.
- [ ] Natural terminator = model returns a final answer; a **high, configurable runaway ceiling** guards against infinite loops.
- [ ] `run_command` waits inline briefly, then continues in the **background** and Basher polls `/process/{id}` (no hard command-duration limit).
- [ ] Every step is emitted as a structured event to the renderer.

**Sticky conversation**
- [ ] Shell-first always: a real command → shell turn + **exit AI mode + clear AI context**; a `command-not-found` → AI turn that continues (or starts) the current conversation.
- [ ] The stray "command not found" line is suppressed while in AI mode (clean terminal).
- [ ] `spawn_subagent` offloads a sub-task to a fresh context and returns a summary.

**System prompt + read-only + safety**
- [ ] The Basher system prompt (identity, tools, style, safety) is applied to every conversation.
- [ ] **Read-only mode**: a topbar toggle, on/off mid-conversation; when on, the AI may inspect/read but mutating tool calls are blocked (enforced by prompt + by Basher).
- [ ] **Destructive-command approval**: before a heuristically-risky command, an inline `allow? [y/N/edit]` prompt. Policy configurable: confirm-risky-only (default) / confirm-all / auto-approve.

**Context management**
- [ ] Append-only message buffer with per-message token counts.
- [ ] Per-call assembly: system + rolling summary + recent messages (full fidelity) + current input.
- [ ] Compressor with soft (~60%) / hard (~80%) thresholds derived from the configured `context_size`; compresses old tool outputs + intermediate reasoning + finished sub-tasks; never compresses user messages, the system prompt, or the last N turns; dedups identical repeated tool calls.
- [ ] **Context ring** in the topbar: a radial gauge showing % of `context_size` used (green → yellow → red near thresholds).

**AI-panel rendering**
- [ ] An AI turn renders a structured, streaming panel: `thinking…` (collapsible reasoning), `ran: <cmd>` (command + duration + collapsible output), `reading/wrote/search` blocks, `(compressing: …)` notices, and a non-collapsible `Answer:`.
- [ ] The whole trace collapses to a one-line `▸ trace (N steps)` summary; the Answer stays visible.
- [ ] Panel topbar: `🤖 Basher AI` + read-only badge + context ring + a stop control (`Esc` cancels the loop and returns to the shell).

**Conversation state**
- [ ] Each AI conversation persists to `~/.config/basher/sessions/<ts>.json` (messages + rolling summary + commands run).
- [ ] Each conversation gets a short auto-generated title.
- [ ] (`:conversations` to list/reopen and `:clear` to drop the current context are follow-ups, not required here.)

## Implementation

### Phase A — Open Terminal sidecar (Basher-managed)
1. `uv` bootstrap: detect a Basher-private `uv` (`~/.local/share/basher/uv/…`); if absent, install via the official installer into that location. Use that binary (never the system one).
2. Open Terminal install/run: `<uvx> open-terminal@<PIN> run --host 127.0.0.1 --port <free> --api-key <generated>` (uvx caches the pinned package).
3. Free-port allocation: bind a TCP socket to port `0`, read the assigned port, close it.
4. API key: generate a random key; never store it in git.
5. Health-check loop on `GET /health` (Bearer) with a timeout; surface a clear error on failure.
6. Runtime state file `~/.config/basher/open-terminal.json` (`{pid, port, api_key, version, started_at}`); on relaunch, health-check the saved port and reuse or restart.
7. Teardown: `SIGTERM` on Basher exit; clean up the state file.

### Phase B — LLM client (agent edition)
8. Extend the task-002 client: `chat(messages, tools, tool_choice) -> stream of events`.
9. Parse the SSE stream into events: `ContentDelta`, `ToolCall{name, args}`, `Reasoning` (if present), `Done`.
10. Keep the single-client-path rule; map HTTP/parse errors to human-readable `AppError`s.

### Phase C — Tool system (MCP-style)
11. `Tool` trait + `ToolRegistry` (builds `tools[]`, dispatches by name).
12. Open Terminal tools: `run_command` (`POST /execute` with `wait`/`tail`), `read_file`, `write_file`, `list_dir`, `search`; all send `X-Session-Id` = conversation id.
13. `web_search` (SearXNG), `spawn_subagent`, Basher self-mgmt tools.

### Phase D — Agent loop
14. The loop: assemble prompt → stream LLM → if `tool_calls`, execute each (respecting read-only/approval) and append results, continue; else final content.
15. Runaway ceiling (high, configurable). Long `run_command` → background + poll `/process/{id}`, streaming output.
16. Emit a structured `AgentEvent` stream to the renderer.

### Phase E — Sticky conversation
17. Integrate with the task-001 seam: real command → shell + clear AI context; `command-not-found` → AI turn (continue/start). Suppress the stray "command not found" line in AI mode.
18. `spawn_subagent`: spawn a fresh-context run of the same model + tools, return the summary as the tool result.

### Phase F — System prompt + read-only + safety
19. The system prompt constant (identity, tools, style, safety, read-only clause).
20. Read-only mode: topbar toggle; block mutating tool calls when on.
21. Destructive-command approval prompt + configurable policy.

### Phase G — Context management
22. Message buffer (append-only, token counts) + per-call assembly.
23. Compressor (soft/hard thresholds from `context_size`; protected ranges; dedup).
24. Topbar context ring (radial gauge, % of `context_size`, color by threshold).

### Phase H — AI-panel rendering
25. The AI panel: streaming structured blocks (thinking / ran / reading / wrote / search / compressing / Answer), collapsible trace, panel topbar (badge + context ring + stop), `Esc` → shell.

### Phase I — Conversation state
26. Persist conversations to `~/.config/basher/sessions/<ts>.json`; auto-title.

## Dependencies

- **Task 001** (done): the `command-not-found` seam, the HUD topbar, the event loop.
- **Task 002** (the LLM-client + config portions): the minimal LLM client (`list_models`, `test`) and the config module/schema are built there; task 003 extends the client with tool-calling + streaming and consumes the `llm`/`tools` config. Build 002's client/config first (or in parallel up to that point).

## Definition of Done

- [ ] `cargo build` / `cargo build --release` succeed; `cargo clippy` clean; no `.unwrap()`/`.expect()` in production paths.
- [ ] Unit tests for: free-port allocation, API-key generation, tool dispatch, the loop's tool-call handling, read-only blocking, destructive-command detection, context assembly + compression thresholds, context-ring percentage, conversation persistence.
- [ ] End-to-end: a `command-not-found` input runs the full agent loop against a real (or mocked) Open Terminal + LLM and renders the trace; a real command returns to the shell and clears the context.
- [ ] A mocked Open Terminal + mocked LLM let the loop be tested deterministically without network.
- [ ] `CHANGELOG.md` updated; ADRs DC-014…DC-017 written; card moved to `tasks/done/`.
