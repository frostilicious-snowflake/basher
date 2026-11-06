# Plan 027 — Settings redesign (single-page panel)

Owner-approved design from the chat session of 2026-11-06 (ASCII mockups below).
Task 026 delivers the functional prerequisites (hot-reload, honest detection);
this plan is the visual/interaction rebuild for later opens.

## Principles

1. First-run keeps the existing linear wizard; later opens get a single page.
2. One pure layout model drives render, hit-testing (mouse), and key focus —
   they can never disagree (the task-008 topbar pattern, promoted to a module).
3. Every control has both a mouse affordance and a key.
4. Save applies the config live (task 026's hot-reload); Cancel discards.

## Mockup A — the settings panel (`:settings`, topbar click)

```
┌─ basher — settings ─────────────────────────────────────────────────┐
│                                                                     │
│  AI                                                                 │
│    Mode            [ ON ]          ← Enter/click toggles            │
│    Model           z-ai/glm-5.3-flash                               │
│    API key         ●●●●●●●●●●●●         (env: BASHER_LLM_API_KEY)  │
│    Context limit   8k              ▕▏ 3% used                       │
│                                                                     │
│  Tools                                                              │
│    Open Terminal   ✓ required · always on · service running         │
│    Web search      [ ON ]   http://localhost:8888        [Test]     │
│                      ↳ ✓ 5 results · SearXNG 2026.11                │
│    Set up SearXNG…  detect · fix · install                          │
│                                                                     │
│  Behavior                                                           │
│    Read-only       [ OFF ]                                          │
│                                                                     │
│                                                 [ Save ]  [ Cancel ]│
│  ↑/↓ move · Enter edit · Tab next section · click anything ·       │
│  Esc = cancel (nothing saved)                                       │
└─────────────────────────────────────────────────────────────────────┘
```

## Mockup B — SearXNG sub-flow v2 (all candidates probed, per-candidate status)

```
┌─ basher — SearXNG ──────────────────────────────────────────────────┐
│                                                                     │
│  Scanning http://localhost:8080, 8888, <configured>…                │
│                                                                     │
│  ┌ found instances ──────────────────────────────────────────────┐  │
│  │ ✓ http://localhost:8888   SearXNG 2026.11 · JSON ✓            │  │
│  │     test search "rust async book" → 5 results                 │  │
│  │     [ Use this instance ]                                     │  │
│  │                                                               │  │
│  │ ⚠ http://localhost:8080   SearXNG · JSON API refused (403)    │  │
│  │     The instance works in browsers but refuses machine JSON.  │  │
│  │     Fix: in settings.yml set                                  │  │
│  │       search:                                                 │  │
│  │         formats: [html, json]                                 │  │
│  │     then restart.        [Copy instructions]  [Re-test]       │  │
│  │                                                               │  │
│  │ ✗ http://localhost:8081   nothing listening                  │  │
│  └───────────────────────────────────────────────────────────────┘  │
│                                                                     │
│  Remote / custom instance:  http://__________:____  [Test]          │
│                                                                     │
│  No instance? Install one:  (1) docker compose (docker detected)    │
│      (2) uv venv            — commands always shown before running  │
│                                                          [ Cancel ] │
└─────────────────────────────────────────────────────────────────────┘
```

## Scope notes

- The SearXNG sub-flow's *behavior* (probing all candidates, fix text, re-test)
  lands with task 026; task 027 re-skins it into this panel visual language.
- The panel is scrollable when the terminal is short; focus and hit-map always
  agree on which rows are visible.
- Portability: nothing here adds OS-specific code (GUI only) — no DC impact.
