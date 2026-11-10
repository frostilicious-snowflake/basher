# 039 — Web search setup: connect to an instance, or install one, or skip

- **Type**: feature (owner: "Allow the user to connect to an already running
  instance by entering address + port + allow for testing (mimicking the openai
  endpoint setup). Alternatively, allow the user to INSTALL searxng in a sidecar,
  but don't give the choice between docker or pip. Just choose one path…")
- **Origin**: owner's first launch; supersedes the detect/install sub-flow of
  tasks 015/026/036.

## Design (DC-036 + DC-037)

New phase machine (shared by the wizard and the `:settings` panel, replacing
`Detecting → Found → Choosing → Running → Success/Failed`):

```
Detecting ──found usable instance──▶ Mode { found: Some(url) }
    │                                     │
    └──nothing found──────────────────────┘
                                          ▼
              ┌── Use the found instance        → Success (wire external URL)
              ├── Connect to an address…        → Connect → Success | (fail ⇒ ⏎ = disable+continue)
              ├── Install a private SearXNG     → Consent → Installing{stage} → Success | Failed
              └── Turn web search off           → Skip (disable + close)
```

- **Connect** (mimics the LLM endpoint screen): `Address` + `Port` fields, a
  composed `URL` preview, `t` to test (async, spinner — card 037), and the exact
  outcomes: `Up` (with the test-search sample), `JsonBlocked` 403 (with the fix),
  `Down` (with the reason).
- **Enter semantics (owner decision 2026-11-10):** Enter confirms only when the
  test passed. On a failed or untested connection, Enter means **"continue without
  web search"** — the tool is explicitly disabled before continuing. There is no
  state where Basher is configured to point at an instance that does not work.
- **Install**: one path, no docker/pip question; the consent screen states the
  download size, the install root, and that it starts/stops with Baser; progress
  streams stage by stage; `s` skips from every phase (DC-035 keeps this).
- **Skip**: disables the tool and closes (never touches other config).
- Docker is removed from the module entirely: `InstallChoice`, `Choosing`,
  `docker_compose_yaml`, `docker_available`, and the compose/settings writers for
  the docker path.

## Requirements

1. `s`/`S` skips from Detecting, Mode, Connect, Consent, Installing, Success and
   Failed (wizard *and* `:settings` panel; mouse hits included).
2. A failed connect test leaves the config untouched; Enter then disables + closes.
3. Install failure shows the reason (last output lines), the log path, and
   `⏎ retry · c connect instead · s skip` — never a dead end.
4. Success wires `tools.searxng { enabled: true, managed: true|false, base_url }`.
5. Both surfaces render from the same state machine (no drift).

## Implementation plan

1. `src/setup/searxng.rs`: new phases + intents (`Test{address,port}`,
   `UseFound`, `Connect{..}`, `ConfirmConnect{Failed ⇒ Disable}`, `InstallConsent`,
   `Skip`); delete the docker path; keep `probe`, `wrap_detail`, `normalize`, the
   install progress reporting (now fed by the sidecar of card 038).
2. `src/wizard/tools.rs`: render Mode/Connect/Consent/Installing/Success/Failed
   with the card-037 chrome; `t` test, `c` connect, `s` skip.
3. `src/settings/subflow.rs` + `mod.rs`: same lines/hits for the settings panel.
4. Tests: every phase offers the skip; a failed test disables; install failure
   offers retry/connect/skip; connect success wires the URL; detection with
   nothing found goes straight to Mode.
5. E2E: rewrite `scripts/smoke_wizard_searxng.py` (bare machine: no
   docker/uv/git/curl; `--wizard`) and add an opt-in `scripts/smoke_searxng_real.py`
   (real download + start + `/healthz` + teardown).

## Verification

- `python3 scripts/smoke_wizard_searxng.py` (bare machine: no docker/uv/git/curl
  on PATH): 14/14 — detection lands on the decision screen, connect/install/off
  are offered, `s` skips, the config saves web search off.
- `python3 scripts/smoke_searxng_real.py` (real machine, opt-in): the wizard
  installs the private instance, the config is `managed: true` with no fixed URL,
  the app pre-warms it, `/healthz` + the JSON search API answer, and the instance
  dies with Ctrl+Q.
- 975 unit tests pass, including every phase offering the skip and both surfaces
  rendering from the same state machine.

## Definition of done

- [x] Code implemented and run end-to-end
- [x] All affected tests pass; clippy + fmt clean
- [x] ADR DC-037 referenced from the card
- [x] CHANGELOG `[Unreleased]` entry
- [x] Card moved to `tasks/done/`

## References

- DC-035 (skip everywhere, width-aware rendering), DC-036 (wizard shell — the async test primitive this reuses), DC-037 (sidecar), card 037
  (async tests + chrome), card 038 (sidecar implementation).
