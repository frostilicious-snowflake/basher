# The transcript's lane rail — reading a turn at a glance

- **Owner request** (2026-11-25), with a screenshot of a live turn
  (`~/Downloads/skärmdump.png`):

  > "there is no formatting at all, not even my own human lane-entry. It's
  > absolutely difficult to get an overview and understand what's going on. Is
  > there no way to handle this more elegantly? To render formatting in a crisp
  > and beautiful way to make the user understand where they are, which output
  > is showing commands, the AI output, the terminal output, etc etc?"

- **Card**: `tasks/158-transcript-lanes.md`.
- **ADR**: DC-111 (this design's decision).
- **Touches**: `src/app/turn_render.rs`, `src/app/panel.rs`, `src/app/draw.rs`,
  `src/app.rs` (`commit_transcript`), `src/ai/markdown.rs` (`ANSWER_INDENT`),
  `src/theme.rs` (one new accessor), `locales/{en,sv}/app.ftl`.

## 1. What the screenshot actually shows

The claim "no formatting at all" is not literally true — the styles are there.
Measuring the terminal region of `skärmdump.png` (size 2910×2044, the theme is
tokyo-night: `bg 26,27,38`, `bar 36,38,54`) gives:

| colour | pixels | what it is |
|---|---:|---|
| default fg `192,202,245` | 170 114 | the assistant's prose — the bulk of the screen |
| dim grey `ansi(8)` | 14 242 | the tool steps (`> ran: …`, `> reading …`) |
| cyan `ansi(6)` | 6 127 | the user's prompt line (one per turn) |
| blue `ansi(4)` | 1 432 | markdown links |
| green `ansi(2)` | 668 | the `✓` results |
| red | **0** | the live human lane is not on screen at all |

So the page *has* colour, and the complaint is still right. The failures are
structural:

1. **One prefix, four lanes.** `> ` opens the user's prompt
   (`head_lines`, hardcoded), `> Reasoning…` (`app-reasoning`), every tool step
   (`format!("{glyph} {display}")`), and `> error:` / `> stopped`
   (`app-error-err`, `app-stopped-*`). The marker is also **split across Rust
   and the locale strings** — the same glyph is authored in two places.
2. **The most numerous lane is the least visible.** The tool steps are the
   single largest structured block on screen and they are rendered in the
   dimmest colour available, in the same shape as the prompt.
3. **No anchor, no grouping.** Nothing in the left column says "you are now in
   the assistant's block / this is a command / this is the answer"; a turn is an
   unbroken run of lines with no gap, rule or rail between them. The only blank
   lines are *inside* the markdown.
4. **The committed scrollback loses the lanes.** `commit_transcript`
   (`src/app.rs`, ~6110) writes the head with `line_text` — spans flattened to
   plain text — while the markdown answer keeps its SGR. So what you scroll back
   through is flatter than the live overlay, and that is the state a session
   spends most of its time in.

## 2. The design: one lane per row, one gutter

Every transcript line carries the same **two-cell gutter**, and the gutter is
the lane:

```
        col 0   col 1
        ┌───────┬─── content starts at col 2
row 0   │ glyph │ ' '   the lane's own row
row n   │  │    │ ' '   a continuation row of the same lane
```

- **Glyph on the lane's first row, rail on its continuations.** A wrapped head
  line's continuation rows carry `│` in the same colour as the lane, so a lane
  that spans rows reads as one continuous column instead of a ragged block.
- **The gutter is colour, not just glyph.** The glyph *and* its colour live on
  `TKind` (the lane table the transcript already had), so the overlay
  (`Style`), the panel (`Style`) and the commit path (`line_to_ansi`) can never
  drift — one source of truth for "what does this lane look like".
- **The user's row is the loudest thing on screen**: a `▌` bar in the theme's
  accent, bold. The assistant's prose is a thin dim `│`. Events (commands,
  results) are glyphs. Reading down the left edge tells you whose block you are
  in without reading a word.

## 3. The lane table

| lane | `TKind` / source | glyph | colour | what it is |
|---|---|---|---|---|
| You | `Prompt` | `▌` | accent, **bold** | the user's submitted prompt |
| You (live) | `Lane` | `▌` | alert, **bold** | the line being typed in the lane |
| Queue | `Queue` | `│` | dim | `you: …` waiting its turn |
| Reasoning | `Reasoning` | `⏺` | dim | the marker and its stream |
| Command | `ToolRun` | `▸` | dim | `ran: …`, `reading …` |
| Tool ok | `ToolOk` | `✓` | green | a tool step that succeeded |
| Tool fail | `ToolFail` | `✗` | red | a tool step that failed |
| Notice | `Notice` | `·` | dim | an inline loop notice |
| Answer | markdown body | `│` | dim | the assistant's prose |
| Error | `Error` | `✗` | red | the failed turn's last line |
| Approval | `Approval` | *(unchanged)* | reversed | the gate keeps its own `allow? [y/N/dA]` marker |

**Continuation rows of any lane** carry `│` (dim), never a bare space.

A turn, sketched:

```
▌ kan du fixa färgerna i gifarna?
▌ you: men 3,7 KB/frame är väl ändå rätt mycket?      ← the live lane, brightest
│ queued: det finns ett recept för det här            ← the queue, dim
│ ⏺ Reasoning…
│ ▸ ran: ffmpeg -i in.gif -vf "palettegen…"
│ ✓ read  entry/bilder/fixa_färger-1.5x.gif
│ ✗ read  saknas.gif
│
│ Alla är 1,5× snabbare än originalet — 2560×1770 i
│ full upplösning, 30 fps, med palettoptimering …
```

## 4. The gutter rule, in one place

The gutter is applied **after** wrapping, so no width changes: `HEAD_INDENT = 2`
and `ANSWER_INDENT` are already two cells, so every `content_width` budget and
every row-for-row agreement (DC-045/DC-091) is preserved. Only *what fills
those two cells* changes. As built:

- `TKind` (`src/app/state.rs`) owns the lane: `glyph()` (the row's marker) and
  `continuation()` (the rail, `▌` for the user's own lanes, `│` otherwise).
- `compose_turn_head` (`src/app/turn_render.rs`) already knows each line's
  `TKind`; `wrap_lane_line` wraps the line at `HEAD_INDENT` and `rail_rows`
  rewrites its continuation rows' leading spaces into the rail. `head_lines`
  builds the marker into the text (`▌ {prompt}`, `⏺ Reasoning…`, `▸ {display}`).
- `rail_style`/`rail_prefix`/`rail_line` are shared by the head, the streamed
  reasoning and the tail lines; `theme::rail_style` is the one definition, so
  `src/ai/markdown.rs`'s answer rail (`ANSWER_INDENT`, now `"│ "`; `render_width
  = width - 2` unchanged) matches byte for byte.
- The **gate is deliberately unchanged**: `compose_gate_lines` keeps its own
  `┆`/`allow? [y/N/dA]` markers and its space hanging indent. It is a decision
  surface, not a transcript lane.
- Dropping the redundant `> ` from `head_lines`, `lane_head_lines`,
  `panel_input_line` and the locale strings is the only textual change (the
  gutter carries the marker now); the strings keep their words (`Reasoning…`,
  `error: …`, `you: …`).

## 5. The commit path

`commit_transcript` becomes the same picture: the head is rendered to **ANSI**
instead of flattened with `line_text`, so the lane colours survive into the
scrollback. The new `line_to_ansi` (in `turn_render.rs`) walks a `Line`'s spans
and emits the SGR the grid already maps (`render.rs` maps the named colours to
the active theme), so the committed transcript and the live overlay agree.

## 6. What this is not

- **Not background bands.** The owner chose the rail; no per-lane fill, no
  cards. The grid stays the terminal's own background.
- **Not word labels.** A fixed `you` / `ai` / `cmd` column was considered and
  dropped: it costs 4–5 cells of width and, because the repo is localised
  (`locales/sv`), the label widths would move with the language and reflow the
  transcript. The glyph is language-neutral; DC-111 records the trade.
- **Not retro-styling the terminal's output.** The shell's own bytes in the
  grid are the terminal's, and Basher does not repaint them. The rail is what
  separates Basher's transcript from the shell: a rail, and it is Basher's.

## 7. Open questions (for the owner, during implementation)

1. Where does the `▌` / `│` family land on a terminal that renders the
   Block-Elements glyphs double-width? (`┆` and `▌` are already shipped, so this
   is the existing exposure, not a new one.)
2. A one-line lane legend in the panel's empty state — worth it, or does the
   rail teach itself?
