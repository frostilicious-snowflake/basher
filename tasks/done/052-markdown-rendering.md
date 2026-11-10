# 052 — The answer's Markdown rendering carries its structure

- **Type**: bugfix (owner: "the markdown that basher renders (from what the AI
  produces) isn't really up to par. See screenshot.")
- **Origin**: the owner's real sessions; the screenshot did not come through,
  so the defects were found by reading the renderer and dumping a rich answer
  through the real app.

## What was wrong (verified by dumping a rich answer)

The walker flattened almost everything the model writes:

1. **No block spacing** — paragraphs, headings, lists and code blocks ran
   together with no blank line between them (a wall of text).
2. **Headings lost their level** — `#`/`##`/`###` all rendered as identical
   bold magenta text, with no marker.
3. **Lists were flattened** — ordered items all got `•` (numbers gone), nested
   items were indistinguishable from their parents, and task boxes showed as
   literal `[ ]`.
4. **Code blocks were indistinguishable from inline code** — both cyan, no bar,
   no language label, and their indentation was destroyed.
5. **Soft-wrapped prose was chopped** — CommonMark joins a wrapped source line
   with a space, but each source line became its own hard break, so a model
   that wraps at 80 columns produced ragged short lines.
6. **Tables were not parsed at all** (the GFM extension was off) — a table
   rendered as raw `| a | b |` lines.
7. **Only the bullet marker was a real span**; wrapping a list item or a code
   line put the continuation at column 0.

## Design (DC-045)

`MdLine` gained the two things a layout needs beyond styled runs — an
**`indent`** (the first row) and a **`hang`** (continuations) — and the walker
now:

- separates top-level blocks with a blank line (list items stay tight, and a
  nested list does not split its parent);
- keeps heading markers (`#`, `##`, …) and steps the colour down with the
  level (h1 bright/bold, h2 magenta, h3+ yellow);
- numbers ordered items, indents nested ones by depth, renders `[ ]`/`[x]`
  task boxes, and hangs wrapped items under their own text;
- draws a fenced block with a `· lang` label and a dim `| ` bar per line, in the
  default foreground (deliberately unlike inline code's cyan), preserving the
  code's own indentation;
- reflows a soft break as a space;
- parses GFM tables into aligned two-space columns with a dashed rule under the
  header (ASCII only: `│`/`┼` are East-Asian-width ambiguous and misalign on
  some terminals);
- gives quotes a dim `> ` marker and italic text;
- treats a separator space as *plain* — a space before a link no longer
  inherits the link's underline.

Both targets share one wrapper (`wrap_line`), so the committed transcript and
the live overlay are row-for-row identical.

## Verification

- `cargo test` (1038 pass), including new tests for every item above and the
  corrected ones for the old visuals.
- `scripts/smoke_markdown.py` (8/8): the visible structure of a committed
  answer at 80×24 — markers, levels, reflow, numbering, nesting, task boxes,
  the labelled/barred/indented code block, the quote, the aligned table with
  its header rule, and the blank lines between blocks.
- The other six suites stay green (86 checks).

## Definition of done

- [x] Code implemented and run (smoke test verified)
- [x] All affected tests pass
- [x] CONVENTIONS.md rules respected
- [x] Session summary appended to CHANGELOG.md `[Unreleased]`
- [x] ADR written: DC-045
- [x] Task card moved to `tasks/done/`

## Follow-up (same day, after the owner's screenshot)

The owner's garbled table was not the *parsing* of tables (that never worked)
but their **layout**: cells were padded by `chars().count()`, so any wide glyph
(a CJK character, an emoji, `✅`/`⚠️`) shifted every following column, and a
cell longer than the hard 32-char cap was cut with no indication at all.

Fixed by measuring in screen columns (`unicode-width`, a new direct dependency —
pure Rust, so the static artifact is unaffected) and by laying a table out to
the width it will actually be rendered at: `parse_with_width` is now what the
app calls (the commit and the live overlay pass the same render width), the
widest columns shrink one cell at a time when the natural layout does not fit
(never below 6 columns), and any cell that must be cut ends with `…`. A table
therefore never wraps — the wrap was the garbling.

Also corrected: a table row's *own* cell text with a newline is impossible in
GFM (one row per line), so the branch that handled it was removed along with
the invalid test that justified it; and the display-width tests now pin the two
facts that matter (`⚠` is one cell, `⚠️` is two, the selector alone is none).
