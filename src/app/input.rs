//! Key and mouse routing (task 151): the raw `KeyEvent`/`MouseEvent` to
//! surface decision (DC-057, DC-097, DC-104, DC-093) — the free
//! classification helpers and the `App` key and mouse dispatchers. The
//! module is `App`-coupled: the free helpers are pure, the dispatchers read
//! and mutate `App` state directly.

use std::sync::atomic::Ordering;
use std::time::Instant;

use alacritty_terminal::term::TermMode;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use crate::agent::ApprovalDecision;
use crate::ai::trust::{classify_approval_key, ApprovalKey};
use crate::error::AppError;
use crate::hud;
use crate::hud::strip::NoticeKind;
use crate::input::{self, InputAction};

use super::App;
use super::{
    exit_choice_decision, go_choice_decision, is_lane_edit_key, lane_key_action, panel_body_point,
    panel_body_window, preview_to_lines, quote_choice_decision, recall_step, stop_key_verb,
    style_for, truncate_line, undo_confirm_press, ChoiceDecision, LaneKey, LineSelection,
    PaneFocus, RecallDir, StopVerb, TKind, UndoAction, KILL_LINE, PANEL_SCROLL_STEP,
};

/// Where a mouse event goes (task 009).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseRoute {
    /// The topbar row: hover/click a segment (basher's own UI — it keeps
    /// working over full-screen apps).
    Topbar,
    /// Scroll basher's own viewport: the wheel when the app does not track
    /// the mouse, or Shift+wheel over an app that does (the escape hatch).
    Viewport,
    /// Encode and forward to the shell app's PTY.
    Forward,
    /// Dropped (an event the app did not ask to receive).
    Ignore,
}

/// What a topbar action did (the shared mapping of the clickable segments
/// and the Alt-key hotkeys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopbarOutcome {
    /// Nothing the caller must react to.
    None,
    /// The user asked to quit (Ctrl+Q in the settings panel).
    Quit,
}

/// Route one mouse event given the shell app's mouse-tracking mode
/// (task 009).
///
/// The topbar row (row 0) always belongs to basher for clicks and hovers,
/// and the bottom status strip row (`height - 1`, task 016) never
/// forwards: it is a read-only display. When the app tracks the mouse
/// (`MOUSE_MODE` bits: click/drag/motion), every other event in the
/// terminal grid is forwarded to it — except Shift+wheel, which stays
/// basher's viewport escape hatch. When the app does not track the mouse,
/// only the wheel scrolls basher's viewport and everything else is dropped
/// (today's behavior).
#[must_use]
pub(crate) fn route_mouse(mode: TermMode, event: &MouseEvent, height: u16) -> MouseRoute {
    let wheel = matches!(
        event.kind,
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
    );
    let shift_wheel = wheel && event.modifiers.contains(KeyModifiers::SHIFT);
    let tracking = mode.intersects(TermMode::MOUSE_MODE);
    if event.row == height.saturating_sub(1) && height > 1 {
        // The status strip row: read-only. The wheel keeps scrolling the
        // viewport; clicks and hovers are dropped.
        return if wheel {
            MouseRoute::Viewport
        } else {
            MouseRoute::Ignore
        };
    }
    if event.row == 0 {
        // The HUD row: clicks/hovers are basher's; the wheel is forwarded
        // over a tracking app (the grid's first row, after clamping) and
        // scrolls the viewport otherwise.
        return if wheel && tracking && !shift_wheel {
            MouseRoute::Forward
        } else if wheel {
            MouseRoute::Viewport
        } else {
            MouseRoute::Topbar
        };
    }
    if tracking {
        if shift_wheel {
            MouseRoute::Viewport
        } else {
            MouseRoute::Forward
        }
    } else if wheel {
        MouseRoute::Viewport
    } else {
        MouseRoute::Ignore
    }
}

/// Whether a pointer event is part of a text-selection gesture (task 088,
/// DC-075): the left button's press, drag and release.
#[must_use]
pub(crate) fn is_selection_gesture(kind: MouseEventKind) -> bool {
    matches!(
        kind,
        MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left)
    )
}

/// The *viewport* cell a pointer event points at — `(row, column)` inside
/// `area` — or `None` when the pointer is outside it (task 088, DC-075).
#[must_use]
pub(crate) fn grid_point(area: Rect, mouse: &MouseEvent) -> Option<(usize, usize)> {
    if mouse.column < area.x
        || mouse.column >= area.x.saturating_add(area.width)
        || mouse.row < area.y
        || mouse.row >= area.y.saturating_add(area.height)
    {
        return None;
    }
    Some((
        usize::from(mouse.row - area.y),
        usize::from(mouse.column - area.x),
    ))
}

/// Whether this pointer event may still reach the shell app's PTY while a
/// turn runs (DC-060): only the wheel. A click or a motion event would be a
/// new way to interfere with the very app the turn is driving, while
/// scrolling an app is harmless and useful (DC-019: the turn owns the input;
/// the wheel was already the viewport's escape hatch).
#[must_use]
pub(crate) fn forwards_to_a_running_turn(kind: MouseEventKind) -> bool {
    matches!(kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown)
}

/// The key *class* for the trace log (task 108, DC-093): the code and the
/// modifiers, and for a character only the fact that it was one — never the
/// character itself. A log of what a program received must not become a log of
/// what the user typed (a password prompt's answer included).
#[must_use]
pub(crate) fn key_class(key: &KeyEvent) -> String {
    let code = match key.code {
        KeyCode::Char(_) => "Char".to_owned(),
        other => format!("{other:?}"),
    };
    format!("{code}+{:?}", key.modifiers)
}

/// The outcome of a key the ghost-text feature consumes (task 018): the key
/// never reaches the shell.
pub(crate) enum GhostKeyAction {
    /// Acceptance: write these bytes to the PTY — the suggestion becomes
    /// real shell input (the remaining suffix, or a kill-line + the full
    /// suggestion).
    Accept(Vec<u8>),
    /// Dismissal: the key is swallowed and nothing is written to the PTY.
    Dismiss,
}

/// Whether `key` accepts a ready ghost suggestion (task 018, task 159): only
/// `→` — **never `Tab`**, which is always the shell's own completion
/// (DC-112) — with the suggestion ready, the line mirror armed, and the cursor
/// at the line's end (the acceptance appends bytes computed from the whole
/// line, which readline only does at the end, DC-070).
///
/// Pure and `App`-free, so the key policy is testable on its own; the caller
/// ([`App::ghost_key_action`]) owns the byte computation.
#[must_use]
pub(crate) fn ghost_accept_key(
    key: &KeyEvent,
    ready: bool,
    armed: bool,
    cursor_at_end: bool,
) -> bool {
    key.kind == KeyEventKind::Press
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && key.code == KeyCode::Right
        && ready
        && armed
        && cursor_at_end
}

impl App {
    /// Handle a key while a turn is running: the PTY must not see it.
    ///
    /// With the approval prompt up (task 021), `y`/`Y` allows,
    /// `n`/`N`/Enter/Esc deny (Enter defaults to no), `d`/`D` asks a small
    /// model call to describe the command (the prompt stays up), and
    /// `a`/`A` trusts the command's prefix for the rest of the session and
    /// allows — except for dangerous commands, where `a` is refused and the
    /// prompt stays up. Without the prompt, Esc stops the run, Tab toggles
    /// the streamed reasoning text (collapsed by default), and every other
    /// key is ignored.
    pub(crate) fn handle_turn_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let approval_pending = self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some());
        let lane_empty = self.human.editor.is_empty();
        // The human lane's keys come first (task 110, DC-095): typing during a
        // turn edits the lane and never reaches the PTY (requirement 1), Enter
        // submits it and never answers a pending approval (requirement 5), and
        // Tab still toggles the reasoning while the lane is empty
        // (requirement 6). The gate's own answer keys (`y`/`n`/`d`/`a`, `Esc`)
        // are left to the approval branch below — the approval stays the only
        // key consumer for them.
        match lane_key_action(&key, approval_pending, lane_empty) {
            LaneKey::Submit => {
                self.submit_lane_line();
                return;
            }
            LaneKey::Edit => {
                self.edit_lane(key);
                return;
            }
            LaneKey::Toggle => {
                if let Some(turn) = &mut self.turn {
                    if let Some(note) = &mut turn.compaction {
                        note.expanded = !note.expanded;
                    } else {
                        turn.reasoning_expanded = !turn.reasoning_expanded;
                    }
                    self.dirty = true;
                }
                return;
            }
            LaneKey::Pass => {}
        }
        let Some(command) = self
            .turn
            .as_ref()
            .and_then(|t| t.approval_pending.as_ref())
            .map(|(_, c)| c.clone())
        else {
            // No prompt: Esc and Ctrl+C stop the run — and with a command
            // running they cancel it too (task 111, DC-094): the key sets
            // the flag and the UI thread sends the `kill_process`, because
            // the tool is blocked in a status poll. Every other key was
            // either the lane's (above) or is ignored. The stop keys never
            // touch a command the *user* typed in the lane: `turn.running`
            // holds the agent's own commands only (requirement 6).
            if let Some(turn) = &mut self.turn {
                if key.code == KeyCode::Esc
                    || (key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL))
                {
                    let (running, force) = (!turn.running.is_empty(), turn.cancel.is_some());
                    match stop_key_verb(running, force) {
                        StopVerb::Stop => {
                            if let Some(turn) = self.turn.as_mut() {
                                turn.stop.store(true, Ordering::Relaxed);
                            }
                            self.dirty = true;
                        }
                        StopVerb::Cancel { force } => self.cancel_running_commands(force),
                    }
                }
            }
            return;
        };
        match classify_approval_key(key, &command) {
            ApprovalKey::Allow => self.resolve_approval(ApprovalDecision::Allow),
            ApprovalKey::Deny => self.resolve_approval(ApprovalDecision::Deny),
            ApprovalKey::Describe => self.request_description(&command),
            ApprovalKey::Trust {
                trusted: true,
                explicit: false,
            } => {
                let rule = self.turn.as_mut().and_then(|t| t.trust.add(&command));
                // The step this allows carries the head's `auto` mark: a
                // command the user trusted at the prompt ran without one
                // (task 021's tag, kept honest).
                if let Some(turn) = self.turn.as_mut() {
                    turn.auto_approved.push(command.clone());
                }
                self.notice = Some((
                    NoticeKind::Info,
                    rule.map(|r| {
                        crate::i18n::ta(
                            "app-trust-r-is-now-auto-approved-this",
                            &[("r", format!("{r}"))],
                        )
                    })
                    .unwrap_or_else(|| crate::i18n::t("app-trust-nothing-to-add").to_owned()),
                    Instant::now(),
                ));
                self.dirty = true;
                self.resolve_approval(ApprovalDecision::Allow);
            }
            // `A` (task 109, DC-096): the exact command, this session. The
            // user read the precise text, so this overrides the danger rule
            // — the notice names both the command and the scope.
            ApprovalKey::Trust {
                trusted: true,
                explicit: true,
            } => {
                let added = self
                    .turn
                    .as_mut()
                    .and_then(|t| t.trust.add_explicit(&command));
                if let Some(turn) = self.turn.as_mut() {
                    turn.auto_approved.push(command.clone());
                }
                self.notice = Some((
                    NoticeKind::Warn,
                    added.map_or_else(
                        || crate::i18n::t("app-trust-nothing-to-add-2").to_owned(),
                        |text| {
                            crate::i18n::ta(
                                "app-explicit-trust-text-is-allowed-for-this",
                                &[("text", format!("{text}"))],
                            )
                        },
                    ),
                    Instant::now(),
                ));
                self.dirty = true;
                self.resolve_approval(ApprovalDecision::Allow);
            }
            ApprovalKey::Trust {
                trusted: false,
                explicit: false,
            } => {
                // Hard deny (DC-028): `a` never silently trusts a dangerous
                // command — and it names the two real escapes instead of
                // dead-ending (task 109, DC-096, requirement 6).
                self.notice = Some((
                    NoticeKind::Warn,
                    crate::i18n::t("app-dangerous-commands-can-t-be-trusted-with").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
            }
            // Unreachable today (`A` is always trusted, `a` is the only
            // explicit:false producer); kept so the pair stays exhaustive.
            ApprovalKey::Trust {
                trusted: false,
                explicit: true,
            } => {}
            ApprovalKey::Ignore => {}
        }
    }

    /// Handle a key while AI mode is on (DC-021): the shell must not see it.
    /// Returns `true` when the app should quit (Ctrl+Q).
    pub(crate) fn handle_ai_mode_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        // Ctrl+Q quits and Ctrl+Alt+Up/Down scroll, exactly like the normal
        // path.
        match input::from_key(key) {
            InputAction::Quit => return true,
            InputAction::ScrollUp(n) => {
                self.scroll_up(n);
                return false;
            }
            InputAction::ScrollDown(n) => {
                self.scroll_down(n);
                return false;
            }
            _ => {}
        }
        // The toggle key or Esc exits AI mode (the buffer is discarded).
        if input::is_ai_mode_toggle(&key) || key.code == KeyCode::Esc {
            self.ai_mode = false;
            self.editor.clear();
            self.dirty = true;
            return false;
        }
        // Ctrl+K opens the compaction steering prompt (task 022) — the
        // prompt then owns the keyboard via the main routing.
        if input::is_compact_key(&key) {
            self.open_compaction();
            return false;
        }
        let changed = match key.code {
            // Enter submits the line to the AI (the PTY never sees it); an
            // empty buffer submits nothing (no turn, no newline, no PTY
            // write).
            KeyCode::Enter => {
                if self.editor.is_empty() {
                    false
                } else {
                    if let Some(line) = self.editor.take_line() {
                        self.submit_ai_line(line);
                    }
                    true
                }
            }
            // Ctrl+A / Ctrl+E jump to the line's edges.
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.home();
                true
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editor.end();
                true
            }
            // Printable characters (SHIFT is fine) extend the buffer.
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.editor.insert(c);
                true
            }
            KeyCode::Backspace => {
                self.editor.backspace();
                true
            }
            KeyCode::Delete => {
                self.editor.delete();
                true
            }
            KeyCode::Left => {
                self.editor.left();
                true
            }
            KeyCode::Right => {
                self.editor.right();
                true
            }
            KeyCode::Home => {
                self.editor.home();
                true
            }
            KeyCode::End => {
                self.editor.end();
                true
            }
            // F-keys, PageUp/Down, other Ctrl+anything: ignored.
            _ => false,
        };
        if changed {
            self.dirty = true;
        }
        // A built-in run from AI mode may ask to leave (task 046): the event
        // loop performs the teardown when this is set.
        std::mem::take(&mut self.quit_requested)
    }

    /// The panel's keys (task 058): the classification is the pure
    /// [`input::panel_key_action`], the effects live here. Returns `true`
    /// when Basher should quit. No key ever reaches the app's PTY — with the
    /// panel focused the app receives nothing at all.
    pub(crate) fn handle_panel_key(&mut self, key: KeyEvent) -> Result<bool, AppError> {
        let approval_pending = self
            .turn
            .as_ref()
            .and_then(|turn| turn.approval_pending.as_ref())
            .is_some();
        match input::panel_key_action(&key, approval_pending) {
            input::PanelKeyAction::Approval => self.handle_turn_key(key),
            input::PanelKeyAction::TogglePanel => self.close_panel()?,
            input::PanelKeyAction::BackToApp => {
                self.panel_focus = PaneFocus::App;
                self.dirty = true;
            }
            input::PanelKeyAction::Palette => self.open_palette(),
            input::PanelKeyAction::Submit => self.submit_panel_line(),
            input::PanelKeyAction::ScrollUp => self.panel_scroll_by(PANEL_SCROLL_STEP as isize),
            input::PanelKeyAction::ScrollDown => {
                self.panel_scroll_by(-(PANEL_SCROLL_STEP as isize));
            }
            input::PanelKeyAction::Quit => return Ok(true),
            input::PanelKeyAction::Edit => self.edit_panel_line(key),
            input::PanelKeyAction::Ignore => {}
        }
        // A built-in run from the panel may ask to leave for the settings
        // surface and back out of Basher (the `:settings` quit path).
        Ok(std::mem::take(&mut self.quit_requested))
    }

    /// The panel prompt's editor keys (the AI-mode editor's set, minus the
    /// keys the panel routing owns: Enter, Esc, F1, Ctrl+Q).
    fn edit_panel_line(&mut self, key: KeyEvent) {
        let changed = match key.code {
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.panel_editor.home();
                true
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.panel_editor.end();
                true
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.panel_editor.insert(c);
                true
            }
            KeyCode::Backspace => {
                self.panel_editor.backspace();
                true
            }
            KeyCode::Delete => {
                self.panel_editor.delete();
                true
            }
            KeyCode::Left => {
                self.panel_editor.left();
                true
            }
            KeyCode::Right => {
                self.panel_editor.right();
                true
            }
            KeyCode::Home => {
                self.panel_editor.home();
                true
            }
            KeyCode::End => {
                self.panel_editor.end();
                true
            }
            _ => false,
        };
        if changed {
            self.dirty = true;
        }
    }

    /// Handle one key while the undo list is open (DC-024): the list owns
    /// the keyboard. Esc/q close (or cancel the warning first), ↑/↓/k/j
    /// move (wrapping), Enter toggles the bounded before-vs-after preview,
    /// r restores. With external verification on (task 029) a drifted op
    /// first opens the warning view; a second r on it restores anyway. The
    /// fresh safety snapshot always runs first, then the restore, then the
    /// undo is journaled — the list stays open on a failure, with the
    /// error line.
    pub(crate) fn handle_undo_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        let Some(view) = self.undo_view.as_ref() else {
            return;
        };
        let action = match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => Some(UndoAction::Close),
            KeyCode::Char('r') | KeyCode::Char('R') => Some(UndoAction::Restore(view.selected)),
            KeyCode::Up | KeyCode::Char('k') => Some(UndoAction::Move(-1)),
            KeyCode::Down | KeyCode::Char('j') => Some(UndoAction::Move(1)),
            KeyCode::Enter => Some(UndoAction::TogglePreview(view.selected)),
            _ => None,
        };
        let Some(action) = action else {
            return;
        };
        match action {
            UndoAction::Close => {
                // Task 029: Esc on the warning cancels the restore intent
                // and returns to the list; a second Esc closes it.
                if let Some(view) = self.undo_view.as_mut() {
                    if view.warning.take().is_some() {
                        self.dirty = true;
                        return;
                    }
                }
                self.undo_view = None;
                self.dirty = true;
            }
            UndoAction::Move(delta) => {
                if let Some(view) = self.undo_view.as_mut() {
                    if !view.ops.is_empty() {
                        let len = view.ops.len();
                        view.selected = if delta > 0 {
                            (view.selected + 1) % len
                        } else {
                            (view.selected + len - 1) % len
                        };
                        view.preview = None;
                        view.warning = None;
                        self.dirty = true;
                    }
                }
            }
            UndoAction::TogglePreview(index) => {
                if let Some(view) = self.undo_view.as_mut() {
                    if view.preview.is_some() {
                        view.preview = None;
                    } else if let (Some(op), Some(journal)) =
                        (view.ops.get(index), crate::journal::get())
                    {
                        let width = self.size.0 as usize;
                        let verify = self.config.tools.journal.verify_external;
                        let mut lines: Vec<Line<'static>> = Vec::new();
                        // Task 029: the preview shows the drift warning too
                        // (it is the visibility floor) — restoring from it
                        // still takes two r presses.
                        if verify {
                            if let crate::journal::restore::Gate::Warn(drift) =
                                crate::journal::restore::gate(op, true)
                            {
                                lines.push(Line::styled(
                                    truncate_line(
                                        &crate::journal::restore::warning_line(op),
                                        width,
                                    ),
                                    style_for(TKind::Error).add_modifier(Modifier::BOLD),
                                ));
                                for detail in crate::journal::restore::drift_details(&drift) {
                                    lines.push(Line::styled(
                                        truncate_line(&detail, width),
                                        Style::default().add_modifier(Modifier::DIM),
                                    ));
                                }
                            }
                        }
                        let preview = crate::journal::restore::preview(op, journal.snapshots_dir());
                        lines.extend(preview_to_lines(&preview, width));
                        view.preview = Some(lines);
                    }
                    self.dirty = true;
                }
            }
            UndoAction::Restore(index) => {
                let Some(journal) = crate::journal::get() else {
                    self.undo_error(crate::i18n::t("app-journal-not-initialized"));
                    return;
                };
                let verify = self.config.tools.journal.verify_external;
                let width = self.size.0 as usize;
                let proceed = match self.undo_view.as_mut() {
                    Some(view) => undo_confirm_press(view, verify, journal.snapshots_dir(), width),
                    None => return,
                };
                if proceed {
                    self.undo_restore(index);
                } else {
                    self.dirty = true;
                }
            }
        }
    }

    /// Handle one key while the history picker is open (task 019): the
    /// picker owns the keyboard. Esc/q/Ctrl+R close (nothing is forwarded —
    /// the shell's line is untouched), Tab cycles the scope, ↑/↓/k/j move
    /// (wrapping), Backspace/chars edit the query, Enter inserts the
    /// selection **editable** (kill-line + the line's bytes), Alt+Enter
    /// inserts **and runs** (a trailing CR). Returns `true` when bytes were
    /// written to the PTY (informational; the echo is event-driven, task 063).
    pub(crate) fn handle_history_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        if self.history_view.is_none() {
            return false;
        }
        // Close: Esc, q, or Ctrl+R again.
        let close = key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::NONE
                && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')))
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R')));
        if close {
            self.history_view = None;
            self.dirty = true;
            return false;
        }
        // Insert: Enter = editable at the prompt, Alt+Enter = run it.
        if key.code == KeyCode::Enter {
            let run = key.modifiers.contains(KeyModifiers::ALT);
            let line = self
                .history_view
                .as_ref()
                .and_then(|view| view.entries.get(view.selected))
                .map(|entry| entry.line.clone());
            if let Some(line) = line {
                self.history_insert(&line, run);
                return true;
            }
            return false;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            // Every other control/alt key is swallowed (it must not reach
            // the shell while the picker is open).
            return false;
        }
        match key.code {
            KeyCode::Tab => {
                if let Some(view) = self.history_view.as_mut() {
                    view.scope = view.scope.next();
                }
                self.refilter_history();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(view) = self.history_view.as_mut() {
                    if !view.entries.is_empty() {
                        let len = view.entries.len();
                        view.selected = (view.selected + len - 1) % len;
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(view) = self.history_view.as_mut() {
                    if !view.entries.is_empty() {
                        view.selected = (view.selected + 1) % view.entries.len();
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(view) = self.history_view.as_mut() {
                    view.query.pop();
                }
                self.refilter_history();
            }
            KeyCode::Char(c) => {
                if let Some(view) = self.history_view.as_mut() {
                    view.query.push(c);
                }
                self.refilter_history();
            }
            _ => {}
        }
        false
    }

    /// Handle one key while the session picker is open (task 020): the
    /// picker owns the keyboard. Esc/q close, ↑/↓/k/j move (wrapping),
    /// Backspace/chars edit the query, Enter resumes the selection. Nothing
    /// is ever forwarded to the shell.
    pub(crate) fn handle_resume_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if self.resume_view.is_none() {
            return;
        }
        let close = key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::NONE
                && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')));
        if close {
            self.resume_view = None;
            self.dirty = true;
            return;
        }
        if key.code == KeyCode::Enter {
            let index = self
                .resume_view
                .as_ref()
                .and_then(|view| view.entries.get(view.selected))
                .copied();
            if let Some(index) = index {
                self.resume_selected(index);
            }
            return;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            // Every other control/alt key is swallowed (it must not reach
            // the shell while the picker is open).
            return;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(view) = self.resume_view.as_mut() {
                    if !view.entries.is_empty() {
                        let len = view.entries.len();
                        view.selected = (view.selected + len - 1) % len;
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(view) = self.resume_view.as_mut() {
                    if !view.entries.is_empty() {
                        view.selected = (view.selected + 1) % view.entries.len();
                        self.dirty = true;
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(view) = self.resume_view.as_mut() {
                    view.query.pop();
                }
                self.refilter_resume();
            }
            KeyCode::Char(c) => {
                if let Some(view) = self.resume_view.as_mut() {
                    view.query.push(c);
                }
                self.refilter_resume();
            }
            _ => {}
        }
    }

    /// The palette's keys: type to filter, ↑/↓ (or Tab) to move, Enter runs
    /// the selected command, Esc closes.
    pub(crate) fn handle_palette_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.palette = None;
                self.dirty = true;
            }
            KeyCode::Up => {
                if let Some(palette) = self.palette.as_mut() {
                    palette.move_by(-1);
                }
                self.dirty = true;
            }
            KeyCode::Down | KeyCode::Tab => {
                if let Some(palette) = self.palette.as_mut() {
                    palette.move_by(1);
                }
                self.dirty = true;
            }
            KeyCode::Enter => self.run_palette_selection(),
            KeyCode::Backspace => {
                if let Some(palette) = self.palette.as_mut() {
                    palette.backspace();
                }
                self.dirty = true;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let Some(palette) = self.palette.as_mut() {
                    palette.insert(c);
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// The reply overlay's keys (BR-017): Esc/q close, ↑/↓ (or k/j) scroll a
    /// line, PageUp/PageDown a page, Home/End jump to the ends. It owns the
    /// keyboard like the other pickers; nothing reaches the shell.
    pub(crate) fn handle_info_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.info_view = None;
                self.dirty = true;
            }
            KeyCode::Up | KeyCode::Char('k') => self.info_scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.info_scroll_by(1),
            KeyCode::PageUp => self.info_scroll_by(-10),
            KeyCode::PageDown => self.info_scroll_by(10),
            KeyCode::Home => {
                if let Some(view) = self.info_view.as_mut() {
                    view.scroll = 0;
                }
                self.dirty = true;
            }
            KeyCode::End => {
                if let Some(view) = self.info_view.as_mut() {
                    view.scroll = usize::MAX;
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// Scroll the reply overlay by `delta` lines (positive = down). The upper
    /// clamp is applied at compose time, where the wrapped line count is known.
    fn info_scroll_by(&mut self, delta: isize) {
        if let Some(view) = self.info_view.as_mut() {
            view.scroll = view.scroll.saturating_add_signed(delta);
        }
        self.dirty = true;
    }

    /// The keys of the compaction steering prompt (task 022): Enter
    /// submits (an empty steering text means the default summary), Esc
    /// cancels, the editor keys edit the line. Returns `true` when the key
    /// was consumed (the shell never sees it while the prompt is open).
    pub(crate) fn handle_compact_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        match key.code {
            KeyCode::Enter => {
                self.submit_compaction();
                true
            }
            KeyCode::Esc => {
                self.cancel_compaction();
                true
            }
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.compact_editor.home();
                true
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.compact_editor.end();
                true
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.compact_editor.insert(c);
                true
            }
            KeyCode::Backspace => {
                self.compact_editor.backspace();
                true
            }
            KeyCode::Delete => {
                self.compact_editor.delete();
                true
            }
            KeyCode::Left => {
                self.compact_editor.left();
                true
            }
            KeyCode::Right => {
                self.compact_editor.right();
                true
            }
            KeyCode::Home => {
                self.compact_editor.home();
                true
            }
            KeyCode::End => {
                self.compact_editor.end();
                true
            }
            _ => false,
        }
    }

    /// The keys of the compacted-context note (task 022): Tab toggles the
    /// full summary (the reasoning-collapse interaction), Esc/Enter
    /// dismiss the line. Other keys fall through to the normal routing —
    /// the note is display-only. Returns `true` when the key was consumed.
    pub(crate) fn handle_compact_note_key(&mut self, key: &KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        match key.code {
            KeyCode::Tab => {
                if let Some(note) = &mut self.compact_note {
                    note.expanded = !note.expanded;
                    self.dirty = true;
                }
                true
            }
            KeyCode::Esc | KeyCode::Enter => {
                self.compact_note = None;
                self.dirty = true;
                true
            }
            _ => false,
        }
    }

    /// Resolve the open `:go` confirmation with a key press (task 109,
    /// DC-096): `y` accepts, `n`/`N`/`Esc` cancels with a notice. Returns
    /// whether the key was the gate's — a `false` means the caller must let
    /// the key through, which is what lets a repeat `:go` confirm.
    pub(crate) fn handle_go_choice_key(&mut self, key: KeyEvent) -> bool {
        let Some(choice) = self.go_choice.clone() else {
            return false;
        };
        match go_choice_decision(&key) {
            Some(ChoiceDecision::Accept) => {
                self.enable_go();
                true
            }
            Some(ChoiceDecision::Decline) => {
                self.go_choice = None;
                self.notice = Some((
                    NoticeKind::Warn,
                    crate::i18n::t("app-auto-not-enabled").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
                true
            }
            // Not the gate's key: the prompt line stays up and the key goes
            // on to the normal dispatch (`:go` again, in particular).
            _ => {
                self.go_choice = Some(choice);
                false
            }
        }
    }

    /// Resolve the open quote choice with a key press (DC-020): `y` accepts —
    /// the typed line goes to the AI untouched (bash's readline is cleared,
    /// since the line is not a shell command anymore) and the turn starts
    /// with it; `n`/`N`/`Esc`/`Enter` decline — the intercepted Enter is
    /// handed to the shell (today's PS2 behavior); any other key is swallowed
    /// while the choice is open.
    pub(crate) fn handle_quote_choice_key(&mut self, key: KeyEvent) {
        let Some(choice) = self.quote_choice.take() else {
            return;
        };
        match quote_choice_decision(&key) {
            ChoiceDecision::Accept => {
                // The line never reached the shell: it is not "in flight"
                // anymore, so the pending bookkeeping is consumed.
                self.pending.take();
                // Erase the half-typed line from bash's readline: the text is
                // the AI's now, and the commit's newline must reach a clean
                // prompt (not PS2).
                let _ = self.pty.writer().write(KILL_LINE);
                self.watcher.rearm_at_prompt();
                self.dirty = true;
                self.start_turn(choice.line);
            }
            ChoiceDecision::Decline => {
                // The Enter was intercepted and never sent: hand it over,
                // landing in bash's PS2 continuation exactly as usual.
                let _ = self.pty.writer().write(&choice.release);
                // The line now reaches the shell: record it for the AI-mode
                // context injection (DC-021).
                self.push_shell_log(choice.line);
                // A declined ask is a command after all (task 093, DC-080).
                self.last_was_ai = false;
                self.dirty = true;
            }
            // Keep waiting: the choice stays open.
            ChoiceDecision::Keep => self.quote_choice = Some(choice),
        }
    }

    /// Resolve the open quit confirmation with a key press (task 084): `y`
    /// accepts — the app asks the event loop to tear down exactly like Ctrl+Q
    /// (`quit_requested`); `n`/`N`/`Esc`/`Enter` (and anything else that
    /// declines) cancels with a notice; any other key keeps it waiting.
    pub(crate) fn handle_exit_choice_key(&mut self, key: KeyEvent) {
        let Some(choice) = self.exit_choice.take() else {
            return;
        };
        match exit_choice_decision(&key) {
            ChoiceDecision::Accept => {
                // The gate is consumed (the `take` above) and the teardown
                // itself happens in the event loop, which owns the "leave the
                // loop" decision for every quit source.
                self.quit_requested = true;
                self.dirty = true;
            }
            ChoiceDecision::Decline => {
                self.notice = Some((
                    NoticeKind::Info,
                    crate::i18n::t("app-quit-cancelled").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
            }
            // Keep waiting: the confirmation stays open.
            ChoiceDecision::Keep => self.exit_choice = Some(choice),
        }
    }

    /// Mouse events on the topbar row: hover highlights a segment (the
    /// frame is marked dirty only when the hovered segment *changes*, so
    /// mouse-move events never force idle redraws), and a left click
    /// activates it. Wheel scrolling is handled by the caller; events on
    /// the terminal grid are no-ops. Returns `true` when the user asked to
    /// quit (Ctrl+Q in the settings panel opened from a click).
    pub(crate) fn handle_topbar_mouse(&mut self, mouse: &MouseEvent) -> bool {
        if self.exit_choice.is_some()
            || self.go_choice.is_some()
            || self.quote_choice.is_some()
            || self.undo_view.is_some()
            || self.resume_view.is_some()
        {
            // A choice (DC-020, task 084), the undo list (DC-024), or the
            // session picker (task 020) owns the keyboard; ignore the pointer.
            return false;
        }
        let action = if mouse.row == 0 {
            let state = self.topbar_state();
            let width = self.terminal.size().map(|s| s.width).unwrap_or(0);
            let segs = hud::segments(width as usize, &state);
            hud::hit(&segs, mouse.column)
        } else {
            None
        };
        match mouse.kind {
            MouseEventKind::Moved => {
                if action != self.hovered {
                    self.hovered = action;
                    self.dirty = true;
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(action) = action {
                    if let Ok(TopbarOutcome::Quit) = self.activate_topbar_action(action) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    }

    /// Begin, extend or finish a grid text selection (task 088, DC-075).
    ///
    /// The selection itself lives in the alacritty `Term`, so the same state
    /// machine that owns the grid also rotates and clears it (new output drops
    /// it, exactly like a real terminal) — and the highlight and the copied
    /// text can never disagree. A release copies only after a real drag, so a
    /// stray click never clobbers the clipboard.
    pub(crate) fn handle_selection_mouse(&mut self, mouse: &MouseEvent, area: Rect) {
        let Some((line, column)) = grid_point(area, mouse) else {
            // Outside the pane: a press clears an old selection (like every
            // terminal), a release just ends the drag — the selection itself
            // stays, so the pointer may come back and keep extending it.
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    if self.state.has_selection() {
                        self.state.clear_selection();
                        self.dirty = true;
                    }
                }
                MouseEventKind::Up(MouseButton::Left) => self.selection_dragging = false,
                _ => {}
            }
            return;
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.state.start_selection(line, column);
                // One selection at a time (task 090): the panel's goes away.
                self.panel_selection = None;
                self.selection_dragging = true;
                self.selection_moved = false;
                self.dirty = true;
            }
            MouseEventKind::Drag(MouseButton::Left) if self.selection_dragging => {
                self.state.extend_selection(line, column);
                self.selection_moved = true;
                self.dirty = true;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let dragged = self.selection_dragging && self.selection_moved;
                self.selection_dragging = false;
                if dragged {
                    self.copy_selection();
                }
            }
            _ => {}
        }
    }

    /// Begin, extend or finish a transcript selection inside the panel (task
    /// 090, DC-077). A release copies only after a real drag, so a click that
    /// merely focuses the panel never clobbers the clipboard.
    pub(crate) fn handle_panel_selection_mouse(&mut self, mouse: &MouseEvent, area: Rect) {
        // The frame's two border rows and the header row are not body.
        let body_height = usize::from(area.height.saturating_sub(3));
        let lines_len = self.panel_lines().len();
        let window = panel_body_window(
            lines_len,
            body_height,
            self.panel_scroll,
            self.panel_scroll_base,
        );
        let Some((line, column)) = panel_body_point(area, mouse, window) else {
            if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left)) {
                self.selection_dragging = false;
            }
            return;
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.panel_selection = Some(LineSelection::new(line, column));
                self.selection_dragging = true;
                self.selection_moved = false;
                // One selection at a time: the grid's goes away, so `:copy`
                // never has to guess which transcript is meant.
                self.state.clear_selection();
                self.dirty = true;
            }
            MouseEventKind::Drag(MouseButton::Left) if self.selection_dragging => {
                if let Some(selection) = self.panel_selection.as_mut() {
                    selection.drag_to(line, column);
                }
                self.selection_moved = true;
                self.dirty = true;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let dragged = self.selection_dragging && self.selection_moved;
                self.selection_dragging = false;
                if dragged {
                    self.copy_selection();
                }
            }
            _ => {}
        }
    }

    /// An ↑/↓ key at the shell prompt: walk Basher's own recall list (BR-016).
    /// Returns `true` when the key was consumed (the shell never sees it).
    /// Every other key ends a browse, exactly as readline resets its position on
    /// an edit; ↑/↓ over the lane or a running turn are left alone.
    pub(crate) fn recall_key(&mut self, key: &KeyEvent) -> bool {
        let dir = match (key.modifiers.is_empty(), key.code) {
            (true, KeyCode::Up) => Some(RecallDir::Back),
            (true, KeyCode::Down) => Some(RecallDir::Forward),
            _ => None,
        };
        let Some(dir) = dir else {
            self.recall_cursor = None;
            return false;
        };
        // The lane and a running turn own their own lines (handled earlier): a
        // shell recall must not be typed into a surface that is not the shell's.
        if self.lane_active() || self.turn.is_some() {
            return false;
        }
        self.ensure_recall_loaded();
        if self.recall.is_empty() {
            return false;
        }
        if self.recall_cursor.is_none() && dir == RecallDir::Forward {
            // ↓ with nothing being browsed is the shell's own (a no-op there).
            return false;
        }
        if self.recall_cursor.is_none() {
            self.recall_stash = self.watcher.line().to_owned();
        }
        let (cursor, entry) =
            recall_step(&self.recall, self.recall_cursor, &self.recall_stash, dir);
        self.recall_cursor = cursor;
        if let Some(text) = entry {
            // Kill whatever the shell line holds, type the recalled line, and
            // sync the mirror so the next Enter mirrors it exactly.
            let mut bytes = Vec::with_capacity(1 + text.len());
            bytes.extend_from_slice(KILL_LINE);
            bytes.extend_from_slice(text.as_bytes());
            let _ = self.pty.writer().write(&bytes);
            self.watcher.sync(&text);
            self.ghost.abort();
            self.ghost_input_at = None;
            self.ghost_pending_at = None;
            self.ghost_remembered = false;
            self.ghost_stale = false;
            self.dirty = true;
        }
        true
    }

    /// Whether the human lane owns this key at the *shell prompt* (task 110,
    /// DC-095): the lane is active, no panel or full-screen app owns the
    /// screen, AI mode is off (its own editor owns the prompt row), and the
    /// key is one of the lane's — Enter, Esc, or an editing key. `:` is lane
    /// text too (task 112): the submit path runs the built-in, so
    /// `:settings` and the command list stay reachable while a queue waits,
    /// and a line is never split between bash and the lane.
    #[must_use]
    pub(crate) fn prompt_lane_owns(&self, key: &KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press
            || self.panel_open
            || self.app_owns_screen
            || self.ai_mode
            || !self.lane_active()
        {
            return false;
        }
        if matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            return true;
        }
        is_lane_edit_key(key)
    }

    /// The lane's keys at the shell prompt (task 110, DC-095). `Esc` is the
    /// documented drop: it clears the line being typed first, then the queue
    /// — most-local first, one step per press.
    pub(crate) fn handle_prompt_lane_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.submit_lane_line(),
            KeyCode::Esc => self.lane_escape(),
            _ => self.edit_lane(key),
        }
    }

    /// `Esc` on an active lane at the prompt (task 110, DC-095): clear the
    /// line being typed, or — when it is already empty — drop the queue. The
    /// queue is only ever dropped explicitly, and the offer line names this
    /// key.
    fn lane_escape(&mut self) {
        if !self.human.editor.is_empty() {
            self.human.editor.clear();
            self.dirty = true;
            return;
        }
        let dropped = self.human.queue.len();
        if dropped > 0 {
            self.human.queue.clear();
            crate::trace::log(format!("human lane: dropped {dropped} queued prompt(s)"));
            self.notice = Some((
                NoticeKind::Info,
                crate::i18n::ta(
                    "app-dropped-dropped-queued-prompt-s",
                    &[("dropped", format!("{dropped}"))],
                ),
                Instant::now(),
            ));
            self.dirty = true;
        }
    }

    /// The ghost-text key action (task 018), if the key is consumed by the
    /// ghost: `Esc` dismisses a ready or pending suggestion (the key is
    /// swallowed, nothing reaches the shell), and `→` at end-of-line accepts a
    /// ready one (the mirror is armed — no cursor movement since the last
    /// Enter, so the cursor is at the end of the line). `Tab` is deliberately
    /// **not** an accept key (task 159, DC-112): it is the shell's own
    /// completion and always reaches the shell. Returns `None` for every other
    /// key, which falls through to the normal routing (where it dismisses the
    /// suggestion via [`App::ghost_input_changed`]).
    pub(crate) fn ghost_key_action(&mut self, key: &KeyEvent) -> Option<GhostKeyAction> {
        if key.kind != KeyEventKind::Press
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }
        // `ui.ghost` off (task 018): no suggestion is ever requested or
        // painted, so nothing here is live — the key belongs to the shell
        // (and `Tab` stays the shell's completion).
        if !self.config.ui.ghost {
            return None;
        }
        match key.code {
            KeyCode::Esc if self.ghost.is_ready() || self.ghost.is_pending() => {
                self.ghost.dismiss();
                self.ghost_remembered = false;
                self.ghost_stale = false;
                self.dirty = true;
                Some(GhostKeyAction::Dismiss)
            }
            KeyCode::Right
                if ghost_accept_key(
                    key,
                    self.ghost.is_ready(),
                    self.watcher.armed(),
                    self.watcher.cursor_at_end(),
                ) =>
            {
                let typed = self.watcher.line().to_owned();
                let (new_line, bytes) = self.ghost.take_accept(&typed)?;
                // The acceptance writes real bytes the key mirror did not
                // produce: re-sync the mirror to the accepted line.
                self.watcher.sync(&new_line);
                // NL→command memory (task 023): an accepted suggestion is
                // remembered in the same synchronous window as the
                // acceptance bytes (the file write rides a background
                // thread; an identical pair only refreshes last_used, so a
                // remembered pair re-accepted is never stored twice).
                self.memory.remember(&typed, &new_line, self.pty.cwd());
                self.ghost_remembered = false;
                self.ghost_stale = false;
                self.ghost_input_at = Some(Instant::now());
                self.dirty = true;
                Some(GhostKeyAction::Accept(bytes))
            }
            _ => None,
        }
    }
}
