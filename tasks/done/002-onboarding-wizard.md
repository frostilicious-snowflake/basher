# 002 — Onboarding wizard / first-time setup

- **Type**: feature
- **Phase**: Phase 2
- **Origin**: Owner request (2026-11-04) — design and build the first-run setup flow; some parts may be placeholders.
- **Related**: plan card 008 (onboarding wizard). Depends on task 001 (terminal backbone) — done.

## Description

A first-run, multi-screen setup wizard that collects the minimum needed for Basher to work and writes `~/.config/basher/config.json`. It is shown automatically on **first launch** (no config file exists) and is re-openable any time via `basher --wizard` or the in-shell `:settings` command (pre-filled from the existing config — see DC-011).

Five screens plus a completion flash: **Welcome → LLM → Tools → Preferences → Review & save → You're all set!**

Design goals: fast (~1 minute), skippable, honest about what is a placeholder, no dead-ends. **Skip** produces a working pure-terminal Basher (AI off).

## Screens

### 1 · Welcome
- Basher wordmark + one-line pitch: "your terminal, with an AI in your corner."
- Explains shell-first + AI fallback in two lines; notes it is ~1 min and changeable later via `:settings`.
- Actions: **Skip** (→ pure terminal, AI off) · **Get started →**

### 2 · LLM provider (core)
- **Mode** selector: `OpenAI-compatible` (real, default) | `Native` (placeholder).
- **OpenAI-compatible** mode fields:
  - **Base URL** (text; e.g. `https://api.openai.com/v1`, `http://localhost:11434/v1`).
  - **API key** — **optional**; also honored from `$BASHER_LLM_API_KEY`.
  - **Model** — a **filtering combobox**: on focus (after Base URL is set) it fetches `GET {base_url}/models` and lists them; typing filters live (substring match — typing `qwe` shows the qwen models); Enter selects. If the fetch fails (offline / no key), it degrades to a free-text model field.
  - **Context size (tokens)** — auto-detected from the `/models` response when the provider supplies it (e.g. a `context_length` / `max_context_tokens` field). If it **cannot** be detected, the user **must enter it explicitly** — there is no assumed default, because the context compressor depends on an accurate value. The field is **required** before you can proceed.
  - **Test connection** — a live check against the endpoint showing `✓ connected · N models · Xms` or `✗ <human reason>`.
- **Native** mode: shows an **info bar** — "Basher runs its own embedded llama.cpp + model. This significantly increases RAM usage and downloads a model on first run. (placeholder.)" No functional fields in v1; saving with Native stores `mode: "native"` and Basher runs without an LLM.

### 3 · Tools
- **Open Terminal** — **required, always on** (not a user toggle). Shown as an informational, locked-on item: "let the AI run shell commands · required · always on."
- **Web search (SearXNG)** — optional toggle + base URL (default `http://localhost:8888`).
- **Web fetch (Crawl4AI)** — **not offered in v1** (plain `curl` covers basic fetching for now).

### 4 · Preferences
- **Theme**: Light / Dark / Auto — **placeholder** (stored, no effect yet; themes are Phase 4).
- **Splash intro**: First launch / Always / Never — **real** (the backbone already supports the splash + marker).
- "(more options coming soon)".

### 5 · Review & save
- Summary: LLM (mode · model · base_url · API key set? · context size), Tools (Open Terminal on, SearXNG on/off), Theme.
- "Saved to: `~/.config/basher/config.json`".
- Actions: **← Back** · **Save & launch**.

### Completion
- `✓ You're all set!` + "(press any key)" → hands off to the shell. (No other text.)

## Architecture

New `wizard/` module (a screen state machine), a minimal `llm/` client, and a `config/` module. Fits the existing module layout from task 001.

```
config/
  mod.rs         # Config struct (serde); load/save ~/.config/basher/config.json; first-launch detection
llm/
  mod.rs         # minimal OpenAI-compatible client: list_models() -> Vec<Model>, test()/ping()
wizard/
  mod.rs         # Wizard state machine: enum Screen; render + handle_input per screen
  welcome.rs
  llm.rs         # mode, base_url, api_key, model combobox, context size, test connection
  tools.rs
  prefs.rs
  review.rs
  done.rs
widgets/
  combobox.rs    # filtering dropdown (fetch + substring filter + highlight + select)
```

- **Model combobox** (`widgets::combobox`): a reusable widget — holds the fetched model list + a query string; renders the filtered list; typing updates the query; Enter selects the highlighted model.
- **Model fetch / test**: `reqwest` (add to `Cargo.toml`) — `GET {base_url}/models` with an optional `Authorization: Bearer <key>` header. Context size is read from the model object when present; otherwise the manual field is used.
- **First-launch detection**: no `~/.config/basher/config.json` → run the wizard before entering the shell loop.
- **Re-entrancy**: `--wizard` flag and the in-shell `:settings` command re-open the wizard pre-filled (DC-011). Built-in `:`-commands are intercepted *before* the input is forwarded to the shell and are excluded from the AI seam.
- **Skip**: writes a config with the LLM disabled so Basher runs as a pure terminal.

## Requirements

1. First launch (no config) shows the wizard; completing it writes `~/.config/basher/config.json` and enters the shell.
2. `basher --wizard` and in-shell `:settings` re-open the wizard pre-filled from the existing config.
3. LLM step: mode selector (OpenAI-compatible / Native-placeholder). OpenAI-compatible exposes Base URL, optional API key, model combobox, context size, and test connection.
4. The model combobox fetches `GET {base_url}/models` and filters live as the user types; degrades to a free-text field if the fetch fails.
5. Context size is auto-detected when the provider supplies it; if not, the user must enter it explicitly (no assumed default — the field is required to proceed).
6. API key is optional (local providers need none); also honored from `$BASHER_LLM_API_KEY`.
7. Test connection shows a live ✓/✗ with a human-readable reason.
8. Native mode shows the info bar + RAM warning; non-functional in v1.
9. Tools step: Open Terminal shown as required/always-on (not a toggle); SearXNG optional; no Crawl4AI.
10. Preferences: theme (placeholder) + splash (real).
11. Review shows a correct summary; Save writes the config; completion shows "You're all set!" (press any key) with no other text.
12. Skip produces a working pure-terminal Basher (AI off).
13. `:settings` (and other `:`-commands) are intercepted before the shell and do not trigger the AI seam.
14. No `.unwrap()`/`.expect()` in production paths; `cargo clippy` clean; unit tests for config load/save, model filtering, and context-size fallback.

## Implementation plan

Each step is independently verifiable.

1. **Config module**: `Config` struct (serde) matching the schema below; load/save `~/.config/basher/config.json`; `first_launch()` detection. Unit tests (round-trip, missing file, partial/legacy).
2. **Minimal LLM client**: add `reqwest`; `list_models(base_url, key) -> Vec<Model>` (parse `/models`, capture context-size field when present); `test(base_url, key, model) -> Result`. Unit tests (response parsing).
3. **Combobox widget**: filtering dropdown (list + query + highlight + select). Unit test for filtering.
4. **Wizard state machine**: `enum Screen { Welcome, Llm, Tools, Prefs, Review, Done }`; render + input per screen; next/back/skip/quit.
5. **Welcome** screen (with Skip).
6. **LLM** screen: mode, base_url, api_key, model combobox (wired to `list_models`), context size (auto/manual), test connection (wired to `test`).
7. **Tools** screen: Open Terminal (required), SearXNG toggle.
8. **Prefs** screen: theme + splash.
9. **Review + save**: summary + write config.
10. **Completion** screen.
11. **Integration**: first-launch → wizard → shell; `--wizard` flag; `:settings` interception (built-in commands) + pre-fill.
12. **Safety**: remove unwraps, clippy clean, tests green.

## Config schema (produced)

```json
{
  "llm": {
    "mode": "openai_compatible",
    "base_url": "https://api.openai.com/v1",
    "api_key": "",
    "model": "gpt-4o",
    "context_size": 128000
  },
  "tools": {
    "open_terminal": { "enabled": true },
    "searxng": { "enabled": false, "base_url": "http://localhost:8888" }
  },
  "ui": { "theme": "dark", "splash": "first_launch" }
}
```

`mode` is `"openai_compatible"` or `"native"`. `api_key` may be empty for local endpoints. `context_size` is in tokens.

## Open questions

- **Context-size auto-detect reliability**: many OpenAI-compatible `/models` responses (notably OpenAI's) omit context size. When it cannot be detected the user enters it explicitly (no assumed default). Optionally add a small built-in lookup table for common models to *suggest* a value, but never assume one.
- **Model-fetch failure**: degrade to a free-text model field — confirm.
- **`:settings`**: v1 re-opens the wizard (pre-filled); a dedicated in-TUI settings editor is later — confirm.
- **Skip semantics**: "Skip" → LLM disabled (pure terminal). Confirm the exact representation (e.g. `llm.mode: "disabled"` vs an `llm.enabled: false` flag).

## Definition of done

- [ ] Code written and run (wizard runs end-to-end on first launch; writes config; `:settings`/`--wizard` re-open it)
- [ ] All affected tests pass (config round-trip, model filtering, context-size fallback, LLM client parsing)
- [ ] CONVENTIONS.md rules respected (no unwrap, proper errors, HTTP only via the LLM client)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR referenced/updated if a decision changed (DC-011 for built-in `:`-commands)
- [ ] Task card moved to `tasks/done/`

## References

- `DECISIONS.md` — DC-004 (OpenAI-compatible LLM), DC-005 (tools), DC-006 (JSON config), DC-010 (terminal), DC-011 (built-in `:`-commands)
- `README.md` — Configuration, Tools, First Launch
- `plans/initial-architecture-and-tasks.md` — Part 3 card 008
- `tasks/done/001-terminal-backbone.md` — the shell the wizard hands off to
