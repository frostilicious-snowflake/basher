//! The frame (task 152): `draw` — the whole-grid repaint plus the overlay,
//! ghost and AI-row composition it orchestrates (DC-019, DC-104) — and the
//! picker's modal transition (DC-089) and the shell-exit screen. The module
//! is `App`-coupled: the composition reads and mutates `App` state directly.

use std::sync::atomic::Ordering;
use std::time::Instant;

use alacritty_terminal::vte::ansi::CursorShape;

use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders};

use crate::error::AppError;
use crate::hud;
use crate::input::ghost;
use crate::terminal::liveness;
use crate::terminal::render;
use crate::theme;

use super::App;
use super::{
    ai_editor_rows, auto_tag_style, compaction_note_lines, compose_ai_rows, compose_gate_lines,
    compose_turn_head, debug_assert_fit, drain_pending_events, draw_overlay, editor_scroll_deficit,
    error_of, head_line_to_line, history_view_lines, info_view_lines, lane_display,
    lane_head_lines, last_raw_lines, overlay_anchor_clamped, overlay_anchor_row, overlay_area,
    overlay_reasoning_screen_row, paint_ai_row, paint_ghost_buf, paint_panel, palette_view_lines,
    panel_reasoning_screen_row, queue_offer_line, resume_view_lines, split_areas, stopped_line,
    style_for, tail_line, turn_spinner_pending, undo_view_lines, wrap_lane_line,
    wrapped_reasoning_lines, AiRow, GhostView, ModalTransition, Overlay, PaneFocus, TKind,
    TurnHead, PANEL_GAP_COLS, SHUTDOWN_MIN_DISPLAY, SPINNER_FRAMES, SPINNER_TICK,
};

impl App {
    /// The AI-mode editor row (DC-021), composed before the draw: Basher
    /// paints the prompt row itself — the dim-red `(AI active)` prefix, the
    /// settled shell prompt, and the editor buffer with the cursor.
    /// `None` when AI mode is off or a turn / choice owns the view.
    ///
    /// The prompt row is *captured* separately, once per draw and in every
    /// mode ([`App::capture_prompt_row`]); this row only reads the settled
    /// text, so the anchor and the painted prefix can never disagree.
    fn compose_ai_row_view(&mut self, term_area: Rect) -> Option<AiRow> {
        // Task 057: while a full-screen app owns the screen its cursor row is
        // not the shell's prompt — Basher paints nothing over the app.
        if !self.ai_mode
            || self.turn.is_some()
            || self.quote_choice.is_some()
            || self.exit_choice.is_some()
            || self.go_choice.is_some()
            || self.app_owns_screen
        {
            return None;
        }
        let (row, _) = self.grid_cursor_row();
        // The editor starts on the shell cursor's row; the wrap is bounded
        // by the terminal bottom (the rows below the start row).
        let width = term_area.width as usize;
        let needed = ai_editor_rows(
            &self.settled_prompt,
            self.editor.buffer(),
            self.editor.cursor(),
            width,
        );
        // Task 043's rule, now for the editor (DC-099): a long sentence grows
        // downward like real output. With the prompt on the grid's last row
        // there is only one row below it, so the composer would window the
        // earlier lines away — the defect: a wrapped sentence showed only its
        // tail while the screen sat still. Scroll the terminal content (the
        // prompt included) up by the deficit, so the wrapped rows get real
        // rows exactly as a shell echo would. Never while the user is
        // scrolled back through history.
        let scrolled_back = self.state.term().grid().display_offset() > 0;
        let delta = if scrolled_back {
            0
        } else {
            editor_scroll_deficit(needed, row, term_area.height)
        };
        let row = if delta == 0 {
            row
        } else {
            self.scroll_grid_up(delta);
            // The cursor follows the scrolled content; read it back rather
            // than assuming the grid agreed.
            self.cursor_viewport_row()
        };
        let max_rows = term_area.height.saturating_sub(row as u16).max(1) as usize;
        let (lines, cursor) = compose_ai_rows(
            &self.settled_prompt,
            self.editor.buffer(),
            self.editor.cursor(),
            width,
            max_rows,
        );
        Some(AiRow { row, lines, cursor })
    }
    /// The modal transition this frame (task 102, DC-089). It never fires
    /// for a gate, the transcript or the compact editor — a decision surface
    /// is never animated (DC-073).
    fn modal_transition(&mut self, picker: Option<Rect>) -> ModalTransition {
        let transition = match (self.modal_rect, picker) {
            (None, Some(rect)) => ModalTransition::Open(rect),
            (Some(rect), None) => {
                // The exit's cells are the picker's last composed frame,
                // cached while it was on screen (ratatui 0.30 exposes no
                // previous-frame buffer). A missing cache (it cannot happen
                // — the cache is set on the open frame) degrades to blank
                // cells: the exit is then invisible, which is the same as
                // no animation at all.
                let cells = self
                    .modal_cells
                    .take()
                    .unwrap_or_else(|| Buffer::empty(rect));
                ModalTransition::Close { rect, cells }
            }
            // Two pickers never coexist (opening one is a no-op while
            // another owns the overlay), so a swap cannot happen here.
            _ => ModalTransition::None,
        };
        self.modal_rect = picker;
        transition
    }
    /// The in-grid picker that owns the overlay right now, and where it
    /// will be drawn (task 102): `None` when no picker is open. The rect
    /// comes from [`overlay_area`] — the same geometry the overlay is
    /// actually drawn with.
    fn picker_rect(&self, overlay: &Option<Overlay>, main_area: Rect) -> Option<Rect> {
        if self.palette.is_some()
            || self.undo_view.is_some()
            || self.history_view.is_some()
            || self.resume_view.is_some()
            || self.info_view.is_some()
        {
            overlay.as_ref().and_then(|o| overlay_area(o, main_area))
        } else {
            None
        }
    }
    /// Draw the terminal grid (below the HUD) plus the HUD row, and position
    /// the hardware cursor at the shell's cursor. While a turn is running, the
    /// AI transcript is drawn inline — plain lines directly below the shell's
    /// cursor (DC-019) — in the same view.
    pub(crate) fn draw(&mut self) -> Result<(), AppError> {
        // The tty winsize is the source of truth, and `terminal.draw`
        // auto-resizes its buffers to the *live* backend size before the
        // render callback runs. The layout and the state machine must
        // therefore converge to that same size first: a resize that changed
        // the tty between event polls would otherwise desync the buffer (new
        // size) from the grid (old size), and an out-of-bounds `Buffer`
        // index panics the main thread (task 010).
        let size = self.terminal.size().map_err(AppError::Io)?;
        let (width, height) = (size.width, size.height);
        if (width, height) != self.size {
            self.size = (width, height);
            // Task 058: the grid and the PTY follow the *layout* — the app
            // pane while the panel is open, the full width otherwise.
            self.apply_layout()?;
        }
        let full_rect = Rect::new(0, 0, width, height);
        // Top HUD row, the shell grid, and the bottom status strip (task
        // 016). Both reserved rows are painted every frame from the first
        // one, so the grid never shifts mid-session.
        // Task 053: one row of *terminal* background separates each bar from
        // the grid. The bars themselves take the theme's bar surface (a subtle
        // step from the terminal background), so they read as Basher's chrome
        // while the spacing reads as the terminal.
        let chunks = Layout::vertical([
            Constraint::Length(1), // topbar
            Constraint::Length(1), // gap: terminal background
            Constraint::Min(0),    // the terminal grid
            Constraint::Length(1), // gap: terminal background
            Constraint::Length(1), // status strip
        ]);
        let areas = chunks.split(full_rect);
        let hud_area: Rect = areas[0];
        let top_gap: Rect = areas[1];
        let term_area: Rect = areas[2];
        let bottom_gap: Rect = areas[3];
        let strip_area: Rect = areas[4];

        // Task 058: the split layout. The app pane keeps the grid; the side
        // panel is Basher's own surface to its right, one column of terminal
        // background away. With the panel closed both are the full area, so
        // the unsplit path stays byte-identical to DC-046's layout.
        let (main_area, panel_area) = if self.panel_open {
            split_areas(term_area)
        } else {
            (term_area, None)
        };
        let panel_view = panel_area.map(|area| self.compose_panel_view(area));
        // The gap column between the panes (and the panel's own background)
        // is painted inside the frame.

        // The AI-mode editor (DC-021, task 011): Basher paints the prompt
        // row itself while AI mode is on (and no turn / choice owns the
        // view). Composed *before* the overlay so the anchor below can shift
        // past a multi-row editor, and before the draw call so the closure
        // never borrows `self` (the grid's `&mut` state borrow would conflict
        // with it).
        // Capture the shell's prompt row once per draw, in every mode (task
        // 159, DC-112): it is the anchor a later `Stale` Enter reads the typed
        // line back with, so it may not depend on AI mode being on. The AI row
        // below only reads the settled text.
        self.capture_prompt_row();
        let ai_row = self.compose_ai_row_view(main_area);
        let editor_extra_rows = ai_row.as_ref().map_or(0, AiRow::extra_rows);

        // Ghost text (task 018): the dim suggestion on the shell cursor's
        // row, composed *before* the draw call (as above). Display-only —
        // the PTY never receives ghost bytes.
        let ghost_view = self.compose_ghost_view(main_area);

        // The inline transcript overlay (a turn is running), composed
        // *before* the draw call (as above).
        let overlay = self.compose_overlay(main_area, editor_extra_rows);

        // The modal entrance/exit (task 102, DC-089): when a picker just
        // opened or closed between the last draw and this one, resolve its
        // transition. An open snapshots the picker's cells inside the draw
        // (they exist only once the frame is composed); a close uses the
        // cached snapshot of the picker's last composed frame. Gates, the
        // transcript and the compact editor never transition — a decision
        // surface is never animated (DC-073).
        let picker = self.picker_rect(&overlay, main_area);
        let modal_transition = self.modal_transition(picker);

        // The `⏺ Reasoning…` markers' absolute screen rows (DC-060): stored
        // here, between the compose and the draw, so the mouse handler can
        // hit-test them without recomposing the overlay (the same pattern as
        // the topbar's `hovered`).
        self.overlay_reasoning_row = overlay
            .as_ref()
            .map(|o| overlay_reasoning_screen_row(o, main_area.y))
            .flatten();
        self.panel_reasoning_row = panel_view
            .as_ref()
            .map(|v| {
                panel_reasoning_screen_row(v.reasoning_row, panel_area.map(|a| a.y).unwrap_or(0))
            })
            .flatten();

        // The topbar's state and hover highlight, composed *before* the
        // draw call so the closure never borrows `self` (as above). Task 086
        // (DC-073): a running turn does *not* disable the hover — the click
        // works during a turn (the modal surfaces stay reachable), so the
        // affordance has to say so. Only a modal/gate that owns the screen
        // (which already ignores the pointer) stops the highlight.
        let topbar_state = self.topbar_state();
        let topbar_hover = if self.quote_choice.is_none()
            && self.exit_choice.is_none()
            && self.go_choice.is_none()
            && self.undo_view.is_none()
            && self.history_view.is_none()
        {
            self.hovered
        } else {
            None
        };

        // The status strip's state, composed *before* the draw call (as
        // above).
        let strip_state = self.strip_state();
        // Focus is read before the draw closure (the grid's `&mut` borrow
        // must be the only mutable access while it runs).
        let panel_focused = self.panel_focus == PaneFocus::Panel;
        // The animation clock (task 097): one instant for every effect's
        // post-pass this frame, read before the closure borrows `self`.
        let anim_now = Instant::now();

        self.terminal
            .draw(|f| {
                // Reset the buffer so stale cells from the previous frame do
                // not persist (we redraw the full grid every frame).
                f.buffer_mut().reset();

                // The gaps keep the terminal's own background (task 053): the
                // space between a bar and the grid must not look like a
                // stretched bar.
                let terminal_bg = Style::default().bg(theme::bg());
                f.buffer_mut().set_style(top_gap, terminal_bg);
                f.buffer_mut().set_style(bottom_gap, terminal_bg);
                // Task 058: the column between the app pane and the panel is
                // terminal background — the vertical twin of DC-046's gaps.
                if let Some(panel) = panel_area {
                    f.buffer_mut().set_style(
                        Rect::new(
                            panel.x.saturating_sub(PANEL_GAP_COLS),
                            panel.y,
                            PANEL_GAP_COLS,
                            panel.height,
                        ),
                        terminal_bg,
                    );
                }

                // The terminal grid (always rendered, into the app pane).
                let term = self.state.term();
                render::draw(f.buffer_mut(), term, main_area);

                // Position the hardware cursor: at the AI-mode editor cursor
                // (the row is painted below), else at the shell's cursor.
                // Every position is clamped to the area: an out-of-range
                // cursor (a grid/state desync) must never panic the main
                // thread (task 010).
                let content = term.renderable_content();
                let offset = term.grid().display_offset();
                if let Some(row) = &ai_row {
                    paint_ai_row(f, row, main_area);
                    // The caret's screen row: the editor's start row plus its
                    // offset within the wrapped layout.
                    let caret_row = row.row.saturating_add(row.cursor.0);
                    if caret_row < main_area.height as usize {
                        let x = main_area.x
                            + (row.cursor.1 as u16).min(main_area.width.saturating_sub(1));
                        f.set_cursor_position(ratatui::layout::Position {
                            x,
                            y: main_area.y + caret_row as u16,
                        });
                    }
                } else if content.cursor.shape != CursorShape::Hidden {
                    if let Some(viewport) =
                        alacritty_terminal::term::point_to_viewport(offset, content.cursor.point)
                    {
                        if viewport.line < main_area.height as usize
                            && viewport.column.0 < main_area.width as usize
                        {
                            let x = main_area.x + viewport.column.0 as u16;
                            let y = main_area.y + viewport.line as u16;
                            f.set_cursor_position(ratatui::layout::Position { x, y });
                        }
                    }
                }

                // Ghost text (task 018): the dim suggestion after the shell
                // cursor, clipped at the row's edge (display-only).
                if let Some(gv) = &ghost_view {
                    paint_ghost_buf(f.buffer_mut(), gv, main_area);
                }

                // The inline transcript overlay (plain lines below the cursor).
                if let Some(ov) = &overlay {
                    draw_overlay(f, ov, main_area);
                }

                // The side panel (task 058): Basher-owned surface beside the
                // app. The hardware cursor moves into its prompt row only
                // while the panel has focus, so the app's caret and the
                // panel's caret can never be visible at once.
                if let (Some(area), Some(view)) = (panel_area, panel_view) {
                    paint_panel(f, area, view, panel_focused);
                }

                // Topbar row on top: clickable segments (left) + system
                // info (right), with the `(AI active)` badge while a turn
                // runs or AI mode is on. The context ring is deliberately not
                // here: it lives in the bottom strip only (one gauge, one
                // percentage).
                hud::draw(f, hud_area, &topbar_state, topbar_hover);

                // The bottom status strip (task 016): a read-only summary
                // of mode, context, usage and cwd.
                hud::strip::draw(f, strip_area, &strip_state);

                // Short-lived one-line notice, bottom-left (e.g. an unknown
                // built-in `:`-command).
                if let Some((msg, _)) = &self.notice {
                    let text_width = msg.chars().count() as u16;
                    let width = (text_width + 2).min(main_area.width);
                    let y = main_area.y + main_area.height.saturating_sub(1);
                    let area = Rect::new(main_area.x, y, width, 1);
                    let style = Style::default()
                        .fg(theme::ansi(1))
                        .bg(theme::bg())
                        .add_modifier(Modifier::DIM);
                    // Left/right borders only: a one-row box has no room for
                    // top/bottom borders.
                    let block = Block::default()
                        .borders(Borders::LEFT | Borders::RIGHT)
                        .style(style);
                    let inner = block.inner(area);
                    f.render_widget(block, area);
                    f.render_widget(ratatui::widgets::Paragraph::new(msg.as_str()), inner);
                }

                // Animations (task 097, DC-084): the last pass over the
                // composed frame, so an effect can mask or overdraw any
                // surface. Nothing running → no buffer work at all.
                let frame_area = f.area();
                // The modal entrance/exit (task 102, DC-089): the effect
                // starts with the picker's own cells. `buffer_mut` is the
                // only buffer access `Frame` exposes — read-only use, taken
                // after the frame is fully composed.
                match modal_transition {
                    ModalTransition::Open(rect) => {
                        let cells = crate::anim::snapshot(f.buffer_mut(), rect);
                        // Keep the exit's source fresh from the first frame
                        // on (the exit must show the picker as it was last
                        // composed).
                        self.modal_cells = Some(cells.clone());
                        self.animations.start(
                            crate::anim::EffectId::Modal,
                            crate::anim::Goal::Modal {
                                rect,
                                open: true,
                                cells,
                            },
                            anim_now,
                        );
                    }
                    ModalTransition::Close { rect, cells } => {
                        self.animations.start(
                            crate::anim::EffectId::Modal,
                            crate::anim::Goal::Modal {
                                rect,
                                open: false,
                                cells,
                            },
                            anim_now,
                        );
                    }
                    ModalTransition::None => {
                        // No transition, but the picker may be on screen:
                        // keep the exit's snapshot current every frame
                        // (ratatui 0.30 exposes no previous-frame buffer).
                        if let Some(rect) = picker {
                            self.modal_cells = Some(crate::anim::snapshot(f.buffer_mut(), rect));
                        }
                    }
                }
                self.animations.paint(f.buffer_mut(), frame_area, anim_now);
            })
            .map_err(AppError::Io)?;

        Ok(())
    }
    /// Compose the ghost-text view for [`App::draw`] (task 018), or `None`
    /// when there is nothing to paint: a modal or a turn owns the view, AI
    /// mode paints its own row, the mirror is disarmed (the shell's line
    /// editor is out of sync), or the cursor cannot be mapped to a viewport
    /// cell.
    fn compose_ghost_view(&mut self, term_area: Rect) -> Option<GhostView> {
        if self.ai_mode
            || self.app_owns_screen
            || self.turn.is_some()
            || self.quote_choice.is_some()
            || self.exit_choice.is_some()
            || self.go_choice.is_some()
            || self.undo_view.is_some()
            || self.history_view.is_some()
            || self.palette.is_some()
        {
            return None;
        }
        if !self.watcher.armed() {
            return None;
        }
        // The ghost text is appended after the whole line: it is only true at
        // the end of the line (DC-070).
        if !self.watcher.cursor_at_end() {
            return None;
        }
        let term = self.state.term();
        let offset = term.grid().display_offset();
        let cursor_point = term.renderable_content().cursor.point;
        let viewport = alacritty_terminal::term::point_to_viewport(offset, cursor_point)?;
        let (row, col) = (viewport.line, viewport.column.0);
        if row >= term_area.height as usize || col >= term_area.width as usize {
            return None;
        }
        if let Some(suggestion) = self.ghost.suggestion() {
            let mut text = ghost::ghost_text(self.watcher.line(), suggestion);
            if self.ghost_remembered {
                // The remembered tag (task 023): dim, after the command.
                text.push_str(&crate::i18n::t("app-remembered"));
                if self.ghost_stale {
                    // The drift guard (task 028): the pair has drifted
                    // from reality (missing paths, or a recent failure).
                    text.push_str(&crate::i18n::t("app-stale"));
                }
            }
            return Some(GhostView {
                row,
                col,
                text,
                spinner: None,
            });
        }
        if self.ghost.is_pending() {
            let started = self.ghost_pending_at?;
            let frames = started.elapsed().as_millis() / SPINNER_TICK.as_millis();
            let frame = (frames as usize) % SPINNER_FRAMES.len();
            return Some(GhostView {
                row,
                col,
                text: String::new(),
                spinner: Some(SPINNER_FRAMES[frame].to_owned()),
            });
        }
        None
    }
    /// The inline overlay's styled lines and their screen rect, composed for
    /// the *current* layout (task 099, DC-087) — captured at the moment the
    /// conversation's surface switches, because after the switch the overlay
    /// is no longer composed at all and the frame cannot be its source.
    /// `None` when there is no overlay.
    pub(crate) fn capture_overlay(&mut self) -> Option<(Vec<Line<'static>>, Rect)> {
        let main = self.app_pane();
        // The same `editor_extra_rows` the draw path derives, so the anchor
        // lands where the overlay really sat.
        let editor_extra_rows = self
            .compose_ai_row_view(main)
            .map(|row| row.extra_rows())
            .unwrap_or(0);
        let overlay = self.compose_overlay(main, editor_extra_rows)?;
        let height =
            (overlay.lines.len() as u16).min(main.height.saturating_sub(overlay.anchor_row as u16));
        let rect = Rect::new(
            main.x,
            main.y.saturating_add(overlay.anchor_row as u16),
            main.width,
            height,
        );
        Some((overlay.lines, rect))
    }
    /// Compose the inline transcript overlay for the running turn, or `None`
    /// when no turn is active. The anchor is one screen row below the shell
    /// cursor, shifted down by the extra rows of a multi-row AI-mode editor
    /// (`editor_extra_rows`, task 011) so the transcript never underlaps the
    /// editor; the lines are the transcript's tail, capped to the space
    /// between the anchor and the bottom of the terminal area.
    fn compose_overlay(&mut self, term_area: Rect, editor_extra_rows: usize) -> Option<Overlay> {
        if self.turn.is_none()
            && self.quote_choice.is_none()
            && self.exit_choice.is_none()
            && self.go_choice.is_none()
            && self.undo_view.is_none()
            && self.history_view.is_none()
            && self.resume_view.is_none()
            && self.palette.is_none()
            && self.info_view.is_none()
            && !self.compact_open
            && self.compact_note.is_none()
            && !self.human.is_active()
        {
            return None;
        }
        // The shell cursor's screen row (the same source the cursor-positioning
        // code uses): the VT cursor point, mapped through the display offset.
        let term = self.state.term();
        let offset = term.grid().display_offset();
        let cursor_point = term.renderable_content().cursor.point;
        let cursor_row = alacritty_terminal::term::point_to_viewport(offset, cursor_point)
            .map(|viewport| viewport.line)
            .unwrap_or(0);

        let mut anchor_row = overlay_anchor_clamped(
            overlay_anchor_row(cursor_row, editor_extra_rows),
            term_area.height,
        );
        // Rows available between the anchor and the bottom of the terminal area.
        let mut capacity = term_area.height.saturating_sub(anchor_row as u16) as usize;

        // BR-018 / UX: a picker (the palette, `:undo`, `Ctrl+R`, `:resume`, the
        // reply overlay) is a modal that owns the keyboard, so it is anchored
        // at the **top of the grid**, drawn as a floating box, and may use the
        // full grid — the box's border costs two rows and two columns.
        if self.palette.is_some()
            || self.undo_view.is_some()
            || self.history_view.is_some()
            || self.resume_view.is_some()
            || self.info_view.is_some()
        {
            anchor_row = 0;
            capacity = term_area.height.saturating_sub(2) as usize;
        }
        // The width a picker's rows may use, inside the box's left/right
        // borders.
        let picker_width = term_area.width.saturating_sub(2) as usize;

        // The command palette (task 046): the only overlay that is pure
        // information, so it wins over everything else.
        if let Some(palette) = &self.palette {
            let lines = palette_view_lines(palette, picker_width, capacity);
            return Some(Overlay::boxed(anchor_row, lines));
        }

        if let Some(view) = &self.undo_view {
            let lines = undo_view_lines(view, capacity);
            return Some(Overlay::boxed(anchor_row, lines));
        }

        // The history picker (task 019): the same anchor pattern.
        if let Some(view) = &self.history_view {
            let lines = history_view_lines(view, picker_width, capacity);
            return Some(Overlay::boxed(anchor_row, lines));
        }

        // The session picker (task 020): the same anchor pattern.
        if let Some(view) = &self.resume_view {
            let lines = resume_view_lines(view, picker_width, capacity);
            return Some(Overlay::boxed(anchor_row, lines));
        }

        // The reply overlay (BR-017): the scrollable listing of a `:`-command.
        if let Some(view) = &self.info_view {
            let lines = info_view_lines(view, picker_width, capacity);
            return Some(Overlay::boxed(anchor_row, lines));
        }

        // The compaction steering prompt (task 022): one dim line below
        // the cursor — `compact ▸ <steering text>` (an empty text means
        // the default summary).
        if self.compact_open {
            let line = crate::i18n::ta(
                "app-compact",
                &[("arg1", format!("{}", self.compact_editor.buffer()))],
            );
            return Some(Overlay::plain(
                anchor_row,
                vec![Line::styled(line, auto_tag_style())],
                None,
            ));
        }

        // The compacted-context note (task 022): the one-line marker below
        // the cursor, the full summary below it when expanded (Tab).
        if let Some(note) = &self.compact_note {
            let width = usize::from(self.config.ui.content_width(term_area.width)).max(1);
            let mut lines = vec![Line::styled(note.line(), auto_tag_style())];
            if note.expanded {
                for piece in wrapped_reasoning_lines(&note.summary, width) {
                    lines.push(Line::styled(piece, auto_tag_style()));
                }
            }
            return Some(Overlay::plain(anchor_row, lines, None));
        }

        // Task 085 (DC-072): a full-screen app owns the grid. Basher's own
        // modal surfaces above may still paint over it — they are the user's
        // deliberate detour (task 046/056/058) — but nothing the *assistant*
        // produces may: no live transcript, no spinner, no streamed answer, no
        // choice. A running turn keeps its transcript for the side panel
        // (`record_panel_turn`) and the strip/notice says where it went.
        if self.app_owns_screen {
            return None;
        }

        // Task 058: while the side panel is open it renders the running turn.
        // The inline overlay must not paint the same transcript over the
        // app's grid (the modal surfaces above still may — they are the only
        // overlay Basher has while the panel is up).
        if self.panel_open {
            return None;
        }

        // No turn running: the overlay is the quote choice alone — the
        // reverse-video prompt below the fresh prompt (DC-020), wrapped so
        // the `[y/N]` answer stays visible at narrow widths (~44 cols). The
        // quit confirmation (task 084) is the same shape and wins the slot
        // when both are open (it is the one that can end the session). With
        // neither choice open, the human lane still owns whatever it holds
        // (task 110, DC-095): the text typed during the last turn and the
        // queued prompts are painted under the prompt, so a commit can never
        // erase the user's own words (requirement 7).
        let Some(turn) = self.turn.as_ref() else {
            if let Some(prompt) = self
                .exit_choice
                .as_ref()
                .map(|choice| &choice.prompt)
                .or_else(|| self.go_choice.as_ref().map(|choice| &choice.prompt))
                .or_else(|| self.quote_choice.as_ref().map(|choice| &choice.prompt))
            {
                let lines = wrapped_reasoning_lines(prompt, term_area.width as usize)
                    .into_iter()
                    .map(|text| Line::styled(text, style_for(TKind::Approval)))
                    .collect();
                return Some(Overlay::plain(anchor_row, lines, None));
            }
            if !self.human.is_active() {
                return None;
            }
            let width = usize::from(self.config.ui.content_width(term_area.width)).max(1);
            let lane_text = lane_display(self.human.editor.buffer(), self.human.editor.cursor());
            let queued: Vec<String> = self.human.queue.iter().cloned().collect();
            let mut lines: Vec<Line<'static>> =
                lane_head_lines(&lane_text, &queued, self.go_mode())
                    .into_iter()
                    .flat_map(|line| wrap_lane_line(head_line_to_line(&line), line.kind, width))
                    .collect();
            // The offer (task 110, DC-095): a stop, a denial or an error keeps
            // the queue in the user's hands, and this line says which keys.
            if !queued.is_empty() {
                lines.extend(wrap_lane_line(
                    Line::styled(queue_offer_line(queued.len()), auto_tag_style()),
                    TKind::Notice,
                    width,
                ));
            }
            debug_assert_fit(width, "lane", &lines);
            return Some(Overlay::plain(anchor_row, lines, None));
        };

        // The transcript as ratatui lines: the styled head (reasoning marker,
        // tool steps, notices), the model's answer rendered as markdown, and —
        // on a failed turn — the final error line. The head comes from the one
        // shared width-aware composer (DC-091), so the overlay, the panel and
        // the commit path agree and nothing in the head is clipped.
        let width = usize::from(self.config.ui.content_width(term_area.width)).max(1);
        let error = error_of(turn.reason.as_ref());
        // DC-060: the user's prompt is the transcript's first line, so the
        // user's own words stay visible for the whole turn. The live frame
        // animates the running step's leading glyph (task 105). Only the last
        // few raw reasoning lines can ever be visible (the overlay shows a
        // tail), so just those are wrapped — a full re-wrap per frame is
        // O(text).
        let reasoning_stream = if turn.reasoning_expanded && !turn.reasoning_text.is_empty() {
            last_raw_lines(&turn.reasoning_text, capacity.saturating_add(2))
        } else {
            ""
        };
        // The human lane (task 110, DC-095): the line the user is typing
        // (with its cursor mark) and the queued assistant prompts. Both are
        // owned copies, so the borrow of the lane ends here — the grid may be
        // scrolled below.
        let lane_text = lane_display(self.human.editor.buffer(), self.human.editor.cursor());
        let queued: Vec<String> = self.human.queue.iter().cloned().collect();
        let head = TurnHead {
            prompt: &turn.prompt,
            reasoning: turn.reasoning,
            activity: &turn.activity,
            notes: &turn.notes,
            frame: Some(turn.spinner_frame),
            spinner_pending: turn_spinner_pending(turn),
            reasoning_stream,
            running: &turn.running,
            // The human lane (task 110, DC-095): the user's live line, painted
            // under the prompt exactly as the design shows it.
            lane: &lane_text,
            queued: &queued,
            // AUTO (task 109, DC-096): the live overlay's prompt marker says
            // whether this turn is running without prompts.
            go: self.go_mode(),
        };
        let (mut lines, mut reasoning_row) = compose_turn_head(width, &head);
        // The compaction that ran before this turn (task 022): the one
        // line at the top of the transcript, the full summary when
        // expanded (Tab).
        if let Some(note) = &turn.compaction {
            let note_lines = compaction_note_lines(note, width);
            reasoning_row = reasoning_row.map(|i| i + note_lines.len());
            lines.splice(0..0, note_lines);
        }
        // Only the visible tail of the answer is ever shown, so parse a
        // bounded suffix of it (from a block boundary): a full re-parse of
        // the whole answer on every draw made the streaming paint lag grow
        // with the answer size (measured ~100 ms per frame at 150k chars).
        //
        // Task 043: the horizon is a whole screenful, not the (pre-scroll)
        // free rows — the overlay scrolls the terminal to make room while a
        // turn streams, so anything less would render a transcript too short
        // to be worth scrolling for. Still bounded by the screen, so the
        // per-frame cost stays flat no matter how long the answer grows.
        let horizon = usize::from(term_area.height)
            .saturating_sub(1)
            .max(capacity)
            + 4;
        // Task 011: the answer block is indented (the head's tool-step and
        // reasoning markers are not — the indent marks the model's text). The
        // wrap is done at the reduced width so the indented lines still fit.
        let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
        let render_width = width.saturating_sub(indent);
        // Task 156 (B): tables use the terminal width, not the `ui.text_width`
        // cap the prose keeps (their rows are preformatted, so they survive the
        // renderer and are never re-wrapped).
        let table_width = usize::from(term_area.width).saturating_sub(indent);
        // Task 125: the live answer's own per-frame work, measured (the
        // harness asserts no frame's render work exceeds 5 ms at 150k chars).
        let answer_at = std::time::Instant::now();
        // The window carries the block/inline context its cut removed (task
        // 125): without it a fence, a table or a `**` that opened above the
        // cut rendered as plain reflowed text until the turn committed. The
        // context is looked up, not scanned — it was fed by the deltas — so
        // the per-frame cost stays O(window), never O(answer).
        let window = turn.answer_context.overlay_window(&turn.answer, horizon);
        // The same width the commit will use (task 052), so a table is laid
        // out identically while the answer streams and after it lands; the
        // maxima are the whole table's, so a cell that scrolled off cannot
        // narrow a live column.
        let answer_md = crate::ai::markdown::parse_windowed(
            &window.text,
            table_width,
            (!window.table_maxima.is_empty()).then_some(window.table_maxima.as_slice()),
        );
        let mut answer_lines = crate::ai::markdown::to_ratatui_lines(&answer_md, render_width);
        // The preamble is context, never answer: its rows are dropped, so the
        // visible tail stays row-for-row the committed one (DC-045).
        answer_lines.drain(..window.preamble_lines.min(answer_lines.len()));
        lines.extend(crate::ai::markdown::indent_ratatui_lines(answer_lines));
        crate::trace::micros("overlay answer", answer_at.elapsed());
        if let Some(tail) = tail_line(error).or_else(|| stopped_line(turn.reason.as_ref())) {
            lines.extend(wrap_lane_line(head_line_to_line(&tail), tail.kind, width));
        }
        // The inline approval prompt (always visible, at the bottom): the
        // shared gate composer wraps it so the command is fully readable
        // (DC-091).
        if let Some((_, command)) = &turn.approval_pending {
            lines.extend(compose_gate_lines(
                width,
                command,
                &turn.describe,
                self.approval_deferred,
            ));
        }
        // Task 156: a table row may be as wide as the terminal (minus the
        // indent), so the honest bound here is the terminal width, not the
        // `ui.text_width` cap the prose keeps.
        debug_assert_fit(usize::from(term_area.width), "overlay", &lines);
        // Task 043: make the streaming transcript behave like real output.
        // When the text needs more rows than are free below the shell cursor,
        // scroll the terminal content (the shell prompt included) up instead
        // of overwriting the last row: the newest line always lands on a
        // fresh row, exactly as if the output had been printed. Never while
        // the user is scrolled back through history.
        if lines.len() > capacity && self.state.term().grid().display_offset() == 0 {
            let deficit = lines.len() - capacity;
            // Keep at least one row above the transcript (the prompt's own
            // row), so the scrolled-away content stays anchored on screen.
            let delta = deficit.min(anchor_row.saturating_sub(1));
            if delta > 0 {
                self.scroll_grid_up(delta);
                anchor_row = overlay_anchor_clamped(
                    overlay_anchor_row(self.cursor_viewport_row(), editor_extra_rows),
                    term_area.height,
                );
                capacity = term_area.height.saturating_sub(anchor_row as u16) as usize;
            }
        }
        // Show the tail (newest at the bottom) when there are more lines than
        // fit.
        if lines.len() > capacity {
            let skip = lines.len() - capacity;
            lines = lines.split_off(skip);
            reasoning_row = reasoning_row.and_then(|i| i.checked_sub(skip));
        }
        Some(Overlay::plain(anchor_row, lines, reasoning_row))
    }
    /// Draw one frame of the shutdown screen (card 160): the yellow frame,
    /// a spinner, and "shutting down services…" centered in the middle.
    /// The caller advances `frame` — the spinner never stands still.
    ///
    /// The screen is best-effort: the driving terminal can vanish while the
    /// teardown runs (there is nobody left to show it to), and the teardown
    /// must run regardless — so a draw error is returned, never fatal.
    fn draw_shutdown_screen(&mut self, frame: usize, shell_exited: bool) -> Result<(), AppError> {
        self.terminal
            .draw(|f| {
                f.buffer_mut().reset();
                // Dark background so the message is readable on any parent
                // terminal profile (the old version could paint white-on-white).
                let area = f.area();
                f.buffer_mut()
                    .set_style(area, Style::default().bg(theme::bg()));
                let style = Style::default().fg(Color::Yellow).bg(theme::bg()).bold();
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(style)
                    .style(Style::default().bg(theme::bg()));
                let inner = block.inner(area);
                let spinner = SPINNER_FRAMES[frame % SPINNER_FRAMES.len()];
                let mut lines = vec![];
                // When the exit came from the shell itself, say so: the
                // services are shutting down *because* the shell is gone.
                if shell_exited {
                    lines.push(Line::styled(
                        crate::i18n::t("app-shell-exited"),
                        Style::default().fg(theme::ansi(8)).bg(theme::bg()),
                    ));
                }
                lines.push(Line::styled(
                    format!(
                        "{} {}",
                        spinner,
                        crate::i18n::t("app-shutting-down-services")
                    ),
                    style,
                ));
                // Vertically centered: the message block sits in the middle
                // rows.
                let middle = inner.height / 2;
                let height = lines.len() as u16;
                let top = middle.saturating_sub(height / 2);
                f.render_widget(block, area);
                f.render_widget(
                    ratatui::widgets::Paragraph::new(lines).alignment(Alignment::Center),
                    Rect::new(inner.x, inner.y + top, inner.width, height),
                );
            })
            .map_err(AppError::Io)
            .map(|_| ())
    }

    /// The shutdown screen (card 160): the owner's yellow frame, animated
    /// with "shutting down services…" while the teardown actually runs, and
    /// Basher exits when it is done — no keypress. The draws are
    /// best-effort; the teardown is the contract.
    pub(crate) fn show_shutdown(&mut self) {
        let start = Instant::now();
        let mut frame = 0usize;
        // The screen is up immediately; the teardown runs behind it. Whether
        // the shell itself exited decides the context line, and it is fixed
        // before the teardown (the PTY kill must not change the message).
        let shell_exited = self.shell_exited();
        let _ = self.draw_shutdown_screen(frame, shell_exited);

        // The turn winds down first: the flag asks the agent thread to stop,
        // and the spinner keeps spinning while it does (a stubborn command
        // is SIGKILL'd by the escalation clock, DC-094, so the wait is
        // bounded).
        if let Some(turn) = &self.turn {
            turn.stop.store(true, Ordering::Relaxed);
        }
        while self
            .turn
            .as_ref()
            .is_some_and(|turn| !turn.thread.is_finished())
        {
            if !liveness::lost() {
                frame = (frame + 1) % SPINNER_FRAMES.len();
                let _ = self.draw_shutdown_screen(frame, shell_exited);
            }
            std::thread::sleep(SPINNER_TICK);
        }
        // The thread is finished: the join is instant, and the outcome is
        // folded into the session (the conversation persists).
        self.stop_turn();

        // The services die with Basher (DC-037, DC-053): the Open Terminal
        // sidecar, the managed web-search instance, and the local model.
        self.stop_services();
        if !liveness::lost() {
            frame = (frame + 1) % SPINNER_FRAMES.len();
            let _ = self.draw_shutdown_screen(frame, shell_exited);
        }
        self.stop_pty();
        self.shutdown_done = true;

        // Hold the message long enough to read even when the teardown was
        // instant; a vanished terminal needs no hold.
        while !liveness::lost() && start.elapsed() < SHUTDOWN_MIN_DISPLAY {
            frame = (frame + 1) % SPINNER_FRAMES.len();
            let _ = self.draw_shutdown_screen(frame, shell_exited);
            std::thread::sleep(SPINNER_TICK);
        }
        // Discard anything queued behind the exit so it cannot leak into the
        // parent shell after the terminal is restored.
        drain_pending_events();
    }
}
