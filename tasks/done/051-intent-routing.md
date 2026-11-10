# 051 — Route the line before the shell sees it

- **Type**: feature / behaviour change (owner: "right now we send commands to
  the terminal and command-not-found to the AI. This is fine. When there's an
  open quote - we ask. This is generally fine, but it does create lots of stops
  and questions. Why not just send it to the AI immediately if the first word
  isn't a recognized command. So just check for that, if it's a command ->
  bash. If it's not -> AI. Additionally, maybe we can have some kind of
  heuristic rule for long inputs with many spaces (indicating a sentence) that
  THEY instead cause a question whether it's a command or AI. So, for example a
  sentence like (in swedish): 'vi höll på att gå igenom kodbasen här' triggers a
  question instead of immediately running the 'vi' app.")
- **Origin**: a phrase cost a bash round trip and a `command not found` flash;
  a quoted phrase stopped the flow even when it was obviously prose.

## Design (DC-044)

`src/input/intent.rs` is a pure router consulted at Enter, before the line is
handed to the shell:

- **shell** — the first word is a command (Basher's PATH index, a shell
  built-in, or a path-shaped token), with `VAR=value`, `!`, and prefixes
  (`sudo`, `env`, `time`, …) plus their flag values skipped when finding it;
- **assistant** — the first word is not a command and the assistant is on: no
  bash round trip, no error line, and the half-typed text is erased with
  readline's kill-line so the turn starts on a clean prompt;
- **ask** — the first word *is* a command but the line reads like prose (≥4
  words, no shell punctuation, no assignments or quotes, no flag-, path-,
  dot- or hyphen-shaped argument), or the line has an unterminated quote and
  starts with a command (DC-020's case). `y` sends it to the assistant;
  `n`/Enter runs it in the shell — so a command-shaped line still has exactly
  the behaviour it had before, one keypress away.
- **assistant off** → everything is the shell's, unchanged.

The 127 seam (DC-032) stays as the safety net: anything the router gets wrong
still ends at bash and then at the assistant.

## Verification

- `cargo test`: 1028 pass, including 11 router tests (commands, builtins,
  paths, prefixes, assignments, phrases, prose-shaped commands, quotes, the
  assistant-off case).
- `scripts/smoke_intent_routing.py` (5/5): a phrase reaches the assistant with
  no `command not found`; a real command still runs in the shell and starts no
  turn; a command-shaped sentence asks and `n` runs it; `y` sends it to the
  assistant; an unterminated quote with a command first word still asks.
- The other five suites stay green (`smoke_mobile_ux`'s quote case and
  `smoke_wizard_searxng`'s row walk were updated for the intended changes).

## Known cost

The sentence heuristic cannot be perfect: four plain words after a real command
(`sudo systemctl restart nginx`) ask, where a flag or a path would not. The
answer is one keypress (Enter = the shell), and the owner asked for exactly this
trade.
