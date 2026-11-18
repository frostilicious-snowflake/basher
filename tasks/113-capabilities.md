# 113 — Capabilities: the agent writes and runs its own tools

- **Type**: feature
- **Phase**: Phase 3 — the extension surface (DC-005's tool registry, DC-023's
  skills/plugins, DC-079's "teach the mechanism").
- **Status**: **Scoped — no implementation.** One gate before code: the owner
  picks the folder name / its relationship to the reserved `plugins/`
  (open question 1) and confirms the v1 runtime set (open question 2).
- **Origin**: owner request — *"Make sure basher has a place under its own
  config folder to create software and code that it can run. This allows
  basher to extend its capabilities. So for example, even without the RAG
  feature a user could ask basher 'I need a way to add RAG here, can you help
  me?' and it basically extends itself by creating an external call (installing
  everything needed etc, including maybe git, etc). This might be a candidate
  for native skill AND a systemprompt update. … the idea is that it keeps
  everything like that in its own config folder and a record of what's there.
  I mean, it could be a simple script as well."*

## Description

Give Basher a **capability home**: a folder under the config directory where
the assistant can **create small tools (scripts) that Basher then exposes as
real, callable tools** — so a user can say *"I need a way to add RAG here, can
you help me?"* and the agent builds the thing (a script that talks to an
external service, installing whatever it needs), leaves a record, and from the
next turn it is a first-class tool with a name, a description and typed
parameters.

Three parts, one feature:

1. **The home.** `capabilities/<name>/` under the config dir: a
   `capability.toml` manifest (name, description, parameter JSON-schema, the
   command to run, runtime, dependencies, policy), the entrypoint script, and
   a `README.md`. The agent writes these (through a validated action, not raw
   hand-editing — the card-095 rule).
2. **The mechanism.** The folder is re-read every turn and each enabled
   capability is **registered as a tool** (the same adapter shape MCP tools
   use, card 095). The agent gets a `capability` tool
   (`list | read | create | test | remove | install`) to manage them, and the
   system prompt carries an always-on **capabilities mechanism** section beside
   Skills (DC-079's rule) with the installed capabilities listed as state.
3. **The record.** A `capabilities/index.jsonl` ledger (append-only, the
   journal's shape) records every create/update/remove with a timestamp and a
   one-line "what it needs"; `:capabilities` lists them for a human, and the
   `:settings` panel shows them read-only.

### Why this makes sense (the steelman)

- **It adds no new trust surface.** The agent can *already* write files and run
  commands (`write_file` + `run_command` through the Open Terminal sidecar).
  Today it does so ad hoc: an unremarkable script in an unremarkable place,
  no name, no typed parameters, no record, no way to call it again except by
  remembering the path. Capabilities **organize what already exists** — a
  stable home, a manifest, discovery, honest registration as a tool, and a
  ledger — without granting anything the model could not already do. The
  approval gate, read-only mode and the journal keep applying to the run.
- **It closes DC-023's deferral in the lightest possible form.** DC-023
  reserved `plugins/` and deferred "a plugin system". The deferred thing was an
  in-process runtime (an ABI, linked code). This card is the **process-based**
  form: a script Basher runs as a child, JSON/CLI in, text out — no ABI,
  language-agnostic, cross-platform, and safe by construction (a crashed
  capability is a failed tool result, not a crashed Basher).
- **It is the local half of card 095's MCP story.** An MCP server is a
  *remote/shared* tool; a capability is a *local, agent-authored* one. They
  should share the registry adapter, the per-tool policy gate and the "agent
  owns UX, app owns the write" pattern rather than duplicate it.
- **It fits the project's own instruction to the model.** The prompt already
  says *"the user extends your world (skills, notes, settings)"* and *"when you
  are unsure what you can do, look it up"* (prompt.rs). Capabilities give that
  sentence something to point at, exactly as DC-079 did for skills.
- **It is self-contained.** No docker, no root: a bash script runs as-is, and
  Python runs on the private `uv` already installed for the sidecars (DC-014)
  — `uv run --with <deps>` needs no system Python and no per-capability venv to
  maintain by hand.

### Acceptance criteria

- A user can ask the assistant for a capability in plain language; the agent
  creates it (manifest + script), and on the **next turn** it is a callable
  tool with a name, description and typed parameters.
- The assistant can `list`, `read`, `test`, `remove` and (from a git URL)
  `install` capabilities the same way.
- A capability's call goes through the normal approval gate and respects
  read-only mode; a capability can declare itself read-only-safe.
- Everything lives under `~/.config/basher/capabilities/` with a ledger entry;
  `:capabilities` lists what is there and what each one needs.
- A malformed manifest degrades to a warning (never a crash), like a broken
  skill file.
- The prompt teaches the **mechanism** (so the model never answers "I cannot
  extend myself"), and a seeded skill documents the *procedure*.
- i18n keys in both catalogues; a `scripts/smoke_capabilities.py` PTY harness.

### Scope lock (v1)

**In:** the `capabilities/<name>/` home + the `capability.toml` manifest; the
per-turn registration of each enabled capability as a tool (shared adapter with
card 095); the `capability` management tool
(`list | read | create | test | remove | install`); the always-on prompt
**mechanism** section + installed-as-state; a seeded `extend-yourself` skill;
the `capabilities/index.jsonl` ledger; the runtimes **bash** and **uv-python**
(with `dependencies` installed via `uv run --with`); an optional `git` source
(managed clone into the home); per-capability policy (`off | ask | allow`);
read-only enforcement; the `:capabilities` built-in; a read-only `:settings`
listing; i18n; a smoke harness.

**Out (deliberately, each with an ADR line):** an **in-process plugin ABI**
(WASM/dylib/`libloading`) — DC-023's deferral stands for that form; a public
**marketplace/registry** of capabilities; capability-to-capability calls;
auto-update or version resolution beyond a recorded `version`; a capability
that *replaces* a native tool (capabilities may never shadow a built-in name);
Node/Deno runtimes (a later add to the runtime table); Windows (tier 3,
deferred like the rest of DC-025).

## Architecture

Read before starting: `src/skills.rs` (the folder + manifest + re-read +
seed-once pattern, and `plugins_dir()`), `src/tools/load_skill.rs` (the tool
shape), `src/tools/mod.rs` (`build_default_registry`, built **per turn**),
`src/tools/basher.rs` (the "app owns the action" pattern), `src/tools/
open_terminal.rs` (the `run_command` the capability execution reuses),
`src/sidecar/uv.rs` (the private `uv`), `src/agent/prompt.rs` (the DC-079
mechanism-and-state pattern), `src/config/mod.rs` (the schema), `src/settings/*`,
`src/input/builtins.rs` + `src/input/palette.rs`, `locales/`. Decisions:
DC-005, DC-014, DC-017, DC-023, DC-024, DC-025, DC-028, DC-050, DC-079, DC-096.

Facts that shape the design (verified this session):

- **`plugins/` is reserved and unused.** `src/skills.rs` exposes
  `plugins_dir()` and writes a placeholder `README.md`; **nothing reads it**
  (DC-023: *"a plugin system is deliberately deferred"*). This card is the
  system that folder was reserved for (in its process-based form).
- **Skills are data, never code** (DC-023) — the manifest/index/re-read/seed
  *machinery* is reusable, but a capability is the code counterpart a skill
  can never be.
- **The registry is built per turn** (`build_default_registry`), so a
  capability the agent writes is live on the **next** turn with no restart —
  exactly like a new skill (DC-079).
- **The agent already runs commands** through the Open Terminal sidecar
  (`run_command`, `write_file`, `read_file`, `list_dir`, `search`), with the
  approval gate (`ApprovalRequested`), the journal (DC-024) and read-only mode
  (DC-017) already wired. **v1 executes a capability through that same path** —
  a capability is a manifest that renders to a command line — so none of that
  machinery is rebuilt.
- **The private `uv` exists** (`src/sidecar/uv.rs`): `uv run --with <deps>`
  gives Python + dependencies with no system Python and no hand-managed venv.
- **The prompt already teaches mechanisms** (skills, DC-079) and tells the
  model to *check* its capabilities; the capabilities section is the same shape.
- **A bare launcher must resolve through the login shell**, not Basher's
  `PATH` (the card-095 finding): `node`/`python` a user has via `nvm`/`pyenv`
  is invisible to the Basher process. v1 sidesteps this for Python by using the
  managed `uv`; `bash` is absolute; any other runtime resolves through the
  shell seam (DC-025/DC-060).

### Design sketch

**The home** (`~/.config/basher/capabilities/<name>/`):

```toml
# capability.toml — a capability is a manifest + a script the agent wrote.
name = "rag-search"
description = "Search a local Chroma/Qdrant collection and return the top hits"
version = "1"
created = "2026-11-18"
source = "agent"            # or a git URL, when installed

runtime = "uv"              # "bash" | "uv"   (uv = private Python + deps)
entrypoint = "main.py"      # relative to this folder
dependencies = ["requests"] # uv run --with requests …
# The command template: {param} placeholders are substituted, shell-quoted.
run = "python {entrypoint} --query {query} --limit {limit}"
cwd = null                  # null = the conversation's cwd
timeout_secs = 30

policy = "ask"              # "off" | "ask" | "allow"
read_only = true            # safe under :ro (a pure read)

[parameters]                # JSON-schema object handed to the model
type = "object"
properties = { query = { type = "string" }, limit = { type = "integer" } }
required = ["query"]
```

**New modules** (proposed):

- `src/capabilities/mod.rs` — manifest parse/validate, `load_current()` (the
  per-turn re-read, `skills.rs`'s shape), the ledger
  (`capabilities/index.jsonl`, append-only, torn-line tolerant like the
  journal), and `render_command()` (the `{param}` substitution with safe
  quoting — the one security-sensitive pure function, unit-tested).
- `src/tools/capability.rs` — two things: (a) the **management tool** the
  agent calls (`list | read | create | test | remove | install`), and (b) the
  **per-capability `Tool` adapter** (`name`/`description`/`parameters` from the
  manifest; `execute` renders the command and dispatches it through the
  existing Open Terminal client). Names are collision-checked against every
  native tool and against each other by a test.
- `src/skills.rs` — a fourth seed: `extend-yourself` (the *procedure*: when a
  capability is the right answer vs a skill, the manifest format, that it is
  live next turn).
- `src/agent/prompt.rs` — the always-on **capabilities mechanism** section
  (beside Skills) with installed capabilities as state.
- `src/input/builtins.rs` — `:capabilities` (`list | read <name> | rm <name>`)
  + palette rows.
- `src/settings/*` — a read-only `Capabilities` listing in the Tools section
  (the card-095 "the panel lists, the action routes to the agent" pattern).

**Registration and execution.** Each enabled capability becomes a `Tool` whose
`parameters()` is the manifest's JSON schema; `execute()` renders
`capability.toml`'s `run` template with the model's arguments and dispatches it
through the Open Terminal `run_command` path. That reuses process spawn, cwd,
logging, `list_commands`/`kill_command`, the approval gate, the journal and
read-only in one move. A `policy = "ask"` capability routes each call through
the gate; `"allow"` runs freely (the user trusted it); `"off"` is not
registered. Read-only mode refuses a capability whose manifest is not
`read_only = true`.

**The record.** `capabilities/index.jsonl` — one line per
`create | update | remove | install` with `ts`, `name`, `version`, `source`,
and a `needs` summary (`deps`, `runtime`, `network?`). `:capabilities` renders
it; the panel lists the folder. The manifests themselves are the durable record;
the ledger is the audit trail.

**The skill.** A seeded `extend-yourself` recipe documents the *procedure* —
the mechanism is taught always (prompt), the "how to design one well" is a
recipe (DC-079's split). If the step-6 smoke shows the agent reaches the flow
on its own, the seed can be dropped to an example only.

**Safety.** Capabilities may never shadow a native tool name. A capability's
run is a normal `run_command` under the hood, so the hard-deny set, the journal
and read-only all apply; the manifest cannot widen what the gate allows. The
ledger makes an agent-created tool auditable after the fact.

## Requirements

1. `capability.toml` parse/validate with the tolerant, never-crash rule
   (`skills.rs`): a bad file is a warning, not an error.
2. `load_current()` — the per-turn re-read; a capability added by the agent is
   registered on the next turn.
3. The pure `render_command()` with shell-safe `{param}` quoting (unit-tested
   against injection: spaces, quotes, `;`, `$(…)`, newlines).
4. The per-capability `Tool` adapter; name collision-checks against native
   tools and other capabilities (a test).
5. Execution through the existing Open Terminal `run_command` path; a
   non-zero exit is a failed `ToolResult`, never a panic.
6. The `capability` management tool (`list | read | create | test | remove |
   install`), writing through Basher (validated), not raw hand-edits.
7. Per-capability `policy` (`off | ask | allow`) + read-only enforcement
   (`read_only` manifests only under `:ro`).
8. The always-on prompt **mechanism** section + installed-as-state, pinned by a
   prompt test; the seeded `extend-yourself` skill.
9. The `capabilities/index.jsonl` ledger (torn-line tolerant) + `:capabilities`.
10. `git` install: clone a capability from a URL into the home, record it, and
    report a missing `git` clearly (the DC-037 `git_available` precedent).
11. `uv`-python runtime: `uv run --with <deps>`; a missing `uv` degrades to a
    clear error (it bootstraps with the sidecars, DC-014).
12. The `:settings` read-only listing; i18n keys in both `en` and `sv`; a
    `scripts/smoke_capabilities.py` PTY harness (agent creates a capability →
    next turn it is callable → the gate fires → the ledger has a row).

## Implementation plan

1. **Manifest + loader + ledger.** `src/capabilities/mod.rs`: parse/validate,
   `load_current`, the ledger, `render_command` (pure, unit-tested). No tools
   yet.
2. **The adapter + execution.** The per-capability `Tool`, dispatched through
   the Open Terminal client; name collisions; a smoke with a hand-written
   capability.
3. **The management tool.** `list | read | create | test | remove` writing
   through Basher; the agent-driven flow in a smoke test.
4. **Prompt + skill.** The mechanism section, the installed-as-state listing,
   the seeded `extend-yourself` skill; a prompt test pinning the wording.
5. **Policy + read-only.** The per-capability `policy` word and the read-only
   rule; a test that a `read_only = false` capability is refused under `:ro`.
6. **`uv`-python + `git` install.** `dependencies` via `uv run --with`; the
   `install` action (clone + record); the missing-`git`/missing-`uv` messages.
7. **Surfaces.** `:capabilities`, the `:settings` listing, palette rows, both
   catalogues.
8. **Docs + ADR.** README (a feature bullet + the roadmap item), `DECISIONS.md`
   (one DC; it supersedes DC-023's deferral for the *process-based* form and
   states the relationship to DC-005/DC-050/DC-079 and card 095's MCP),
   CHANGELOG session summary, minor version bump when implemented (a feature →
   `y`).

## Decisions (locked)

- **A capability is a manifest + a process, never linked code.** No ABI, no
  in-process loading; DC-023's deferral stands for the ABI form.
- **v1 executes through the existing `run_command` path.** The gate, journal,
  read-only, kill and logging are reused, not rebuilt; a capability is a
  manifest that renders to a command line.
- **The agent owns the UX, Basher owns the write** (card 095's rule): a
  validated `capability` tool action writes the manifest/script, never a raw
  hand-edit.
- **Capabilities may never shadow a native tool name** (honesty rule, task 026).
- **The mechanism is always taught; the procedure is a seeded skill**
  (DC-079's split).
- **Everything lives under the config folder with a ledger row** (the owner's
  requirement).
- **Per-capability `policy` (`off | ask | allow`)** mirrors the MCP policy
  (card 095) — one trust word, reused.

## Open questions

1. **Folder name and the reserved `plugins/`.** This card proposes
   `capabilities/` (a capability is a *process*, not code linked into Basher)
   and leaves `plugins/` reserved for a possible in-process runtime. The
   alternative is to make `plugins/` the home and retire its "reserved"
   README. Owner's call.
2. **v1 runtime set.** `bash` + `uv`-python (proposed). Is a `node`/`deno`
   runtime wanted in v1, or is it a later table entry?
3. **`run` templating vs JSON-on-stdin.** v1 substitutes `{param}` into a
   command template (reuses `run_command` verbatim, needs careful quoting).
   The alternative — JSON args on stdin — is cleaner for complex args but
   needs stdin plumbing the sidecar's `run_command` does not do today. Keep
   the template for v1?
4. **Should the seed skill exist at all?** DC-079's rule says teach the
   mechanism always and let the procedure be the agent's own research; the
   seed is a conditional fallback. Confirm at step 4.
5. **Ledger retention.** The journal prunes by age/size (DC-024). Does the
   capability ledger need retention, or is it small enough to keep forever
   (it is one line per change)?

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass; `cargo fmt --check` clean
- [ ] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [ ] CONVENTIONS.md rules respected (no unwrap; single LLM client path;
      OS work behind a seam)
- [ ] Reachable from `:settings` (DC-050 — the read-only listing + the route
      to the agent)
- [ ] Crate version bumped (a feature → `y`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written (supersedes DC-023's deferral for the process-based form)
- [ ] Task card moved to `tasks/done/`

## References

- DECISIONS.md DC-005 (tool registry), DC-014 (private `uv`), DC-017
  (read-only), DC-023 (skills vs plugins — the deferral this closes), DC-024
  (journal/ledger shape), DC-025 (OS/shell seams), DC-028 (trust prefixes),
  DC-050 (settings parity), DC-079 (mechanism not roster), DC-096 (AUTO).
- `tasks/095-mcp-servers.md` (the sibling extension card: the remote half; it
  shares the adapter, the policy word and the write rule).
- `tasks/112-document-rag.md` (the owner's own example — "I need RAG" is
  exactly the capability flow this card enables, and RAG is a candidate for a
  *seeded* capability once both land).
- `src/skills.rs`, `src/tools/load_skill.rs`, `src/tools/basher.rs`,
  `src/tools/open_terminal.rs`, `src/sidecar/uv.rs`, `src/agent/prompt.rs`.
- `scripts/smoke_settings_parity.py` (the parity pattern the listing reuses).
