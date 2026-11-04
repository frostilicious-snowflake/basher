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
/// The agent activity list keeps at most this many entries.
const MAX_ACTIVITY: usize = 200;
/// How many activity lines the AI panel shows.
const VISIBLE_ACTIVITY: usize = 6;
/// How many wrapped answer lines the AI panel shows.
const VISIBLE_ANSWER_LINES: usize = 15;
/// How many loop notices the AI panel shows.
const MAX_NOTES: usize = 20;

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

/// One tool step of the running turn, for the activity list.
#[derive(Debug, Clone)]
struct ActivityEntry {
    call_id: String,
    display: String,
    /// `None` while the tool is running; `Some` once it finished.
    ok: Option<bool>,
}

/// Append a tool step to the activity list, capped at [`MAX_ACTIVITY`].
fn push_activity(activity: &mut Vec<ActivityEntry>, call_id: String, display: String) {
    activity.push(ActivityEntry {
        call_id,
        display,
        ok: None,
    });
    if activity.len() > MAX_ACTIVITY {
        activity.remove(0);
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
    /// Accumulated visible answer text (ContentDeltas).
    answer: String,
    /// Accumulated reasoning text (ReasoningDeltas).
    reasoning: String,
    /// Loop notices (e.g. "starting the terminal service…").
    notes: Vec<String>,
    /// The recent tool steps (capped at [`MAX_ACTIVITY`]).
    activity: Vec<ActivityEntry>,
    /// An unanswered approval prompt: (id, command).
    approval_pending: Option<(u64, String)>,
    /// The terminal reason, once the `Finished` event arrives.
    reason: Option<FinishReason>,
    /// The conversation's read-only mode and policy at turn start (stored
    /// back into the sticky session when the turn ends).
    read_only: bool,
    policy: ApprovalPolicy,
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
/// should be redrawn.
fn apply_turn_event(turn: &mut ActiveTurn, event: AgentEvent) -> bool {
    match event {
        AgentEvent::ReasoningDelta(text) => {
            turn.reasoning.push_str(&text);
            true
        }
        AgentEvent::ContentDelta(text) => {
            turn.answer.push_str(&text);
            true
        }
        AgentEvent::ToolStarted {
            call_id, display, ..
        } => {
            push_activity(&mut turn.activity, call_id, display);
            true
        }
        AgentEvent::ToolFinished { call_id, ok, .. } => {
            if let Some(entry) = turn.activity.iter_mut().find(|e| e.call_id == call_id) {
                entry.ok = Some(ok);
            }
            true
        }
        AgentEvent::ApprovalRequested { id, command } => {
            turn.approval_pending = Some((id, command));
            true
        }
        AgentEvent::Notice(text) => {
            turn.notes.push(text);
            if turn.notes.len() > MAX_NOTES {
                turn.notes.remove(0);
            }
            true
        }
        AgentEvent::Finished { reason } => {
            turn.reason = Some(reason);
            false
        }
    }
}

/// Word-wrap `text` into lines of at most `width` characters (newlines are
/// preserved; an unbreakable word is hard-broken). Used by the AI panel for
/// the answer tail.
#[must_use]
fn wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut current = String::new();
        for word in raw.split_inclusive(' ') {
            if !current.is_empty() && current.chars().count() + word.chars().count() > width {
                lines.push(std::mem::take(&mut current));
            }
            current.push_str(word);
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
            let session_id = format!("conv-{}", chrono::Utc::now().timestamp_millis());
            let prompt = system_prompt(&self.config);
            // The context size is captured at creation (it travels with the
            // state across turns); 0 = unset → no compression, no ring.
            let state = ConversationState::new(session_id, prompt)
                .with_context_size(self.config.llm.context_size);
            self.ai = Some(AiSession {
                state,
                read_only: self.read_only,
                policy: ApprovalPolicy::default(),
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
            reasoning: String::new(),
            notes: Vec::new(),
            activity: Vec::new(),
            approval_pending: None,
            reason: None,
            read_only,
            policy,
            started: Instant::now(),
        });
        self.gate_sender = Some(gate_sender);
        self.dirty = true;
    }

    /// Handle a key while a turn is running: the PTY must not see it.
    ///
    /// With the approval prompt up, `y`/`Y` allows, `n`/`N`/Enter/Esc
    /// deny (Enter defaults to no), and Esc is *not* a stop — it only
    /// denies the pending command. Without the prompt, Esc stops the run
    /// and every other key is ignored.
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
        });
        self.context_usage = self.context_usage_of();
        self.sidecar_info = sidecar_info.or_else(|| self.sidecar_info.clone());

        // The thread has already emitted `Finished` and sent the outcome;
        // the join is a fast cleanup (a tool still finishing may add a few
        // seconds at most).
        let _ = turn.thread.join();

        if let Some(FinishReason::Error(message)) = turn.reason {
            self.notice = Some((format!("AI: {message}"), Instant::now()));
        }
        self.dirty = true;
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
                    f.render_widget(Paragraph::new(lines.as_slice()), inner);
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

    /// The minimal AI panel content shown while a turn is running (the
    /// collapsible-trace panel is a later chunk): notes, reasoning, the
    /// answer tail, the recent activity, the approval prompt, and the hint
    /// line. Returns the block title and the panel lines (all owned, so the
    /// draw closure can outlive the borrow of `self`).
    fn ai_panel_content(&self, width: usize) -> (String, Vec<Line<'static>>) {
        let Some(turn) = &self.turn else {
            return (String::new(), Vec::new());
        };
        let elapsed = turn.started.elapsed().as_secs();
        let mut title = format!("🤖 Basher AI · {elapsed}s");
        if turn.read_only {
            title.push_str(" · read-only");
        }

        let mut lines: Vec<Line> = Vec::new();

        // Loop notices (e.g. "starting the terminal service…").
        for note in &turn.notes {
            lines.push(Line::styled(
                format!("· {note}"),
                Style::default().fg(theme::ANSI[8]).bg(theme::BG),
            ));
        }

        // Reasoning (dim, last two lines only).
        let mut reasoning_tail: Vec<&str> = turn.reasoning.trim().lines().rev().take(2).collect();
        reasoning_tail.reverse();
        for chunk in reasoning_tail {
            if !chunk.trim().is_empty() {
                lines.push(Line::styled(
                    chunk.to_owned(),
                    Style::default()
                        .fg(theme::ANSI[8])
                        .add_modifier(Modifier::ITALIC)
                        .bg(theme::BG),
                ));
            }
        }

        // The answer tail (last wrapped lines).
        if !turn.answer.trim().is_empty() {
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

        // The recent activity (oldest first).
        let mut activity_lines: Vec<Line> = Vec::new();
        for entry in turn.activity.iter().rev().take(VISIBLE_ACTIVITY) {
            let (mark, color) = match entry.ok {
                Some(true) => ("✓", theme::ANSI[2]),
                Some(false) => ("✗", theme::ANSI[1]),
                None => ("…", theme::ANSI[8]),
            };
            activity_lines.push(Line::styled(
                format!("{mark} {}", entry.display),
                Style::default().fg(color).bg(theme::BG),
            ));
        }
        activity_lines.reverse();
        lines.extend(activity_lines);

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
        } else {
            "Esc — stop"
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
    /// and kill the PTY child.
    fn cleanup(&mut self) {
        if let Some(turn) = self.turn.take() {
            // Ask the loop to stop; the agent thread ends on its own (the
            // flag is checked between rounds and before each tool).
            turn.stop.store(true, Ordering::Relaxed);
            let _ = turn.thread.join();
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
