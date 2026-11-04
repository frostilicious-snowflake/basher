//! The application orchestrator: owns the terminal, PTY, HUD, and the AI
//! agent session (DC-016/DC-017) and runs the event-driven main loop.
//!
//! The loop is intentionally low-CPU: it polls crossterm with a short
//! timeout, drains PTY output into the alacritty state machine (the AI seam
//! sees every chunk first), drains the agent turn's events, forwards input
//! to the PTY, and only redraws when something is dirty or the 1s HUD tick
//! has elapsed.
//!
//! While an agent turn is running, the panel owns the screen and the
//! keyboard: typed keys never reach the PTY, and the panel renders instead
//! of the terminal grid.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::CursorShape;
use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Terminal;

use crate::agent::{
    prompt::system_prompt, subagent::LoopRunner, Agent, AgentConfig, AgentDeps, AgentEvent,
    AgentThread, ApprovalDecision, ApprovalPolicy, ChannelGate, ConversationState, FinishReason,
    LlmTransport,
};
use crate::ai::seam::CommandNotFoundDetector;
use crate::ai::session::{input_for_seam, AiAvailability, AiSession, PendingLine, TurnOutcome};
use crate::config::Config;
use crate::error::AppError;
use crate::hud;
use crate::input::{self, builtins, InputAction};
use crate::llm::LlmClient;
use crate::sidecar::{Sidecar, SidecarInfo};
use crate::terminal::pty::Pty;
use crate::terminal::render;
use crate::terminal::state::{pty_size, TerminalState};
use crate::theme;
use crate::tools::build_default_registry;
use crate::tools::subagent::SpawnSubagentTool;
use crate::wizard::{self, WizardOutcome};

/// Crossterm poll timeout — approx. a 60fps cadence, but we never spin when idle.
const POLL_TIMEOUT: Duration = Duration::from_millis(16);
/// HUD refresh cadence.
const HUD_TICK: Duration = Duration::from_millis(1000);
/// How long a one-line notice (e.g. an unknown `:`-command) stays visible.
const NOTICE_DURATION: Duration = Duration::from_millis(1500);
/// The readline kill-line byte (Ctrl+U): erases the half-typed built-in
/// command from the shell's line editor after Basher swallows the Enter.
const KILL_LINE: &[u8] = &[0x15];
/// How long [`App::end_turn`] waits for the agent thread to send back the
/// conversation state (the thread sends it right after the `Finished` event).
const TURN_OUTCOME_TIMEOUT: Duration = Duration::from_secs(1);
/// The panel trace keeps at most this many blocks (the oldest is dropped).
const MAX_BLOCKS: usize = 200;
/// How many wrapped answer lines the AI panel shows.
const VISIBLE_ANSWER_LINES: usize = 15;
/// How many reasoning lines the expanded panel shows (per thinking block).
const REASONING_VISIBLE_LINES: usize = 4;
/// How many output lines the expanded panel shows for the most recent tool
/// block.
const OUTPUT_TAIL_LINES: usize = 6;

/// Consume every crossterm event still queued (non-blocking).
///
/// Keystrokes typed while Basher owned the screen — during the splash, the
/// "shell exited" box, or between frames — sit in the kernel's tty input
/// queue. If they are not consumed before the terminal is restored, the
/// parent shell executes them as type-ahead ("doom"). Must always be paired
/// with [`flush_stdin`] before restoring the terminal.
fn drain_pending_events() {
    while event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            break;
        }
    }
}

/// Discard unread terminal input: drain crossterm events, then flush the
/// kernel tty queue (input that arrived but was not translated into events).
fn flush_stdin() {
    drain_pending_events();
    #[cfg(unix)]
    unsafe {
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
}

/// One block of the structured trace the AI panel renders (phase H).
///
/// The blocks are kept in event order (chronological, newest last). The
/// visible answer text is *not* a block: it is kept separately on
/// [`ActiveTurn::answer`] and is always visible, collapsed or expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PanelBlock {
    /// A "thinking…" block: the accumulated reasoning text.
    Reasoning(String),
    /// One tool step.
    Tool {
        call_id: String,
        display: String,
        /// `None` while the tool is running; `Some` once it finished.
        ok: Option<bool>,
        /// `None` while the tool is running.
        duration_ms: Option<u64>,
        /// The last few output lines, set when the tool finishes.
        output_tail: Option<String>,
    },
    /// An inline loop notice, e.g. `(compressing: …)` — kept in
    /// chronological order with the other blocks.
    Notice(String),
}

/// Drop the oldest blocks so the trace holds at most [`MAX_BLOCKS`] of
/// them.
fn trim_blocks(blocks: &mut Vec<PanelBlock>) {
    while blocks.len() > MAX_BLOCKS {
        blocks.remove(0);
    }
}

/// The pure core of the panel trace: apply one agent event to the block
/// list and the answer text.
///
/// Reasoning deltas merge into a trailing reasoning block (a new one
/// starts when the last block is not a reasoning block); a tool start
/// pushes a tool block; a tool finish completes it (status + duration +
/// output tail); notices become inline notice blocks; content deltas
/// extend the answer. Approval and `Finished` events do not touch the
/// trace. The list is capped at [`MAX_BLOCKS`] (the oldest block is
/// dropped).
fn apply_event_to_blocks(blocks: &mut Vec<PanelBlock>, answer: &mut String, event: AgentEvent) {
    match event {
        AgentEvent::ReasoningDelta(text) => match blocks.last_mut() {
            Some(PanelBlock::Reasoning(existing)) => existing.push_str(&text),
            _ => blocks.push(PanelBlock::Reasoning(text)),
        },
        AgentEvent::ContentDelta(text) => {
            answer.push_str(&text);
        }
        AgentEvent::ToolStarted {
            call_id, display, ..
        } => {
            blocks.push(PanelBlock::Tool {
                call_id,
                display,
                ok: None,
                duration_ms: None,
                output_tail: None,
            });
            trim_blocks(blocks);
        }
        AgentEvent::ToolFinished {
            call_id,
            ok,
            output,
            duration_ms,
            ..
        } => {
            // The most recent tool block with this call id (tool ids are
            // run-unique, so the first match would do too).
            if let Some(pos) = blocks
                .iter()
                .rposition(|b| matches!(b, PanelBlock::Tool { call_id: id, .. } if *id == call_id))
            {
                if let PanelBlock::Tool {
                    ok: out_ok,
                    duration_ms: out_duration,
                    output_tail,
                    ..
                } = &mut blocks[pos]
                {
                    *out_ok = Some(ok);
                    *out_duration = Some(duration_ms);
                    *output_tail = Some(output_tail_lines(&output, OUTPUT_TAIL_LINES));
                }
            }
        }
        AgentEvent::Notice(text) => {
            blocks.push(PanelBlock::Notice(text));
            trim_blocks(blocks);
        }
        AgentEvent::ApprovalRequested { .. } | AgentEvent::Finished { .. } => {}
    }
}

/// The last `max` lines of `output` (line order preserved; empty input is
/// the empty string).
fn output_tail_lines(output: &str, max: usize) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let tail: Vec<&str> = lines.iter().rev().take(max).copied().collect();
    tail.iter().rev().copied().collect::<Vec<_>>().join("\n")
}

/// `42` → `42ms`, `400` → `0.4s`, `1500` → `1.5s`. Milliseconds below 100
/// (where a second reading would be `0.0s`), seconds with one decimal
/// from 100 ms up.
fn format_duration(ms: u64) -> String {
    if ms < 100 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// The collapsed one-line summary of the trace: `▸ trace (N steps)` for
/// `N > 0` tool steps, plain `▸ trace` when there are none.
fn collapsed_trace_line(steps: usize) -> String {
    if steps > 0 {
        format!("▸ trace ({steps} steps)")
    } else {
        "▸ trace".to_owned()
    }
}

/// Render one panel block into lines (the expanded panel).
///
/// DEVIATION (documented): the card asks for *individually* collapsible
/// blocks; the pragmatic version is a single panel-level toggle (Tab —
/// collapsed vs expanded). In the expanded view: a thinking block shows
/// its last [`REASONING_VISIBLE_LINES`] lines, every tool block shows
/// display + duration + status, and only the most recent tool block
/// additionally shows its output tail ([`OUTPUT_TAIL_LINES`] lines).
fn render_block(block: &PanelBlock, show_output: bool) -> Vec<Line<'static>> {
    match block {
        PanelBlock::Reasoning(text) => {
            let mut out = vec![Line::styled(
                "  thinking…",
                Style::default()
                    .fg(theme::ANSI[8])
                    .add_modifier(Modifier::ITALIC)
                    .bg(theme::BG),
            )];
            let tail: Vec<&str> = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .rev()
                .take(REASONING_VISIBLE_LINES)
                .collect();
            for line in tail.iter().rev() {
                out.push(Line::styled(
                    format!("  {line}"),
                    Style::default()
                        .fg(theme::ANSI[8])
                        .add_modifier(Modifier::ITALIC)
                        .bg(theme::BG),
                ));
            }
            out
        }
        PanelBlock::Tool {
            display,
            ok,
            duration_ms,
            output_tail,
            ..
        } => {
            let (mark, color) = match ok {
                Some(true) => ("✓", theme::ANSI[2]),
                Some(false) => ("✗", theme::ANSI[1]),
                None => ("…", theme::ANSI[8]),
            };
            let mut text = format!("  {mark} {display}");
            if let Some(ms) = duration_ms {
                text.push_str(&format!(" ({})", format_duration(*ms)));
            }
            let mut out = vec![Line::styled(text, Style::default().fg(color).bg(theme::BG))];
            if show_output {
                if let Some(tail) = output_tail {
                    for line in tail.lines() {
                        out.push(Line::styled(
                            format!("    {line}"),
                            Style::default().fg(theme::ANSI[8]).bg(theme::BG),
                        ));
                    }
                }
            }
            out
        }
        PanelBlock::Notice(text) => vec![Line::styled(
            format!("· {text}"),
            Style::default().fg(theme::ANSI[8]).bg(theme::BG),
        )],
    }
}

/// A running agent turn: the thread, its stop flag, and everything the
/// panel renders from the events received so far.
struct ActiveTurn {
    /// The background thread running [`Agent::run`].
    thread: AgentThread,
    /// The stop flag the UI sets on Esc (the loop checks it between rounds
    /// and before each tool).
    stop: Arc<AtomicBool>,
    /// The conversation state (and sidecar info) come back on this channel
    /// when the turn ends.
    state_rx: Receiver<TurnOutcome>,
    /// Accumulated visible answer text (ContentDeltas) — always visible,
    /// collapsed or expanded.
    answer: String,
    /// The structured trace (phase H), built in event order by
    /// [`apply_event_to_blocks`], capped at [`MAX_BLOCKS`].
    blocks: Vec<PanelBlock>,
    /// The panel's collapsed/expanded mode (Tab toggles it).
    expanded: bool,
    /// An unanswered approval prompt: (id, command).
    approval_pending: Option<(u64, String)>,
    /// The terminal reason, once the `Finished` event arrives.
    reason: Option<FinishReason>,
    /// The conversation's read-only mode and policy at turn start (stored
    /// back into the sticky session when the turn ends).
    read_only: bool,
    policy: ApprovalPolicy,
    /// When the conversation started (UTC, RFC 3339) — stored back into
    /// the sticky session and persisted with it.
    started_at: String,
    /// When the turn started (for the elapsed-seconds badge).
    started: Instant,
}

/// The running application state.
struct App {
    terminal: Terminal<CrosstermBackend<std::io::Stdout>>,
    pty: Pty,
    state: TerminalState,
    seam: CommandNotFoundDetector,
    /// The startup config, kept for the `:settings` prefill fallback and for
    /// starting agent turns.
    config: Config,
    /// Mirrors the shell's current line to intercept built-in `:`-commands.
    watcher: builtins::LineWatcher,
    /// A short-lived one-line notice (text + when it was set).
    notice: Option<(String, Instant)>,
    dirty: bool,
    last_hud: Instant,
    /// The sticky AI conversation (DC-016); `None` = none active. It is
    /// moved into the agent thread for the duration of a turn and moved
    /// back when the turn ends.
    ai: Option<AiSession>,
    /// The context ring's `(used, total)` token counts: the last assembled
    /// view against the conversation's context size. `None` when there is
    /// no conversation or no context size is configured (the ring is
    /// hidden). Kept in sync when a turn starts and ends — while a turn
    /// runs the state lives on the agent thread, so the ring shows the
    /// last known usage.
    context_usage: Option<(usize, usize)>,
    /// A running agent turn; `None` = the shell view.
    turn: Option<ActiveTurn>,
    /// The last line submitted to the shell (sticky-conversation
    /// bookkeeping, DC-016).
    pending: PendingLine,
    /// The sidecar manager (lazily created before the first turn).
    sidecar: Option<Sidecar>,
    /// Info about the running sidecar instance (set by the first turn).
    sidecar_info: Option<SidecarInfo>,
    /// The UI side of the approval channel of the running turn; `None` when
    /// no turn is active (dropping it makes the gates default to Deny).
    gate_sender: Option<Sender<ApprovalDecision>>,
    /// Read-only mode (DC-017), toggled with `:ro`.
    read_only: bool,
}

/// Run the Basher terminal application until the user quits.
///
/// `typeahead` carries key bytes collected by the splash (keys typed while
/// the splash was up); they are forwarded into the PTY shell on start.
/// `config` is the loaded config, used as the `:settings` prefill fallback
/// and for the AI agent turns.
pub fn run(typeahead: &[u8], config: &Config) -> Result<(), AppError> {
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Show).map_err(AppError::Io)?;

    let result = run_inner(typeahead, config);

    // Always restore the terminal, even on error, and never leak queued
    // keystrokes into the parent shell as type-ahead: anything typed while
    // Basher owned the screen (splash, "shell exited" box, quit keypress) is
    // discarded here, not replayed into the user's real shell. Colors are
    // also reset explicitly: Basher's dark SGR state must not become the
    // parent shell's "default" (dark-on-dark typed text).
    flush_stdin();
    let _ = execute!(
        stdout,
        Show,
        ResetColor,
        SetAttribute(Attribute::Reset),
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();

    result
}

/// The core loop (separated so the cleanup in [`run`] always runs).
fn run_inner(typeahead: &[u8], config: &Config) -> Result<(), AppError> {
    let backend = CrosstermBackend::new(std::io::stdout());
    let terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;

    // Size the terminal grid to the area below the 1-row HUD.
    let size = terminal.size().map_err(AppError::Io)?;
    let (cols, rows) = terminal_area(size.width, size.height);

    let pty = Pty::spawn(rows, cols)?;
    let writer = pty.writer();
    let state = TerminalState::new(rows as usize, cols as usize);
    let seam = CommandNotFoundDetector::new();

    // Forward keys typed during the splash to the shell, as a real terminal
    // would keep type-ahead alive.
    if !typeahead.is_empty() {
        writer.write(typeahead)?;
    }

    let mut app = App {
        terminal,
        pty,
        state,
        seam,
        config: config.clone(),
        watcher: builtins::LineWatcher::new(),
        notice: None,
        dirty: true,
        last_hud: Instant::now(),
        ai: None,
        context_usage: None,
        turn: None,
        pending: PendingLine::new(),
        sidecar: None,
        sidecar_info: None,
        gate_sender: None,
        read_only: false,
    };
    loop {
        // Drain all pending PTY output into the state machine and the AI
        // seam. Order matters (DC-012/DC-013): the seam sees the chunk
        // before the state machine does.
        while let Ok(chunk) = app.pty.receiver.try_recv() {
            if let Some(command) = app.seam.feed(&chunk) {
                app.on_command_not_found(&command);
            }
            app.state.feed(&chunk);
            app.dirty = true;
        }

        // Drain the agent turn's events (non-blocking).
        if app.turn.is_some() {
            app.drain_turn_events();
        }

        // Refresh the HUD once per second.
        if app.last_hud.elapsed() >= HUD_TICK {
            app.last_hud = Instant::now();
            app.dirty = true;
        }

        // A one-line notice stays up for a short while: keep redrawing while
        // it is visible so it disappears on time, and clear it when expired.
        match &app.notice {
            Some((_, set_at)) if set_at.elapsed() < NOTICE_DURATION => {
                app.dirty = true;
            }
            Some(_) => app.notice = None,
            None => {}
        }

        // Block briefly for an input/resize event.
        let event = if event::poll(POLL_TIMEOUT).map_err(AppError::Io)? {
            Some(event::read().map_err(AppError::Io)?)
        } else {
            None
        };

        if let Some(evt) = event {
            match evt {
                Event::Resize(w, h) => {
                    app.terminal
                        .resize(ratatui::layout::Rect::new(0, 0, w, h))
                        .map_err(AppError::Io)?;
                    let (cols, rows) = terminal_area(w, h);
                    app.state.resize(rows as usize, cols as usize);
                    let (pr, pc) = pty_size(rows as usize, cols as usize);
                    app.pty.resize(pr, pc)?;
                    app.dirty = true;
                }
                Event::Key(key) => {
                    // During a turn the panel owns the keyboard: no key
                    // reaches the PTY (the shell would execute it behind
                    // the panel).
                    if app.turn.is_some() {
                        app.handle_turn_key(key);
                    } else if let Some(builtin) = app.watcher.observe(&key) {
                        // Built-in `:`-commands (DC-011): swallow the Enter
                        // (it must not reach the shell) and erase the
                        // half-typed command with readline's kill-line.
                        writer.write(KILL_LINE)?;
                        match builtin {
                            builtins::Builtin::Settings => {
                                // Re-open the wizard on the app's own
                                // terminal (no terminal setup/teardown):
                                // prefill from a fresh config load, falling
                                // back to the startup config on error.
                                let prefill = match Config::load() {
                                    Ok(loaded) => loaded,
                                    Err(err) => {
                                        eprintln!(
                                            "warning: could not reload config for the settings wizard: {err}"
                                        );
                                        app.config.clone()
                                    }
                                };
                                match wizard::run_modal(&mut app.terminal, &prefill, false) {
                                    Ok(WizardOutcome::Saved(saved)) => {
                                        if let Err(err) = saved.save() {
                                            eprintln!(
                                                "warning: failed to save config after the settings wizard: {err}"
                                            );
                                        }
                                    }
                                    Ok(WizardOutcome::Aborted) => {}
                                    Err(err) => {
                                        eprintln!("warning: settings wizard failed: {err}");
                                    }
                                }
                                app.dirty = true;
                            }
                            builtins::Builtin::ReadOnly => {
                                // Read-only mode (DC-017): applies to new
                                // turns and the current conversation's next
                                // turn; a turn already running keeps the
                                // mode it started with.
                                app.read_only = !app.read_only;
                                if let Some(session) = &mut app.ai {
                                    session.read_only = app.read_only;
                                }
                                app.notice = Some((
                                    format!(
                                        "read-only mode {}",
                                        if app.read_only { "on" } else { "off" }
                                    ),
                                    Instant::now(),
                                ));
                                app.dirty = true;
                            }
                            builtins::Builtin::Unknown(name) => {
                                app.notice = Some((
                                    format!(
                                        "unknown built-in command '{name}' — try :settings, :ro"
                                    ),
                                    Instant::now(),
                                ));
                                app.dirty = true;
                            }
                        }
                    } else {
                        // A completed line (Enter on a non-empty, non-
                        // builtin line): sticky-conversation bookkeeping
                        // (DC-016). A real command the shell accepts
                        // expires the previous pending line and ends the AI
                        // conversation.
                        if let Some(line) = app.watcher.take_submitted_line() {
                            let expired = app.pending.submit(&line);
                            if expired && app.ai.is_some() {
                                app.ai = None;
                                app.context_usage = None;
                            }
                        }
                        match input::from_key(key) {
                            InputAction::Quit => {
                                app.cleanup();
                                return Ok(());
                            }
                            InputAction::Raw(bytes) => {
                                writer.write(&bytes)?;
                            }
                            InputAction::ScrollUp(n) => app.scroll_up(n),
                            InputAction::ScrollDown(n) => app.scroll_down(n),
                            InputAction::None => {}
                        }
                    }
                }
                Event::Paste(text) => {
                    if app.turn.is_none() {
                        if let InputAction::Raw(bytes) = input::from_paste(&text) {
                            writer.write(&bytes)?;
                        }
                    }
                }
                Event::Mouse(mouse) if app.turn.is_none() => match input::from_mouse(mouse) {
                    InputAction::ScrollUp(n) => app.scroll_up(n),
                    InputAction::ScrollDown(n) => app.scroll_down(n),
                    _ => {}
                },
                _ => {}
            }
        }

        if app.dirty {
            app.draw()?;
            app.dirty = false;
        }

        // If the shell exited, show a message and quit on the next key.
        if app.shell_exited() {
            app.show_shell_exited()?;
            break;
        }
    }

    app.cleanup();
    Ok(())
}

/// Compute the terminal-grid area from the full terminal size (minus the HUD row).
#[must_use]
fn terminal_area(width: u16, height: u16) -> (u16, u16) {
    (width, height.saturating_sub(1))
}

/// Apply one agent event to the running turn; returns `true` when the panel
/// should be redrawn. The trace/answer updates go through the pure
/// [`apply_event_to_blocks`]; only the approval prompt and the terminal
/// reason live on the turn itself.
fn apply_turn_event(turn: &mut ActiveTurn, event: AgentEvent) -> bool {
    let redraw = !matches!(event, AgentEvent::Finished { .. });
    match &event {
        AgentEvent::ApprovalRequested { id, command } => {
            turn.approval_pending = Some((*id, command.clone()));
        }
        AgentEvent::Finished { reason } => {
            turn.reason = Some(reason.clone());
        }
        _ => {}
    }
    apply_event_to_blocks(&mut turn.blocks, &mut turn.answer, event);
    redraw
}

/// Word-wrap `text` into lines of at most `width` characters (newlines are
/// preserved; a word longer than `width` is hard-broken). Used by the AI
/// panel for the answer tail.
#[must_use]
fn wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut current = String::new();
        for word in raw.split_inclusive(' ') {
            // Hard-break a word longer than the width (flushing the current
            // line first, so no line ever exceeds `width` characters).
            let mut rest = word;
            while rest.chars().count() > width {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                let cut_len = rest.chars().take(width).map(char::len_utf8).sum();
                let cut = rest.get(..cut_len).unwrap_or("");
                lines.push(cut.to_owned());
                rest = &rest[cut_len..];
            }
            if !current.is_empty() && current.chars().count() + rest.chars().count() > width {
                lines.push(std::mem::take(&mut current));
            }
            current.push_str(rest);
        }
        lines.push(current);
    }
    lines
}

impl App {
    /// Scroll the visible region up (towards older output).
    fn scroll_up(&mut self, lines: usize) {
        self.state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(lines as i32));
        self.dirty = true;
    }

    /// Scroll the visible region down (towards the live prompt).
    fn scroll_down(&mut self, lines: usize) {
        self.state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(-(lines as i32)));
        self.dirty = true;
    }

    /// Whether the shell has exited (the PTY reader reached EOF).
    ///
    /// Delegates to [`Pty::exited`], which uses a dedicated one-shot signal
    /// channel. This must never touch the output channel: receiving from it
    /// consumes the chunk, and a liveness probe here used to eat the first
    /// chunk of every output burst (the "missing prompt / missing MOTD" bug).
    fn shell_exited(&self) -> bool {
        self.pty.exited()
    }

    /// The shell reported `command not found` for `command` (DC-016): start
    /// an AI turn, reusing the sticky conversation when one is active.
    fn on_command_not_found(&mut self, command: &str) {
        if !AiAvailability::from_config(&self.config).is_enabled() || self.turn.is_some() {
            return;
        }
        // The AI input is the full pending line when this 127 is for it
        // (arguments survive), else the bare detected command name. The
        // matched pending line is consumed.
        let input = input_for_seam(&self.pending.peek().map(str::to_owned), command);
        self.pending.matched(command);
        self.start_turn(input);
    }

    /// The context ring's `(used, total)` for the current sticky
    /// conversation: the last assembled view's token count against the
    /// conversation's context size. `None` when there is no conversation
    /// or no context size is configured.
    fn context_usage_of(&self) -> Option<(usize, usize)> {
        let session = self.ai.as_ref()?;
        let total = session.state.context_size as usize;
        (total > 0).then_some((session.state.last_view_tokens, total))
    }

    /// Start an agent turn for `input`, moving the sticky conversation into
    /// the agent thread (it is sent back through the outcome channel when
    /// the turn ends). The sidecar is ensured on the agent thread so a
    /// first-time download never freezes the UI.
    fn start_turn(&mut self, input: String) {
        if self.turn.is_some() {
            return;
        }
        if self.ai.is_none() {
            let now = chrono::Utc::now();
            let session_id = format!("conv-{}", now.timestamp_millis());
            let prompt = system_prompt(&self.config);
            // The context size is captured at creation (it travels with the
            // state across turns); 0 = unset → no compression, no ring.
            let state = ConversationState::new(session_id, prompt)
                .with_context_size(self.config.llm.context_size);
            self.ai = Some(AiSession {
                state,
                read_only: self.read_only,
                policy: ApprovalPolicy::default(),
                started_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            });
        }
        // The ring keeps showing the conversation's last known usage while
        // the turn runs (the state itself lives on the agent thread).
        self.context_usage = self.context_usage_of();
        let Some(session) = self.ai.take() else {
            return;
        };
        if self.sidecar.is_none() {
            self.sidecar = Sidecar::new();
        }
        let sidecar = self.sidecar.clone();
        let config = self.config.clone();
        let read_only = session.read_only;
        let policy = session.policy;
        let started_at = session.started_at;

        // The approval channel: the sender stays with the UI (it sends the
        // user's decision), the receiver goes into the gates on the agent
        // thread. When the sender is dropped (turn end / quit) the gates
        // default to Deny.
        let (gate_sender, gate_receiver) = channel();
        let shared_receiver = Arc::new(std::sync::Mutex::new(gate_receiver));
        // The conversation state (and the sidecar info) come back on this
        // channel when the turn ends.
        let (outcome_sender, outcome_receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();

        let thread = AgentThread::spawn(move |tx| {
            // The agent thread never touches the terminal/stdout: every
            // byte of UI output is an event.
            let notify = |event: AgentEvent| {
                let _ = tx.send(event);
            };
            // The conversation state is always sent back (even on the early
            // error paths below) so a failed turn never loses the context.
            let mut state = session.state;
            notify(AgentEvent::notice("starting the terminal service…"));

            // The sidecar is only needed when the Open Terminal tools are
            // enabled; starting it downloads uv + Python + the pinned
            // package on first use, so never do that for a web-search-only
            // setup.
            let info = if config.tools.open_terminal.enabled {
                match sidecar {
                    Some(sidecar) => match sidecar.ensure_running() {
                        Ok(info) => Some(info),
                        Err(err) => {
                            let _ = outcome_sender.send(TurnOutcome {
                                state,
                                sidecar_info: None,
                            });
                            notify(AgentEvent::finished(FinishReason::Error(format!(
                                "the terminal service failed to start: {err}"
                            ))));
                            return Ok(());
                        }
                    },
                    None => {
                        let _ = outcome_sender.send(TurnOutcome {
                            state,
                            sidecar_info: None,
                        });
                        notify(AgentEvent::finished(FinishReason::Error(
                            "no home directory: the terminal service cannot be managed".to_owned(),
                        )));
                        return Ok(());
                    }
                }
            } else {
                None
            };

            // The model key never leaves this thread except inside the
            // client.
            let api_key = if config.llm.api_key.trim().is_empty() {
                None
            } else {
                Some(config.llm.api_key.clone())
            };

            let main_client = LlmClient::new(config.llm.base_url.clone(), api_key.clone())
                .with_model(config.llm.model.clone());
            let mut transport =
                Box::new(LlmTransport::new(main_client)) as Box<dyn crate::agent::ChatTransport>;

            let factory_config = config.clone();
            let factory_key = api_key.clone();
            let make_transport = move || {
                Box::new(LlmTransport::new(
                    LlmClient::new(factory_config.llm.base_url.clone(), factory_key.clone())
                        .with_model(factory_config.llm.model.clone()),
                )) as Box<dyn crate::agent::ChatTransport>
            };
            let registry_config = config.clone();
            let registry_info = info.clone();
            let make_registry =
                move || build_default_registry(&registry_config, registry_info.as_ref());
            let subagent_config = config.clone();
            let subagent_info = info.clone();
            let make_subagent_registry =
                move || build_default_registry(&subagent_config, subagent_info.as_ref());

            let mut registry = (make_registry)();
            // The subagent runner shares the UI's approval channel through
            // the same `Arc<Mutex<Receiver>>` (approval asks are strictly
            // sequential across parent and subagent).
            let mut gate = ChannelGate::from_shared(shared_receiver.clone());
            registry.register(Box::new(SpawnSubagentTool::new(Box::new(LoopRunner::new(
                config.clone(),
                system_prompt(&config),
                policy,
                Box::new(ChannelGate::from_shared(shared_receiver)),
                make_transport,
                make_subagent_registry,
            )))));

            let mut agent = Agent::new(config, policy, read_only);
            let result = agent.run(
                AgentDeps {
                    transport: &mut *transport,
                    registry: &mut registry,
                    approval: &mut gate,
                },
                AgentConfig::default(),
                &mut state,
                &input,
                &thread_stop,
                &mut |event| {
                    let _ = tx.send(event);
                },
            );
            // Send the conversation (and the sidecar info) back to the UI.
            let _ = outcome_sender.send(TurnOutcome {
                state,
                sidecar_info: info,
            });
            result
        });

        self.turn = Some(ActiveTurn {
            thread,
            stop,
            state_rx: outcome_receiver,
            answer: String::new(),
            blocks: Vec::new(),
            expanded: true,
            approval_pending: None,
            reason: None,
            read_only,
            policy,
            started_at,
            started: Instant::now(),
        });
        self.gate_sender = Some(gate_sender);
        self.dirty = true;
    }

    /// Handle a key while a turn is running: the PTY must not see it.
    ///
    /// With the approval prompt up, `y`/`Y` allows, `n`/`N`/Enter/Esc
    /// deny (Enter defaults to no), and Esc is *not* a stop — it only
    /// denies the pending command. Without the prompt, Tab toggles the
    /// panel's collapsed/expanded mode, Esc stops the run, and every other
    /// key is ignored.
    fn handle_turn_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let Some(turn) = &mut self.turn else {
            return;
        };
        let decision = if turn.approval_pending.is_some() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => Some(ApprovalDecision::Allow),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Enter | KeyCode::Esc => {
                    Some(ApprovalDecision::Deny)
                }
                _ => None,
            }
        } else if key.code == KeyCode::Tab {
            turn.expanded = !turn.expanded;
            self.dirty = true;
            None
        } else if key.code == KeyCode::Esc {
            turn.stop.store(true, Ordering::Relaxed);
            self.dirty = true;
            None
        } else {
            None
        };
        if let Some(decision) = decision {
            if let Some(sender) = &self.gate_sender {
                let _ = sender.send(decision);
            }
            turn.approval_pending = None;
            self.dirty = true;
        }
    }

    /// Drain all queued agent events (non-blocking) and apply them to the
    /// turn; ends the turn when the `Finished` event arrives.
    fn drain_turn_events(&mut self) {
        let finished = {
            let Some(turn) = &mut self.turn else {
                return;
            };
            while let Ok(event) = turn.thread.try_recv() {
                if apply_turn_event(turn, event) {
                    self.dirty = true;
                }
                if turn.reason.is_some() {
                    break;
                }
            }
            turn.reason.take()
        };
        if finished.is_some() {
            self.end_turn();
        }
    }

    /// End the running turn: drop the approval channel, reclaim the
    /// conversation state (dropping the conversation on failure), and flash
    /// the notice on an error finish.
    fn end_turn(&mut self) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        // Drop the sender first: any in-flight gate now defaults to Deny.
        self.gate_sender = None;

        let (state, sidecar_info) = match turn.state_rx.recv_timeout(TURN_OUTCOME_TIMEOUT) {
            Ok(outcome) => (Some(outcome.state), outcome.sidecar_info),
            Err(_) => (None, None),
        };
        self.ai = state.map(|state| AiSession {
            state,
            read_only: turn.read_only,
            policy: turn.policy,
            started_at: turn.started_at,
        });
        self.context_usage = self.context_usage_of();
        self.sidecar_info = sidecar_info.or_else(|| self.sidecar_info.clone());

        // The thread has already emitted `Finished` and sent the outcome;
        // the join is a fast cleanup (a tool still finishing may add a few
        // seconds at most).
        let _ = turn.thread.join();

        // Persist the conversation (phase I): best-effort, never fatal.
        self.persist_conversation();

        if let Some(FinishReason::Error(message)) = turn.reason {
            self.notice = Some((format!("AI: {message}"), Instant::now()));
        }
        self.dirty = true;
    }

    /// Persist the current sticky conversation to the sessions directory
    /// (phase I). Best-effort: a missing config dir or a failed write only
    /// logs a warning and never crashes.
    fn persist_conversation(&self) {
        let Some(session) = &self.ai else {
            return;
        };
        let record = crate::ai::persistence::record_from_state(
            &session.state,
            &session.started_at,
            &self.config.llm.model,
            session.read_only,
        );
        match crate::ai::persistence::sessions_dir() {
            Some(dir) => {
                if let Err(err) = crate::ai::persistence::save(&record, &dir) {
                    eprintln!("warning: failed to save the conversation: {err}");
                }
            }
            None => {
                eprintln!("warning: no config directory: the conversation was not saved");
            }
        }
    }

    /// Draw the terminal grid (below the HUD) plus the HUD row, and position
    /// the hardware cursor at the shell's cursor. While a turn is running,
    /// the AI panel replaces the terminal grid.
    fn draw(&mut self) -> Result<(), AppError> {
        let full = self.terminal.size().map_err(AppError::Io)?;
        let full_rect = Rect::new(0, 0, full.width, full.height);
        let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]);
        let areas = chunks.split(full_rect);
        let hud_area: Rect = areas[0];
        let term_area: Rect = areas[1];

        let ai_turn = self.turn.is_some();
        // The panel content is composed *before* the draw call so the
        // closure never borrows `self` (the terminal grid's `&mut` state
        // borrow would conflict with it).
        let panel = if ai_turn {
            let width = term_area.width.saturating_sub(2).max(1) as usize;
            Some(self.ai_panel_content(width))
        } else {
            None
        };
        let term = if ai_turn {
            None
        } else {
            Some(self.state.term())
        };

        self.terminal
            .draw(|f| {
                // Reset the buffer so stale cells from the previous frame do
                // not persist (we redraw the full grid every frame).
                f.buffer_mut().reset();

                if let Some((title, lines)) = &panel {
                    // AI panel (a turn is running).
                    f.buffer_mut()
                        .set_style(term_area, Style::default().bg(theme::BG));
                    let block = Block::default()
                        .borders(Borders::ALL)
                        .title(title.as_str())
                        .style(Style::default().bg(theme::BG));
                    let inner = block.inner(term_area);
                    f.render_widget(block, term_area);
                    // The trace grows at the bottom (newest last): scroll
                    // the paragraph so the tail (answer + hint) stays
                    // visible and the oldest lines are the ones hidden.
                    let offset = lines.len().saturating_sub(inner.height as usize) as u16;
                    f.render_widget(Paragraph::new(lines.as_slice()).scroll((offset, 0)), inner);
                } else if let Some(term) = term {
                    // Terminal grid.
                    render::draw(f, term, term_area);

                    // Position the hardware cursor at the shell's cursor,
                    // if visible.
                    let content = term.renderable_content();
                    let offset = term.grid().display_offset();
                    if content.cursor.shape != CursorShape::Hidden {
                        if let Some(viewport) = alacritty_terminal::term::point_to_viewport(
                            offset,
                            content.cursor.point,
                        ) {
                            let x = term_area.x + viewport.column.0 as u16;
                            let y = term_area.y + viewport.line as u16;
                            f.set_cursor_position(ratatui::layout::Position { x, y });
                        }
                    }
                }

                // HUD row on top (with the context ring, when a
                // conversation with a context size is active).
                hud::draw(f, hud_area, self.read_only, self.context_usage);

                // Short-lived one-line notice, bottom-left (e.g. an unknown
                // built-in `:`-command).
                if let Some((msg, _)) = &self.notice {
                    let text_width = msg.chars().count() as u16;
                    let width = (text_width + 2).min(term_area.width);
                    let y = term_area.y + term_area.height.saturating_sub(1);
                    let area = Rect::new(term_area.x, y, width, 1);
                    let style = Style::default()
                        .fg(theme::ANSI[1])
                        .bg(theme::BG)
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
            })
            .map_err(AppError::Io)?;

        Ok(())
    }

    /// The AI panel content shown while a turn is running (phase H): the
    /// topbar (badge · read-only · context ring · elapsed), the structured
    /// trace (collapsed to one line, or expanded into its blocks), the
    /// always-visible answer tail, the approval prompt, and the hint line.
    /// Returns the block title and the panel lines (all owned, so the draw
    /// closure can outlive the borrow of `self`).
    fn ai_panel_content(&self, width: usize) -> (String, Vec<Line<'static>>) {
        let Some(turn) = &self.turn else {
            return (String::new(), Vec::new());
        };
        let elapsed = turn.started.elapsed().as_secs();

        // The topbar: badge · read-only badge · context ring · elapsed.
        // The ring reuses the HUD's gauge glyphs. It shows the
        // conversation's *last known* usage (start/end refreshed) — while
        // the turn runs the state (and its token counts) live on the agent
        // thread, and a Notice/ToolFinished carries no token count, so it
        // cannot be refreshed live (documented deviation).
        let mut title = String::from("🤖 Basher AI");
        if let Some(ro) = hud::badges::read_only_badge(turn.read_only) {
            title.push_str(" · ");
            title.push_str(ro);
        }
        if let Some((used, total)) = self.context_usage {
            let (ring, _) = hud::ring::ring_parts(used, total);
            title.push_str(" · ");
            title.push_str(&ring);
        }
        title.push_str(&format!(" · {elapsed}s"));

        let mut lines: Vec<Line> = Vec::new();

        // The structured trace: one line when collapsed, the block list
        // (newest last, tail-scrolled by the draw call) when expanded.
        let steps = turn
            .blocks
            .iter()
            .filter(|b| matches!(b, PanelBlock::Tool { .. }))
            .count();
        if turn.expanded {
            // Only the most recent tool block shows its output tail.
            let last_tool = turn
                .blocks
                .iter()
                .rposition(|b| matches!(b, PanelBlock::Tool { .. }));
            for (i, block) in turn.blocks.iter().enumerate() {
                lines.extend(render_block(block, Some(i) == last_tool));
            }
        } else {
            lines.push(Line::styled(
                collapsed_trace_line(steps),
                Style::default().fg(theme::ANSI[8]).bg(theme::BG),
            ));
        }

        // The answer (always visible, collapsed or expanded): a label plus
        // the last wrapped lines.
        if !turn.answer.trim().is_empty() {
            lines.push(Line::styled(
                "Answer:",
                Style::default()
                    .fg(theme::ANSI[6])
                    .add_modifier(Modifier::BOLD)
                    .bg(theme::BG),
            ));
            let mut answer_tail: Vec<String> = wrap_lines(&turn.answer, width)
                .into_iter()
                .rev()
                .take(VISIBLE_ANSWER_LINES)
                .collect();
            answer_tail.reverse();
            for line in answer_tail {
                lines.push(Line::styled(
                    line,
                    Style::default().fg(theme::ANSI[7]).bg(theme::BG),
                ));
            }
        }

        // The approval prompt, when one is pending.
        if let Some((_, command)) = &turn.approval_pending {
            lines.push(Line::default());
            lines.push(Line::styled(
                format!("allow? [y/N] {command}"),
                Style::default().fg(theme::BG).bg(theme::ANSI[3]).bold(),
            ));
        }

        // The hint line.
        lines.push(Line::default());
        let hint = if turn.approval_pending.is_some() {
            "y — allow · n / Enter / Esc — deny"
        } else if turn.expanded {
            "Tab — collapse · Esc — stop"
        } else {
            "Tab — expand · Esc — stop"
        };
        lines.push(Line::styled(
            hint,
            Style::default().fg(theme::ANSI[8]).bg(theme::BG),
        ));

        (title, lines)
    }

    /// Render the "shell exited" screen and wait for a key to quit.
    fn show_shell_exited(&mut self) -> Result<(), AppError> {
        self.terminal
            .draw(|f| {
                f.buffer_mut().reset();
                // Dark background so the message is readable on any parent
                // terminal profile (the old version could paint white-on-white).
                let area = f.area();
                f.buffer_mut()
                    .set_style(area, Style::default().bg(theme::BG));
                let msg = Line::styled(
                    "shell exited — press any key to quit",
                    Style::default().fg(Color::Yellow).bg(theme::BG).bold(),
                );
                let block = Block::default()
                    .borders(Borders::ALL)
                    .style(Style::default().bg(theme::BG));
                let inner = block.inner(area);
                f.render_widget(block, area);
                f.render_widget(
                    ratatui::widgets::Paragraph::new(msg).alignment(Alignment::Center),
                    inner,
                );
            })
            .map_err(AppError::Io)?;

        let _ = event::poll(Duration::from_secs(3600));
        let _ = event::read();
        // Discard anything queued behind that key so it cannot leak into the
        // parent shell after the terminal is restored.
        drain_pending_events();
        Ok(())
    }

    /// Tear everything down: stop a running turn, terminate the sidecar,
    /// and kill the PTY child. A turn that is stopped here gets its
    /// conversation persisted best-effort (phase I): the thread sends the
    /// outcome before it exits, so after the join the state can be
    /// reclaimed from the outcome channel.
    fn cleanup(&mut self) {
        if let Some(turn) = self.turn.take() {
            // Ask the loop to stop; the agent thread ends on its own (the
            // flag is checked between rounds and before each tool).
            turn.stop.store(true, Ordering::Relaxed);
            let _ = turn.thread.join();
            if let Ok(outcome) = turn.state_rx.try_recv() {
                self.ai = Some(AiSession {
                    state: outcome.state,
                    read_only: turn.read_only,
                    policy: turn.policy,
                    started_at: turn.started_at,
                });
                self.persist_conversation();
            }
        }
        self.gate_sender = None;
        if let Some(sidecar) = &self.sidecar {
            sidecar.terminate();
        }
        if let Err(err) = self.pty.kill() {
            eprintln!("warning: failed to kill PTY child: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_finished(call_id: &str, output: &str, ok: bool) -> AgentEvent {
        AgentEvent::ToolFinished {
            call_id: call_id.to_owned(),
            name: "run_command".to_owned(),
            ok,
            output: output.to_owned(),
            duration_ms: 400,
        }
    }

    #[test]
    fn reasoning_deltas_merge_into_one_block() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ReasoningDelta("a".into()),
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ReasoningDelta("b".into()),
        );
        assert_eq!(blocks, vec![PanelBlock::Reasoning("ab".into())]);
    }

    #[test]
    fn a_new_reasoning_block_starts_after_a_non_reasoning_block() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ReasoningDelta("one".into()),
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: ls".into(),
            },
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ReasoningDelta("two".into()),
        );
        assert_eq!(
            blocks,
            vec![
                PanelBlock::Reasoning("one".into()),
                PanelBlock::Tool {
                    call_id: "c1".into(),
                    display: "ran: ls".into(),
                    ok: None,
                    duration_ms: None,
                    output_tail: None,
                },
                PanelBlock::Reasoning("two".into()),
            ]
        );
    }

    #[test]
    fn tool_finish_completes_the_block_with_duration_and_output_tail() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: ls -la".into(),
            },
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            tool_finished("c1", "l1\nl2\nl3\nl4\nl5\nl6\nl7", true),
        );
        assert_eq!(
            blocks,
            vec![PanelBlock::Tool {
                call_id: "c1".into(),
                display: "ran: ls -la".into(),
                ok: Some(true),
                duration_ms: Some(400),
                // The last six lines only.
                output_tail: Some("l2\nl3\nl4\nl5\nl6\nl7".into()),
            }]
        );
    }

    #[test]
    fn notices_are_inline_in_chronological_order() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::Notice("starting the terminal service…".into()),
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: ls".into(),
            },
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::Notice("(compressing: 3 messages, ~120 tokens)".into()),
        );
        assert_eq!(
            blocks,
            vec![
                PanelBlock::Notice("starting the terminal service…".into()),
                PanelBlock::Tool {
                    call_id: "c1".into(),
                    display: "ran: ls".into(),
                    ok: None,
                    duration_ms: None,
                    output_tail: None,
                },
                PanelBlock::Notice("(compressing: 3 messages, ~120 tokens)".into()),
            ]
        );
    }

    #[test]
    fn content_deltas_extend_the_answer_not_the_blocks() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ContentDelta("he".into()),
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ContentDelta("llo".into()),
        );
        assert!(blocks.is_empty());
        assert_eq!(answer, "hello");
    }

    #[test]
    fn the_block_list_is_capped() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        for i in 0..(MAX_BLOCKS + 10) {
            apply_event_to_blocks(
                &mut blocks,
                &mut answer,
                AgentEvent::Notice(format!("note {i}")),
            );
        }
        assert_eq!(blocks.len(), MAX_BLOCKS);
        // The oldest were dropped; the newest survive.
        assert_eq!(blocks.last(), Some(&PanelBlock::Notice("note 209".into())));
        assert!(!blocks.contains(&PanelBlock::Notice("note 0".into())));
    }

    #[test]
    fn approval_and_finished_events_do_not_touch_the_trace() {
        let mut blocks: Vec<PanelBlock> = Vec::new();
        let mut answer = String::new();
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::ApprovalRequested {
                id: 1,
                command: "rm -rf /".into(),
            },
        );
        apply_event_to_blocks(
            &mut blocks,
            &mut answer,
            AgentEvent::finished(FinishReason::Stopped),
        );
        assert!(blocks.is_empty());
    }

    #[test]
    fn collapsed_trace_line_counts_the_tool_steps() {
        assert_eq!(collapsed_trace_line(0), "▸ trace");
        assert_eq!(collapsed_trace_line(1), "▸ trace (1 steps)");
        assert_eq!(collapsed_trace_line(5), "▸ trace (5 steps)");
    }

    #[test]
    fn output_tail_keeps_only_the_last_lines() {
        assert_eq!(output_tail_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(output_tail_lines("short", 6), "short");
        assert_eq!(output_tail_lines("", 6), "");
    }

    #[test]
    fn duration_format_uses_ms_below_100ms_and_seconds_above() {
        assert_eq!(format_duration(0), "0ms");
        assert_eq!(format_duration(42), "42ms");
        assert_eq!(format_duration(99), "99ms");
        assert_eq!(format_duration(100), "0.1s");
        assert_eq!(format_duration(400), "0.4s");
        assert_eq!(format_duration(1500), "1.5s");
        assert_eq!(format_duration(4000), "4.0s");
    }

    #[test]
    fn render_block_tool_line_carries_status_display_and_duration() {
        let block = PanelBlock::Tool {
            call_id: "c1".into(),
            display: "ran: ls -la".into(),
            ok: Some(true),
            duration_ms: Some(400),
            output_tail: Some("line1\nline2".into()),
        };
        // Without the output tail: a single line.
        let lines = render_block(&block, false);
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "  ✓ ran: ls -la (0.4s)");
        // With it: the tail lines follow, indented.
        let lines = render_block(&block, true);
        assert_eq!(lines.len(), 3);
        let tail: String = lines[1..]
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(tail, "    line1\n    line2");
    }

    #[test]
    fn render_block_running_tool_has_no_duration() {
        let block = PanelBlock::Tool {
            call_id: "c1".into(),
            display: "ran: ls".into(),
            ok: None,
            duration_ms: None,
            output_tail: None,
        };
        let lines = render_block(&block, true);
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "  … ran: ls");
    }

    #[test]
    fn render_block_reasoning_shows_label_and_at_most_four_lines() {
        let text = "l1\nl2\nl3\nl4\nl5\nl6";
        let lines = render_block(&PanelBlock::Reasoning(text.into()), false);
        // The "thinking…" label + the last four lines.
        assert_eq!(lines.len(), 5);
        let joined: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.starts_with("  thinking…\n  l3\n  l4\n  l5\n  l6"));
    }

    #[test]
    fn render_block_notice_is_one_dim_line() {
        let lines = render_block(
            &PanelBlock::Notice("(compressing: 3 messages)".into()),
            false,
        );
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "· (compressing: 3 messages)");
    }

    #[test]
    fn wrap_lines_keeps_newlines_and_hard_breaks_long_words() {
        assert_eq!(
            wrap_lines("a b\n c", 10),
            vec!["a b".to_owned(), " c".to_owned()]
        );
        let wrapped = wrap_lines(&"x".repeat(25), 10);
        assert_eq!(wrapped.len(), 3);
        assert!(wrapped.iter().all(|l| l.chars().count() <= 10));
    }
}
