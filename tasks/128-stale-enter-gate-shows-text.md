# 128 — The stale-Enter gate must show the text it will send, or refuse

- **Type**: bugfix (routing/trust)
- **Phase**: Phase 3 — routing/trust (the same class as card 107 / DC-092).
- **Severity**: S2 — wrong behaviour: the model can receive a prompt the owner
  never typed, and the gate that was meant to protect against exactly that does
  not show the text it will send.
- **Origin**: `BR-003` (2026-11-17, during the card 107 review) — "when grid
  recovery fails, the gate warns that the line 'may be incomplete' — but
  accepting it starts a turn with the *mirrored* text, which the code already
  knows is unreliable."

## Description

At a `Stale` Enter (task 107, DC-092) the app reads the typed line back from the
grid. When the read fails (`recover_line_from_grid` returns `anchor_found ==
false`), the app opens the `AskReason::Unsure` gate:

```rust
// src/app.rs, the `None` arm of the stale-Enter resolve (4342–4361)
app.quote_choice = Some(QuoteChoice {
    prompt: input::intent::ask_line(input::intent::AskReason::Unsure, &mirrored),
    line: mirrored.clone(),
    release: enter,
});
submitted = Some(mirrored);
```

`ask_line(Unsure, …)` is a fixed sentence — `intent-the-line-could-not-be-read-back`
(locales/en/app.ftl:381, src/input/intent.rs:528) — that **does not include the
line**. And `line` is `mirrored`: the mirror's best-known text, which the grid
read just failed to confirm. On Accept, `handle_quote_choice_key` calls
`self.start_turn(choice.line)` (src/app.rs:7175), i.e. the assistant is handed
the exact text the code flagged as unreliable — and the owner could not see it
before accepting.

Acceptance criteria:

1. The gate shows the **exact text** that will be sent (the mirrored text), the
   same way `quote_choice_line` shows the unterminated-quote line
   (src/app.rs:4653), or the gate refuses to send it to the assistant at all.
2. Accepting never sends text the owner has not seen; the released Enter still
   reaches the shell on decline (today's behaviour).
3. The settled-`ai_prompt` recovery path (the common case) is unchanged.

## Architecture

> **Post-split note (2026-11-28):** `src/app.rs` was split into `src/app/`
> (cards 143–152). Locate symbols by name — the module paths below are current.

- `src/app.rs` — the stale-Enter resolve: the `Some(line)` fast path and the
  empty-read `None` arm that builds `AskReason::Unsure` (grep `AskReason::Unsure`
  / `recover_prompt_line`; `App::recover_prompt_line` is at `:4962`).
- `src/app.rs` — `QuoteChoice` (`:2234`), `quote_choice_line` (`:2248`, the
  template for a gate that shows the line — it uses
  `app-unterminated-quote-line-talk-to-the-assistant`), and `start_turn`
  (`:5040`), which the Accept path calls.
- `src/app/input.rs` — `handle_quote_choice_key` (`:1022`).
- `src/input/intent.rs` — `AskReason` (`:39`) and `ask_line` (`:514`); today the
  `Unsure` arm returns a fixed sentence that does not carry the line.
- `src/input/builtins.rs` — the mirror's `Confidence` / `Submission` (DC-092);
  `src/app/recovery.rs` — `recover_line_from_grid` (`:140`).
- DC-092 (the confidence model), DC-080 (the ask gate).

## Requirements

1. Prefer showing the text: add an i18n string for the "could not be read back —
   send this to the assistant? `<text>`" form (mirroring the quote gate) and
   build the `Unsure` prompt with the mirrored text. Keep the `[y = assistant ·
   ⏎/n = shell]` suffix so the two choices stay explicit.
2. If the text cannot be shown safely in one gate row (it can be long), the
   fallback is to refuse the assistant path: the gate offers only "run it in the
   shell" (the released Enter), and a second, separate confirmation is required
   to send it. Pick one; document why.
3. No new config; `AskReason::Unsure`'s semantics ("never a silent forward")
   are preserved.
4. The gate text must not truncate the line silently — if it must be shortened,
   say so (the panel/head rules, DC-091, are the precedent).

## Implementation plan

1. Add `AskReason::Unsure` a text-bearing form (or a new reason /
   `ask_line_with_text`) that embeds the mirrored line.
2. Update the `None` arm to pass `&mirrored` into the prompt.
3. Add a locale key (en + sv) and an `i18n_check` pass.
4. Tests: the `None` arm produces a prompt containing the mirrored text; the
   Accept path still starts a turn with exactly that text; the Decline path
   still hands the Enter to the shell.
5. If a PTY scenario is cheap, extend `scripts/smoke_undo_drift.py`'s
   stale-Enter family (or the grid-recovery tests) with a "no anchor" case
   asserting the gate carries the text.

## Resolved (2026-11-28)

- **Show-and-confirm.** The gate shows the exact mirrored text and keeps the
  `y` / `⏎` choice (lowest interaction cost; the gate already exists). If the
  line is too long for one row it is shortened **visibly** (an ellipsis, DC-091
  head rules) — never silently truncated — or the gate refuses the assistant
  path outright. Never send text the owner has not seen.

## Definition of done

- [ ] Code written and run (smoke verified)
- [ ] All affected tests pass
- [ ] CONVENTIONS.md rules respected (no `unwrap`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] Version bumped (bugfix)
- [ ] ADR if the gate's contract changes (record it as a DC-092 refinement)
- [ ] Task card moved to `tasks/done/`

## References

- `BR-003` (the report), DC-092 (the confidence model and the grid read),
  DC-080 (the ask gate), DC-020/DC-032 (the quote choice it reuses).
- `src/app.rs` (4324–4361 the stale-Enter resolve, `QuoteChoice` 4638,
  `handle_quote_choice_key` 7160, `quote_choice_line` 4653),
  `src/input/intent.rs` (`AskReason` 39, `ask_line` 514),
  `locales/en/app.ftl:381`.
- Cards 107 (the stale-Enter path), 108 (gate keys).
