# 046 — `:compress`, the command palette, and `:`-commands in AI mode

- **Type**: feature + bugfix (owner: "if we DO have a real context compression
  feature, additionally make it possible for the user to run it with
  `:compress`. Also, we need a shortcut (and a note about it in the UI) that
  shows an overlay window with all commands, like `:explain`, `:export`, etc.
  This is VERY important.")
- **Origin**: the owner typed `:compress` in AI mode; the model answered with a
  summary of the conversation and nothing was evicted.

## Root cause (verified)

`submit_ai_line` sent every AI-mode line straight to the agent, and the whole
`builtins::Builtin` dispatch lived only in the shell/PTY path — so in AI mode a
`:`-command was chat input. `:compress` did not exist as a built-in in either
mode, and the compaction engine was reachable only through Ctrl+K's prompt.

## Design (DC-040)

1. **`:`-commands run in AI mode too** (`submit_ai_line` parses the line with
   the same matcher the prompt uses, via the new `builtins::parse_line`, which
   drives a fresh `LineWatcher` so the two paths cannot drift). Unknown
   `:`-commands hint instead of reaching the model.
2. **`:compress [focus]`** — the compaction engine on demand, keeping only the
   last exchange verbatim (the strongest "replace the context with a summary"
   form), running on a worker thread, with the existing `┆ context compressed
   N→M tokens` line, the status-strip drop, and the full history kept in the
   session's sidecar. Guards: a running turn, no conversation, or no context
   size each get a precise notice. Ctrl+K keeps its steering prompt.
3. **The command palette (F1, `:help`, `:commands`)** — every built-in and key
   binding in one searchable overlay: type to filter (subsequence on the name,
   substring on the description), ↑/↓ to move, Enter to run a typed command
   through the same dispatch, Esc to close. Key bindings are *listed* but never
   faked: the palette cannot press F1 for you. The header advertises it
   (`F1 commands` rides the always-kept info block).

## Verification

- `cargo test` (993 pass): palette filtering/selection/running, `:compress`
  parsing, and a test that every runnable palette row parses to a known
  built-in.
- `scripts/smoke_palette.py` (6/6): F1 opens it, typing narrows it, Esc closes
  it, Enter runs the selected command, and in AI mode a `:`-line runs as a
  built-in with no model call and the conversation state cleared.
- No regressions: `smoke_ai_output` 5/5, `smoke_persistent_conv` 7/7,
  `smoke_mobile_ux` 49/49, `smoke_wizard_searxng` 14/14.
