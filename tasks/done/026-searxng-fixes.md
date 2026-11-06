# 026 — SearXNG & config-reload functional fixes

- **Type**: bugfix (functionality)
- **Origin**: owner test report, 2026-11-06 — "AI doesn't know it has the tool",
  "AI can't reload the config even after setup", "instance running but can't be
  used". Investigation by the cloud model confirmed five root causes; the UX
  redesign lives in task 027. See `plans/009-roadmap.md` addendum.

## Root causes (verified in code)

1. **Config saved but never applied**: the Settings path (`:settings` / topbar)
   saves the wizard outcome to disk (`saved.save()`) but never updates the live
   `App.config`. `start_turn` builds the tool registry from `self.config.clone()`
   — so `web_search` stays unregistered until the app is restarted. Also stale:
   the `LineFilter` (built once at startup from `AiAvailability`), the context
   ring / HUD, and anything else derived from config.
2. **The system prompt advertises `web_search` even when the tool is not
   registered** ("web_search: search the web (when configured)"), so the model
   calls a tool that does not exist in the registry.
3. **Detection is too narrow**: the probe checks only the config `base_url` and
   `localhost:8080`. SearXNG on any other port (docker mappings commonly 8888)
   is never found.
4. **The JSON-API trap**: a stock SearXNG refuses `format=json` (403) unless
   `search.formats: [html, json]` is set — an existing instance almost never has
   it, so the probe fails with "refused the JSON API" and the owner sees "can't
   be used". The `web_search` tool surfaces the same bare 403 with no hint.
5. (UX-level flow problems are task 027's scope — this card fixes behavior.)

## Requirements

1. **Hot-reload**: after `WizardOutcome::Saved`, apply the saved config to the
   live app — `app.config`, re-derive the `LineFilter` enabled flag (add a
   setter if needed), context usage, sidecar/tools availability — with no
   restart. Nothing may require a restart after Settings → Save.
2. **Honest prompt**: `system_prompt` describes only the tools actually
   registered for the turn (pass the registry's tool list in), so the model
   never calls a tool it does not have.
3. **Actionable 403**: `web_search`'s 403 error message names the fix —
   "SearXNG refuses the JSON API: set `search.formats: [html, json]` in
   settings.yml (search section) and restart" — and a notice surfaces it to the
   human when the AI reports the failure.
4. **Broader detection**: candidates = config `base_url` (if set) +
   `localhost:8080` + `localhost:8888`, probed and reported **per candidate**
   (Up / JSON-blocked-with-fix / unreachable). The `Found` phase offers each
   usable instance and shows the fix text for JSON-blocked ones with a
   re-test action. A manual base-URL row (already exists) must probe on demand
   before accepting.
5. Unit tests for all four; E2E: existing-instance-with-403 path shows the fix;
   after Save, a new turn sees `web_search` in the registry (verifiable by the
   agent actually calling it on a short real query, budget: ≤ 2 real turns).

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All tests pass; clippy + fmt clean
- [x] CONVENTIONS.md rules respected
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written if a decision was made or changed (only if contentious) — none contentious
- [ ] Task card moved to `tasks/done/`

## Files

`src/app.rs` (hot-reload apply), `src/agent/prompt.rs` (honest tools),
`src/tools/web_search.rs` (403 message), `src/setup/searxng.rs` (detection),
`src/wizard/tools.rs` (per-candidate UI in the existing sub-flow).
