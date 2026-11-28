# 095 — MCP servers: agent-guided setup, and their tools in the registry

- **Type**: feature
- **Phase**: Phase 3 — tool integration, the bucket DC-005 already called "the
  MCP-style tool registry" (see `plans/done/initial-architecture-and-tasks.md`
  § Phase 3). Already on the README roadmap ("MCP tool server protocol support").
- **Status**: **Scoped and locked — no implementation.** One gate before code:
  the MCP wire-protocol research session (the owner will schedule it). Every
  protocol detail below describes the standard MCP shape *from memory* and must
  be verified against the current spec before step 2 starts.
- **Origin**: owner request — *"We need to add support for connecting to MCP servers. This way, a user must be able to ask the basher agent to help them set up connection to an MCP server, and have the agent accomplish that all by themselves (instead of or in addition to a setting entry, but in this case we prioritize the agent can save it all, because this allows us to have a guided setup automatically where the user can give the endpoint, the bearer, etc and have the agent write the setting files)."* Owner decisions across two sessions: agent owns the UX / app owns the write; a read-only MCP section in `:settings` that routes to the agent; **both** transports (stdio **and** HTTP/SSE); one per-server policy word (`off | ask | allow`) defaulting to asking; a generalized approval gate; `tools`-only v1; bearer in `config.json`; managed stdio servers; tool names `mcp__server__tool`; an added server is live next turn; the agent researches the *procedure* (only the mechanism is taught).

## Description

Let a user connect Basher to **MCP servers** and have their tools appear to the
assistant like any native tool, with the whole setup done by *asking the agent*:
the user says "connect me to my MCP server at … with this token", the agent
collects what it needs, and the connection is saved and live — no hand-editing
of files.

Two halves, one feature:

1. **The agent-guided setup (primary UX).** The assistant is taught the MCP
   *mechanism* (what a server is, where it is configured, that it can be added,
   tested and removed) and walks the user through it in conversation — the shape
   of DC-079 (skills: "a mechanism you own, not a fixed list"). The agent does
   not hand-write `config.json`; it calls a Basher action that **validates,
   writes through `Config`, and hot-reloads + connects** (owner decision:
   *agent owns UX, app owns the write*).
2. **MCP tools in the tool registry.** A configured server's tools are
   discovered and registered as real tools for the next turn, so the model can
   call them; they obey the honesty rule (only registered tools are advertised),
   read-only mode, and the per-server `policy` gate.

Plus the smallest possible permanent surface: a **read-only `:settings` section**
that lists the configured servers and their status, with a row whose action is
"set this up with the assistant" (DC-050 parity in spirit — the panel is the
surface, the agent is the wizard).

### Acceptance criteria

- A user can, purely by talking to the assistant, add an MCP server (HTTP/SSE
  with a bearer, or a local stdio command), see it validated/tested, and then
  have its tools available on the next turn.
- The assistant can also **list**, **test**, and **remove** servers the same way.
- A bad endpoint/command/token produces a clear, actionable error (and the
  config is never left malformed).
- The `:settings` panel lists servers + status and offers the guided setup.
- MCP tools respect read-only mode and the per-server `policy`.
- The bearer/secret never appears in the transcript, logs, or a tool's error.

### Scope lock (v1)

**In:** two transports (HTTP/SSE, stdio); the `mcp` tool
(`list | add | test | remove`); tool discovery and per-turn registration as
`mcp__server__tool`; one `policy` per server (`off | ask | allow`) with a
generalized tool-shaped approval prompt; read-only enforcement; bearer
redaction; the always-on prompt **mechanism** section; a read-only `:settings`
MCP section with "set up with the assistant"; managed stdio lifecycle
(spawn/supervise/teardown, stderr to the state log); make `tools` work
(`initialize`, `tools/list`, `tools/call`, `ping`, `shutdown`, reconnect on
drop, invalidate on `tools/list_changed`).

**Out (deliberately, each with an ADR line):** `resources`, `prompts`,
`sampling`, `roots`; OAuth (a bearer token only — static header); auto-install
of Node/Python (`npx`/`uvx` must already exist); per-conversation/per-cwd
servers (servers are global config); a full manual editor in `:settings` (the
panel lists and routes to the agent); Windows stdio (tier 3, deferred like the
rest of DC-025).

## Architecture

Read before starting: `src/config/mod.rs` (the schema and `save`),
`src/tools/mod.rs` (`build_default_registry` — built **per turn**),
`src/tools/open_terminal.rs` (the `Tool` trait + the JSON-Schema parameters),
`src/agent/prompt.rs` (the honesty rule + the DC-079 skills section),
`src/agent/events.rs` (`AppAction` / `AgentEvent::AppActionRequested`),
`src/sidecar/mod.rs` + `src/sidecar/searxng.rs` (a supervised process, a connect
probe, a `[Test]`), `src/settings/*` (rows/actions/sub-flows), `src/ai/trust.rs`
(the approval gate), `DECISIONS.md` DC-005, DC-014, DC-025, DC-026, DC-037,
DC-050, DC-053, DC-062, DC-079.

Facts that shape the design (verified this session):

- `Config` is `#[serde(default, rename_all = "snake_case")]` with **no**
  `deny_unknown_fields`; `Config::save` re-serializes the struct. So an unknown
  `mcp` key written by the agent is **silently dropped**, and the running app
  never reloads from a raw file write. The schema must exist *and* the write
  must go through Basher. (This is why the owner chose "app owns the write".)
- `build_default_registry` runs **per turn** from the live config, so a server
  added mid-conversation is available on the **next** turn with no restart.
- `write_file`/`read_file`/`list_dir` exist only while the Open Terminal sidecar
  is up, are blocked by read-only, and are **not** behind the approval gate.
  MCP must not depend on that sidecar for its own config writes.
- The approval gate is **command-shaped** (`ApprovalRequested { id, command }`);
  an MCP tool call has no command string, so a tool-shaped prompt is needed.
- `Tool::parameters` is already OpenAI-style JSON Schema, and MCP's `tools/list`
  gives exactly that — the adapter is thin. `src/tools/mod.rs` already calls the
  registry "the MCP-style tool system" (DC-005).

## Design sketch

**Config** (new `Config.mcp`, default empty):

```
mcp: {
  servers: [
    { name: "linear", transport: "http", url: "https://…/mcp",
      bearer: "…",                            // owner decision: in config.json
      policy: "ask",                          // "off" | "ask" | "allow"
      allow_tools: [], deny_tools: [], timeout_secs: 30 },
    { name: "files", transport: "stdio",
      command: "npx", args: ["-y","@modelcontextprotocol/server-filesystem","/tmp"],
      env: { "FOO": "bar" }, policy: "ask", timeout_secs: 30 }
  ]
}
```

Two switches became one: `policy` (`off` is `enabled: false`, `ask` prompts per
MCP tool call, `allow` runs freely). The bearer lives in `config.json` (the same
place as `llm.api_key` and `tools.fetch.api_key`); no `bearer_env` indirection in
v1.

**New modules** (proposed):
- `src/mcp/mod.rs` — the client seam: `McpClient` with `initialize`,
  `list_tools`, `call_tool`, `shutdown`; two transports.
- `src/mcp/http.rs` — HTTP/SSE (streamable HTTP) via the existing `reqwest`
  blocking client; bearer header; reconnect on drop.
- `src/mcp/stdio.rs` — spawn a child, newline-delimited JSON-RPC on
  stdin/stdout; the **new OS seam** (spawn, kill, cwd on spawn, and the
  login-shell resolution of a bare `command`) — DC-025/DC-060: behind a named
  seam, tier 1 Linux / tier 2 macOS, Windows deferred.
- `src/mcp/registry.rs` — `McpTool` implementing `crate::tools::Tool`; name
  `mcp__<server>__<tool>`; `parameters()` = the discovered schema;
  `execute()` forwards to `call_tool` and redacts the bearer from errors.
- `src/tools/mcp.rs` — the assistant's lever: `mcp` tool with actions
  `list | add | test | remove` (validates, writes through `Config`, reloads,
  connects/tears down). This is the "app owns the write" half.
- `src/mcp/lifecycle.rs` — the manager: connect on load, discover + cache
  schemas, **spawn and supervise the stdio child** (owner decision: Basher
  manages the server, it does not merely attach), restart a dead child, teardown
  on exit / removal / config change; state/log under the state dir (the sidecar
  pattern).

**Prompt** (`src/agent/prompt.rs`): an always-on **MCP section** beside Skills
(DC-079's rule) teaches the *mechanism*: MCP exists, the `mcp` tool can
list/add/test/remove, servers live in `config.json`, an added server is available
next turn, and the current servers + status are listed as state. Whether the
*procedure* (what to ask, how to validate) is a seeded skill or left to the
agent's own research is open (question 3); the owner's lean is **agent
researches**, with this mechanism as the floor.

**Primitives in v1** (owner decision: tools only, plus the minimal lifecycle):
`initialize`, `tools/list`, `tools/call`, `ping`, `shutdown`, reconnect on drop,
and invalidate the cached schemas on `notifications/tools/list_changed`.
Deliberately deferred, each with a rationale in the ADR: `resources` (data, not
actions — becomes one synthesized read tool later), `prompts` (maps onto skills
— a bridge, not a v1 tool), `sampling` (a server spending Basher's tokens via
the one LLM path — likely never, or gated hard), `roots` (a filesystem-permission
surface — a per-server setting at most).

**Settings** (DC-050): a read-only `MCP servers` section in `:settings` — one
row per server (name + `connected`/`error`) and a "Set up an MCP server with the
assistant…" action that closes the panel and starts/queues an assistant turn
(the `basher {action: settings}` path inverted).

**Trust** (owner decision): one `policy` word per server — `off` (not
registered), `ask` (routes each MCP tool call through a new *tool-shaped*
approval prompt), `allow` (runs freely). Read-only mode always blocks mutating
calls and never blocks reads. The gate is generalized (owner decision) so the
existing `ApprovalRequested` carries a tool name + a short argument summary
instead of only a command string.

**Secrets**: the bearer is stored in `config.json` (owner decision; the same
place as `llm.api_key` and `tools.fetch.api_key`). Redact it everywhere it could
surface (transcript, tool errors, the state/log file).

## Requirements

1. `Config.mcp` schema + `Default` (empty) + round-trip tests; unknown-key safety
   (a future field must not be dropped by an older binary — document the policy).
2. The client seam with **both** transports, each with a pure, testable core.
3. The `mcp` tool: `list`, `add`, `test`, `remove`, with validation and a
   human-readable result; add/test must be non-destructive on failure.
4. Per-turn registration of a connected server's tools; the prompt advertises
   exactly what is registered.
5. Per-server `policy` (`off | ask | allow`) + the generalized tool-shaped
   approval prompt; read-only enforcement.
6. The always-on prompt section teaching the **mechanism** only (the procedure
   is the agent's own research; a seeded `mcp-setup` skill is the conditional
   fallback), with the mechanism wording pinned by a prompt test.
7. The read-only `:settings` MCP section + "set up with the assistant".
8. Teardown of stdio children on exit / on server removal / on config change.
9. Redaction of the bearer in all output paths.
10. v1 = `tools` only (resources/prompts/sampling/roots deferred, each with an
    ADR rationale).
11. i18n keys in both catalogues; a `scripts/smoke_mcp_*.py` PTY harness for the
    agent-driven flow.

## Implementation plan

1. **Schema + config plumbing.** `McpConfig`/`McpServer` in `config/mod.rs`,
   defaults, round-trip + unknown-field tests. No behaviour yet.
2. **HTTP/SSE transport + `test`.** `mcp/http.rs` client: `initialize`,
   `tools/list`, `tools/call`, `ping`. Unit-test the JSON-RPC framing against a
   stub server (the `smoke_searxng`/`fetch` stub pattern); a real `[Test]`.
3. **The `mcp` tool (http only).** `add | test | remove | list`, writing through
   `Config`, with validation and reload. Prove the agent-driven flow in a smoke
   test with a stub MCP server.
4. **Registry adapter + prompt.** Register `mcp__…` tools per turn; add the
   prompt section; make the assistant actually call one in a smoke test.
5. **Policy + read-only + redaction.** The generalized tool-shaped approval
   prompt; read-only blocks mutating calls; the bearer never prints.
6. **stdio transport + lifecycle.** Resolve a bare `command` through the login
   shell; spawn/supervise a child, newline JSON-RPC, stderr to the state log,
   teardown on exit/removal; the portability seam; an `npx`/`uvx` smoke.
7. **Settings section** (+ seeded skill only if needed). The read-only listing
   and the "set up with the assistant" action; add the `mcp-setup` seed only if
   step 4's smoke shows the agent does not reach the flow on its own.
8. **Docs + version + ADR.** README (a feature bullet + the config reference),
   `DECISIONS.md` (one DC for MCP; it likely supersedes nothing but must state
   its relationship to DC-005/DC-050/DC-079), CHANGELOG session summary, minor
   version bump.

## Decisions (locked)

- **Bearer storage — `config.json`.** The token goes next to `llm.api_key` and
  `tools.fetch.api_key`; no `bearer_env` indirection in v1.
- **stdio servers are managed, not attached.** Basher spawns from
  `command`/`args` and supervises the child, like the llama/SearXNG sidecars.
- **stdio launcher resolution — absolute path or a login-shell-resolved bare
  command.** A server's `command` may be an absolute path or a bare name
  (`npx`, `uvx`, `python`). A bare name is resolved through the user's **login
  shell** (`$SHELL -lic 'command -v <name>'`, the existing shell seam of
  DC-025/DC-060) and the resolved absolute path is recorded — *not* the Basher
  process `PATH`, which misses `nvm`/`pyenv`/Homebrew paths a shell rc adds. The
  resolved path is shown to the user and can be pinned by hand. Never
  auto-install Node/Python: a missing launcher is a clear error naming the
  install command. `npx -y` downloads on first run, so `test` uses a generous
  timeout and reports progress. A server may carry `env` (extra variables) and
  `cwd` (defaults to the user's home).
- **One policy word per server**: `off | ask | allow`, replacing separate
  `enabled` + `trust`.
- **The approval gate is generalized**, not duplicated: `ApprovalRequested`
  gains a tool name + a short argument summary (and keeps the `y`/`n` keys).
- **v1 primitives: `tools` only**, plus the minimal lifecycle (`initialize`,
  `tools/list`, `tools/call`, `ping`, `shutdown`, reconnect-on-drop,
  invalidate-on-`tools/list_changed`).
- **Tool naming**: `mcp__server__tool` (the MCP convention); names are proven
  collision-free against the native tools and within the provider's
  function-name limits by a test.
- **Reload semantics**: an added/removed server takes effect on the **next
  turn** (the registry is built per turn); the *current* turn's tool set is
  fixed, and the `mcp` tool's result says so explicitly (the honesty rule).
- **The guided procedure is the agent's own research**; only the *mechanism* is
  taught (DC-079's rule — the agent is told the capability exists, so it can
  never claim MCP does not exist). The mechanism wording is pinned by a prompt
  test. A seeded `mcp-setup` skill is a **conditional fallback**: added only if
  the step-4 smoke shows the agent does not reach the flow on its own. (The
  alternatives — a hard-coded procedure in the prompt, or a seed from the start
  — were weighed and rejected; the seed stays available if needed.)
- **Version/phase**: Phase 3.

## Gate before implementation

- **The MCP wire protocol must be verified against the current spec** before
  step 2 — a real capture of `initialize`, `tools/list`, `tools/call`, the
  transport handshake (HTTP/SSE vs streamable HTTP) and the notification names.
  Everything here describes the standard shape *from memory* and must not be
  treated as authoritative until checked. The owner will schedule this
  research session.

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass; `cargo fmt --check` clean
- [ ] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [ ] CONVENTIONS.md rules respected (no unwrap, single LLM client path)
- [ ] Reachable from `:settings` (DC-050 — the read-only section + the route to
      the agent)
- [ ] Crate version bumped (a feature → `y`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written (the MCP decision)
- [ ] Task card moved to `tasks/done/`

## References

- DECISIONS.md DC-005 (MCP-style tools), DC-014 (sidecar lifecycle), DC-025
  (path/OS seams), DC-026 (honest tool list), DC-037 (sidecar probes),
  DC-050 (settings parity), DC-053/DC-062 (managed local model), DC-079 (skills
  are a mechanism)
- `scripts/smoke_searxng_real.py`, `scripts/smoke_fetch_real.py`,
  `scripts/smoke_settings_parity.py` (the patterns the MCP smoke reuses)
- MCP spec (JSON-RPC: `initialize`, `tools/list`, `tools/call`, `resources/*`,
  `prompts/*`) — **verify against the current spec before step 2**; the card
  describes the standard shape from memory.
