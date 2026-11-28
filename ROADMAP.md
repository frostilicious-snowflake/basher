# Roadmap

What is done and what is next. The authoritative work items live in `tasks/` and `plans/`; this page is the summary.

- [x] TUI shell-like interface, shell-first execution, AI choice flows
- [x] Onboarding wizard + single-page settings panel (hot-reload)
- [x] Open Terminal sidecar + web search (connect or a managed SearXNG sidecar)
- [x] AI-mode with sticky conversations, ghost-text memory, compaction
- [x] Pre-shell line routing (command / assistant / ask) and the 127 safety seam
- [x] Skills, journal + snapshots, `:undo`, fuzzy history, `:resume`, `:export`
- [x] Trust prefixes + AFK mode, status strip, interactive topbar, mouse support
- [x] Structured Markdown answers, `ui.text_width` streaming, table layout
- [x] Runtime themes and the chrome surface (DC-042/DC-046)
- [x] Command palette (`F1` / `Commands(F1)`) and `:compress`
- [x] Page fetching: managed trafilatura and external crawl4ai
- [x] Full-screen app keyboard ownership + the AI side panel (DC-047/DC-048)
- [x] A turn you can see and stop: mid-stream `Esc`, a dim `> stopped`, and modal rules that never hide the work (DC-073)
- [x] The assistant controls the commands it starts: `kill_command` / `send_input` / `list_commands`, and `:kill` for you (DC-074)
- [x] Basher-native text selection and OSC 52 copy, in the grid and in the panel's transcript (DC-075/DC-077)
- [x] The side panel everywhere, with a running turn parked into it when a modal opens (DC-076)
- [x] AI notes (`remember` / `recall` / `forget`, `:notes` / `:note`)
- [x] The assistant can ask Basher to open its own surfaces, and `exit`/`:quit` confirm before quitting (DC-071)
- [x] Single self-contained binary distribution (`scripts/dist.sh`, and `scripts/dist.ps1` for Windows)
- [x] Native local model mode (`llm.mode: native` detects the GPU and runs the official llama.cpp build for it; DC-062, DC-063)
- [x] Settings/wizard navigation: section-bar overview, `/` search, `?` help, free step walking (DC-054)
- [x] Gradient splash wordmark that settles into a startup banner above the prompt (DC-055)
- [ ] MCP tool server protocol support
- [ ] Document RAG: an embedder (own / main / Basher-managed endpoint) + a local `sqlite-vec` store for `rag index` / `rag search` (task 112)
- [ ] Capabilities: the agent writes and runs its own tools from a config-folder home, with a manifest and a record (task 113)
- [ ] Reminders: a due reminder surfaces itself — `:remind` and a `remind` tool, a durable `reminders.jsonl`, and a `basher remind …` door for a running instance, delivered in the transcript, the topbar and the side panel (task 126)
- [ ] Shell integration for human exit codes (journal + explain)
- [x] macOS support: build, run, zsh, the cwd/RAM seams, and packaging (`scripts/dist.sh`, DC-056)
- [x] A running command shows it is alive, and `Esc` cancels the process rather than only the thinking (DC-094)
- [x] The panel and the inline transcript draw every line inside their width — wrap, never clip — with one composer (DC-091)
- [x] A line the mirror lost is read back from the grid at Enter, or asked about, never run blind (DC-092)
- [x] A gate owns its keys, scrolling is always yours, and `:reset` recovers a stranded full-screen state (DC-093)
- [x] Work while the agent works: a human lane, a prompt queue, and a lease that keeps the two from racing (DC-095)
- [x] "Just go": `A` for the exact command and `:go` for the session, with rails that survive both (DC-096)
- [x] Windows support (**alpha**): PowerShell through ConPTY with the cwd reported over OSC 7, the console restored on every exit path, the RAM badge, `scripts/dist.ps1`, PowerShell profile aliases in the router, the assistant's tools and process-tree teardown (tasks 062/114/115/116/118, DC-025)
- [ ] Multi-provider LLM support
