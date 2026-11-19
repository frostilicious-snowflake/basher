//! The application orchestrator: owns the terminal, PTY, HUD, and the AI
//! agent session (DC-016/DC-017) and runs the event-driven main loop.
//!
//! The loop is intentionally low-CPU: it polls crossterm with a short
//! timeout, drains PTY output into the alacritty state machine (the AI seam
//! sees every chunk first), drains the agent turn's events, forwards input
//! to the PTY, and only redraws when something is dirty or the 1s HUD tick
//! has elapsed.
//!
//! While an agent turn is running, the AI transcript is drawn inline — as
//! plain lines directly below the shell's cursor, in the same emulator view
//! (DC-019). The grid is always rendered; the keyboard is owned by the turn
//! (typed keys never reach the PTY) and only `Esc` (stop/deny) and `y`/`n`
//! (approval) are handled.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::CursorShape;
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Terminal;
use unicode_width::UnicodeWidthChar;

use crate::agent::{
    prompt::{system_prompt, system_prompt_with_skills_and_notes},
    subagent::LoopRunner,
    Agent, AgentConfig, AgentDeps, AgentEvent, AgentThread, AppAction, ApprovalDecision,
    ApprovalPolicy, ChannelGate, ConversationState, FinishReason, LlmTransport,
};
use crate::ai::capture::{format_explain_input, OutputCapture};
use crate::ai::filter::LineFilter;
use crate::ai::screen;
use crate::ai::seam::CommandNotFoundDetector;
use crate::ai::session::{
    inject_shell_context, input_for_seam, AiAvailability, AiSession, PendingLine, TurnOutcome,
};
use crate::ai::trust::{
    classify_approval_key, describe_messages, sanitize_description, ApprovalKey, TrustRules,
    DESCRIBE_MAX_TOKENS,
};
use crate::brand;
use crate::config::{BannerMode, Config, LlmMode};
use crate::error::AppError;
use crate::hud::{self, TopbarAction};
use crate::input::{self, builtins, editor::AiEditor, ghost, InputAction};
use crate::journal;
use crate::llm::{ChatMessage, LlmClient};
use crate::settings;
use crate::sidecar::gpu;
use crate::sidecar::llamacpp::{self, LlamaSidecar};
use crate::sidecar::searxng::SearxngSidecar;
use crate::sidecar::{Sidecar, SidecarInfo};
use crate::splash;
use crate::terminal::liveness::{self, Wait as InputWait};
use crate::terminal::pty::Pty;
use crate::terminal::render;
use crate::terminal::state::{pty_size, TerminalState};
use crate::theme;
use crate::tools::build_default_registry;
use crate::tools::open_terminal::{OpenTerminalApi, OpenTerminalClient};
use crate::tools::subagent::SpawnSubagentTool;

/// Idle poll cadence of the main loop: the fallback timeout when neither a key
/// nor PTY output arrives. Shell output is event-driven now (the wake pipe,
/// task 063), so this only paces the periodic ticks (HUD, spinner, notice).
const POLL_TIMEOUT: Duration = Duration::from_millis(16);

/// The poll cadence while an animation is running (task 097, DC-084): the
/// loop wakes on this to tick the effect registry at ~60 fps. An idle
/// registry never uses it — and never wakes the loop for an effect at all
/// ([`crate::anim::Animations::animating`]).
const ANIM_FRAME: Duration = Duration::from_millis(16);

/// How many exchanges `:compress` keeps verbatim (task 046): exactly the last
/// one, so the summary replaces everything the user has moved past.
const COMPRESS_KEEP_TURNS: usize = 1;
/// HUD refresh cadence.
const HUD_TICK: Duration = Duration::from_millis(1000);
/// The in-memory ↑/↓ recall list's cap (BR-016): the journal is the durable
/// store, this is only what the arrows walk. Readline's own default is 500–1000.
const RECALL_MAX: usize = 1000;

/// The line count in one second that the trace marks as a flood (task 108,
/// DC-093). A screenful is ~30 lines: 200 in a second is a command the user
/// cannot read as it arrives.
const FLOOD_LINES: usize = 200;
/// The readline kill-line byte (Ctrl+U): erases the half-typed built-in
/// command from the shell's line editor after Basher swallows the Enter.
const KILL_LINE: &[u8] = &[0x15];
/// The shell-log cap for the AI-mode context injection (DC-021): the oldest
/// line is dropped beyond this.
const SHELL_LOG_MAX: usize = 100;
/// How long [`App::end_turn`] waits for the agent thread to send back the
/// conversation state (the thread sends it right after the `Finished` event).
const TURN_OUTCOME_TIMEOUT: Duration = Duration::from_secs(1);
/// The transcript keeps at most this many tool steps (the oldest is dropped).
const MAX_ACTIVITY: usize = 200;
/// Spinner frames for the animated reasoning line (braille dots), cycled in
/// order while the turn has produced nothing visible yet.
const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// How often the spinner advances while the reasoning line is animating.
const SPINNER_TICK: Duration = Duration::from_millis(100);
/// The prompt-capture stability window: a capture (and its cursor column)
/// must be seen unchanged on two consecutive draws before it is trusted, and
/// an implausible capture is accepted after this long so a pathological
/// prompt never leaves the AI-mode row without its prompt.
const PROMPT_SETTLE_LIMIT: Duration = Duration::from_secs(1);
/// The post-turn-commit prompt-capture freeze: the shell is redrawing its
/// prompt right then, and a mid-redraw capture would garble the AI-mode
/// editor row with an erased cell (`khas hayar@host:~ $`).
const PROMPT_FREEZE: Duration = Duration::from_millis(500);
/// The "shell exited" screen's input-poll slice: short enough to notice a
/// vanished driving terminal quickly (see [`liveness`]) without burning CPU.
const SHELL_EXITED_POLL: Duration = Duration::from_millis(100);

/// The side panel's target width, as a percentage of the terminal's columns
/// (task 058, DC-048).
const PANEL_PERCENT: u16 = 38;
/// The side panel's width clamp, in columns.
const PANEL_MIN_COLS: u16 = 32;
const PANEL_MAX_COLS: u16 = 60;
/// The app pane never gets narrower than this: the app must still be usable
/// beside the panel.
const MAIN_MIN_COLS: u16 = 40;
/// The narrowest terminal the split is offered on at all. With the panel's
/// 32-column floor and the 40-column app floor plus the gap, 80 is the
/// smallest width where both fit without breaking either minimum. Below it
/// the panel refuses to open (no overlay fallback in v1).
const PANEL_MIN_TERMINAL_COLS: u16 = 80;
/// One column of terminal background between the app pane and the panel
/// (the DC-046 gap, turned vertical).
const PANEL_GAP_COLS: u16 = 1;
/// How many finished panel turns the side panel keeps (the oldest is
/// dropped). The panel is a session surface, not an archive: the sticky
/// conversation and the session store hold the real history.
const PANEL_HISTORY_MAX: usize = 6;
/// How many characters of one finished panel turn's answer are kept for
/// re-rendering (the panel shows the tail anyway; this bounds the per-frame
/// markdown parse).
const PANEL_TURN_MAX_CHARS: usize = 4_000;
/// PageUp/PageDown step in the panel transcript, in lines.
const PANEL_SCROLL_STEP: usize = 5;
/// The panel's prompt box grows up to this many wrapped rows (defect D): a
/// long prompt is readable while it is typed, and the body shrinks by exactly
/// the rows used.
const PANEL_PROMPT_MAX_ROWS: usize = 3;
/// The hanging indent of a wrapped head line's continuations: the width of
/// the two-cell marker (`> `, `· `) every head line starts with (DC-091).
const HEAD_INDENT: usize = 2;
/// The approval line's marker (`allow? [y/N/d/a] `): the hanging indent a
/// wrapped approval command's continuations align under, so the command you
/// are being asked to approve is always fully readable (DC-091).
const APPROVAL_INDENT: usize = 17;
/// The visible marker a clipped tail carries, so a silent truncation can
/// never read as the whole answer (defect F).
fn truncated_marker() -> String {
    crate::i18n::t("app-truncated")
}

/// The outcome of a key the ghost-text feature consumes (task 018): the key
/// never reaches the shell.
enum GhostKeyAction {
    /// Acceptance: write these bytes to the PTY — the suggestion becomes
    /// real shell input (the remaining suffix, or a kill-line + the full
    /// suggestion).
    Accept(Vec<u8>),
    /// Dismissal: the key is swallowed and nothing is written to the PTY.
    Dismiss,
}

/// Consume every crossterm event still queued (non-blocking).
///
/// Keystrokes typed while Basher owned the screen — during the splash, the
/// "shell exited" box, or between frames — sit in the kernel's tty input
/// queue. If they are not consumed before the terminal is restored, the
/// parent shell executes them as type-ahead ("doom"). Must always be paired
/// with [`flush_stdin`] before restoring the terminal.
fn drain_pending_events() {
    // Never poll a hung-up tty: crossterm 0.29's Unix event source busy-loops
    // forever on it (crossterm#793), and a driverless Basher has nothing left
    // to drain anyway (see [`liveness`]).
    while !liveness::lost() && event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            break;
        }
    }
}

/// Discard unread terminal input: drain crossterm events, then flush the
/// kernel tty queue / console input queue (input that arrived but was not
/// translated into events).
fn flush_stdin() {
    drain_pending_events();
    #[cfg(unix)]
    unsafe {
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
    // Windows has no `tcflush`; the console's own input buffer is the analogue.
    // Without this a queued keystroke survives the redraw and is executed by
    // the parent shell as type-ahead (task 062).
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{
            FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE,
        };
        FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE));
    }
}

/// The termios attributes as found at startup, restored by
/// [`restore_terminal`] on an abnormal exit.
#[cfg(unix)]
static ORIGINAL_TERMIOS: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

/// Capture the tty's termios attributes (called before raw mode is enabled).
#[cfg(unix)]
fn capture_terminal_state() {
    // SAFETY: `termios` is a plain C struct; zeroed is a valid initial
    // state for `tcgetattr` to fill.
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: fd 0 is the tty; `tcgetattr` fills the struct.
    if unsafe { libc::tcgetattr(0, &mut original) } == 0 {
        let _ = ORIGINAL_TERMIOS.set(original);
    }
}

/// Windows has no termios to snapshot: the console's mode is not captured at
/// startup, and the non-unix arm of [`restore_terminal`] releases raw mode and
/// the alternate screen through crossterm instead (task 062).
#[cfg(not(unix))]
fn capture_terminal_state() {}

/// The sequences that put the terminal back the way the user left it: show the
/// cursor, reset the colors twice (SGR default), release the mouse capture and
/// leave the alternate screen. Written straight to the terminal by
/// [`restore_terminal`], byte-for-byte as before task 062.
const RESTORE_SEQUENCES: &[u8] = b"\x1b[?25h\x1b[0m\x1b[0m\x1b[?1000l\x1b[?1049l";

/// Restore the user's terminal after an abnormal exit (a main-thread panic
/// or an external SIGINT/SIGTERM — task 010): show the cursor, reset colors,
/// release the mouse capture, leave the alternate screen, and restore the
/// original termios attributes (raw mode off).
///
/// Best-effort and idempotent: every step ignores errors, the escape bytes
/// go straight to fd 1 (no stdout lock), and the termios restore uses raw
/// `tcsetattr` (no crossterm lock — crossterm's `disable_raw_mode` deadlocks
/// here, because the main thread may hold crossterm's tty lock in
/// `event::poll` when the signal arrives). Safe to call from a panic hook
/// or a signal handler. The sequences mirror the normal exit path in
/// [`run`], so a crash leaves the terminal in the same state a clean quit
/// does (the parent shell must never paint over Basher's frozen frame).
fn restore_terminal() {
    #[cfg(unix)]
    {
        let mut offset = 0;
        while offset < RESTORE_SEQUENCES.len() {
            // SAFETY: fd 1 is open for the process's lifetime; `write` is
            // async-signal-safe.
            let written = unsafe {
                libc::write(
                    1,
                    RESTORE_SEQUENCES[offset..].as_ptr() as *const libc::c_void,
                    RESTORE_SEQUENCES.len() - offset,
                )
            };
            if written <= 0 {
                break;
            }
            offset += written as usize;
        }
        if let Some(original) = ORIGINAL_TERMIOS.get() {
            // SAFETY: `original` was captured with `tcgetattr` at startup.
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, original);
            }
        }
    }
    // Windows has no termios to restore (`tcgetattr`/`tcsetattr` are unix-only;
    // there is nothing captured to put back). The same escape bytes go to the
    // console through a fresh handle — no Rust stdout lock, so this is safe
    // from the console control handler's thread — and raw mode is released
    // through crossterm (task 062).
    #[cfg(windows)]
    {
        write_stdout_bytes(RESTORE_SEQUENCES);
        let _ = terminal::disable_raw_mode();
    }
}

/// Write raw bytes straight to the process's stdout handle (Windows).
///
/// A fresh [`std::fs::File`] over the inherited handle writes without taking
/// the shared Rust stdout lock — the unix arm's `libc::write` analogue — so
/// the abnormal-exit path cannot deadlock against a frame being painted on the
/// main thread. Best-effort: every failure is ignored.
#[cfg(windows)]
fn write_stdout_bytes(bytes: &[u8]) {
    use std::io::Write;
    use std::mem::ManuallyDrop;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};

    // SAFETY: `GetStdHandle` only reads the process's std-handle table.
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: `handle` is the process's live stdout handle; `ManuallyDrop`
    // keeps the temporary `File` from closing it on drop.
    let mut file = ManuallyDrop::new(unsafe { std::fs::File::from_raw_handle(handle) });
    let _ = file.write_all(bytes);
    let _ = file.flush();
}

/// Install the abnormal-exit guard (task 010): a main-thread panic or an
/// external SIGINT/SIGTERM restores the user's terminal (see
/// [`restore_terminal`]) before the process dies.
///
/// Raw mode disables ISIG, so an in-terminal Ctrl+C is a key event, not a
/// signal — the handlers only see external signals (`kill`, the window
/// manager, a terminal close).
fn install_abnormal_exit_guard() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Only the main thread's death leaves the terminal broken: a
        // background thread's (agent, sidecar) panic is caught by its
        // JoinHandle and the UI keeps running.
        let is_main = std::thread::current()
            .name()
            .is_some_and(|name| name == "main");
        if is_main {
            restore_terminal();
        }
        default_hook(info);
        if is_main {
            // The terminal is already restored; do not continue unwinding
            // (a `catch_unwind` anywhere would resume a broken UI on an
            // already-restored terminal).
            std::process::exit(101);
        }
    }));
    #[cfg(unix)]
    {
        install_signal_handler(libc::SIGINT, sigint_handler);
        install_signal_handler(libc::SIGTERM, sigterm_handler);
        // Task 088 (DC-075): the two signals a dying terminal actually sends.
        // The default dispositions terminate; handling them keeps the restore
        // (cursor, colors, mouse capture, alt screen, termios) on that path
        // too, so a closed window or `kill -HUP` never leaves the host unable
        // to select text.
        install_signal_handler(libc::SIGHUP, sighup_handler);
        install_signal_handler(libc::SIGQUIT, sigquit_handler);
    }
    // Windows has no POSIX signals; the console's control events are the
    // analogue, and without a handler the process dies without restoring the
    // console (task 062).
    #[cfg(windows)]
    install_console_ctrl_handler();
}

/// Install the console control handler (Windows): restore the terminal on
/// Ctrl-C, Ctrl-Break and console close, mirroring the unix signal handlers.
///
/// Raw mode turns off `ENABLE_PROCESSED_INPUT`, so an in-terminal Ctrl+C is a
/// key event, not a control event — `CTRL_C_EVENT` only arrives from outside
/// (a peer's `GenerateConsoleCtrlEvent`). `CTRL_BREAK_EVENT` is always
/// delivered by the console, so Ctrl+Break reaches this handler while the TUI
/// owns the screen.
#[cfg(windows)]
fn install_console_ctrl_handler() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

    // SAFETY: `console_ctrl_handler` is a valid `PHANDLER_ROUTINE`; `add = 1`
    // registers it (the documented call).
    unsafe {
        SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }
}

/// The console control handler (Windows): restore the terminal, then end the
/// process (task 062). The unix handlers' job, without POSIX signals.
#[cfg(windows)]
unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> windows_sys::core::BOOL {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };

    match ctrl_type {
        // Externally-generated interrupts: restore, then die like SIGINT (130).
        // `_exit` is unavailable here, so `TerminateProcess` on self is the
        // exact analogue (no at-exit handlers, no lock the main thread holds).
        CTRL_C_EVENT | CTRL_BREAK_EVENT => {
            restore_terminal();
            terminate_process(130);
        }
        // The console is going away: restore it, then let the system terminate
        // us (it does so regardless of the return value).
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            restore_terminal();
            1
        }
        _ => 0,
    }
}

/// End the process immediately with `code` (Windows' `_exit` analogue).
#[cfg(windows)]
fn terminate_process(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

    // SAFETY: terminating our own process through its pseudo-handle.
    unsafe {
        TerminateProcess(GetCurrentProcess(), code);
    }
    // `TerminateProcess` on the current process does not return; if it ever
    // did, fall back to the standard exit.
    std::process::exit(code as i32);
}

/// Install a C signal handler (`std::signal` is not available in this
/// toolchain).
#[cfg(unix)]
fn install_signal_handler(signal: i32, handler: extern "C" fn(i32)) {
    // SAFETY: `handler` is a valid C signal handler; the call is the
    // standard `signal(2)` wrapper (this libc spells the handler as its
    // address).
    unsafe {
        libc::signal(signal, handler as usize);
    }
}

/// SIGINT handler: restore the terminal, then exit with the conventional
/// 128+SIGINT code. `_exit` (not `exit`): the exit-handler path can block on
/// a lock held by another thread (the agent/stream threads mid-turn), and a
/// signal handler must not.
#[cfg(unix)]
extern "C" fn sigint_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(130);
    }
}

/// SIGTERM handler: restore the terminal, then exit with the conventional
/// 128+SIGTERM code (see [`sigint_handler`] for why `_exit`).
#[cfg(unix)]
extern "C" fn sigterm_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(143);
    }
}

/// SIGHUP handler (task 088, DC-075): the terminal went away (the window was
/// closed, `kill -HUP`, a dropped SSH session). Restore the terminal and exit
/// 128+SIGHUP — without this the host could be left in raw mode with the
/// mouse capture on, which is what makes "I cannot select text any more"
/// sticky for the rest of the session (and inside tmux, for the pane).
#[cfg(unix)]
extern "C" fn sighup_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(129);
    }
}

/// SIGQUIT handler (task 088, DC-075): the same restore-then-exit as SIGHUP
/// (128+SIGQUIT). Raw mode disables ISIG, so an in-terminal Ctrl+\ is a key
/// event, not this signal — only an external `kill -QUIT` reaches it.
#[cfg(unix)]
extern "C" fn sigquit_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(131);
    }
}

/// One tool step in the transcript (DC-019): the human summary and the final
/// status. `call_id` pairs a `ToolStarted` with its `ToolFinished`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ActivityEntry {
    call_id: String,
    /// A short human summary (e.g. `ran: ls -la`, `reading src/main.rs`).
    display: String,
    /// `None` while the tool is running; `Some` once it finished.
    ok: Option<bool>,
    /// `true` when the step was auto-approved by a session trust rule
    /// (task 021) — rendered with a dim `⚙ auto-approved` tag.
    auto: bool,
    /// `true` when the step was a read-only command auto-run by AFK mode
    /// (task 025) — rendered with a dim `⚙ auto:` tag.
    afk_auto: bool,
}

/// The state of the describe call (`d` at the approval prompt, task 021):
/// a small model call running in the background (the ghost pattern).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum DescribeState {
    #[default]
    Idle,
    /// The call is in flight.
    Pending,
    /// The sanitized description, ready to render inline.
    Ready(String),
}

/// The visual role of a transcript line (drives the overlay's styling).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TKind {
    /// The user's submitted prompt line, first in the transcript
    /// (accent-styled so it can never be mistaken for the shell prompt).
    Prompt,
    /// The `> Reasoning…` marker (dim).
    Reasoning,
    /// A tool step that succeeded (green `✓`).
    ToolOk,
    /// A tool step that failed (red `✗`).
    ToolFail,
    /// A tool step still running (dim `…`).
    ToolRun,
    /// An inline loop notice (dim).
    Notice,
    /// The user's own live line in the human lane (`> you: …`, task 110,
    /// DC-095): loud bold red, because it is the user's words and the one row
    /// that must not be glanced over while the agent works.
    Lane,
    /// A queued assistant line (`> queued: …`, task 110): the user's words
    /// too, dim because they are waiting their turn.
    Queue,
    /// A failed turn's final line (red).
    Error,
    /// The inline approval prompt (reverse video).
    Approval,
}

/// One transcript line: its text plus the visual role that styles it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TLine {
    text: String,
    kind: TKind,
}

/// A composed inline overlay (DC-019): the anchor screen row (one below the
/// shell cursor) and the visible lines (the tail).
///
/// A **picker** (the palette, `:undo`, `Ctrl+R`, `:resume`, the reply overlay)
/// is drawn as a floating **box** — a bordered, filled panel over the grid, so
/// the content behind it (the startup banner, shell output) never bleeds
/// through. The transcript, the choices and the lane are plain lines painted
/// directly over the grid.
#[derive(Debug, Clone)]
struct Overlay {
    /// The screen row (0-based within the visible screen) where the first
    /// overlay line is drawn.
    anchor_row: usize,
    /// The visible lines (the tail, capped to the space below the cursor).
    /// Already styled — the model's answer lines carry their markdown spans.
    lines: Vec<Line<'static>>,
    /// The index (within `lines`) of the `> Reasoning…` marker line, when a
    /// turn's transcript is visible and the marker survived the tail cap.
    /// Left-click target for toggling the streamed reasoning (DC-060).
    reasoning_row: Option<usize>,
    /// Whether to draw a floating box (fill + border) around the lines.
    is_boxed: bool,
}

impl Overlay {
    /// A plain overlay (the transcript, a choice, the lane): no frame — the
    /// lines paint directly over the grid.
    fn plain(anchor_row: usize, lines: Vec<Line<'static>>, reasoning_row: Option<usize>) -> Self {
        Self {
            anchor_row,
            lines,
            reasoning_row,
            is_boxed: false,
        }
    }

    /// A boxed picker overlay: a bordered, `bar_bg`-filled floating box.
    fn boxed(anchor_row: usize, lines: Vec<Line<'static>>) -> Self {
        Self {
            anchor_row,
            lines,
            reasoning_row: None,
            is_boxed: true,
        }
    }
}

/// A picker's modal transition (task 102, DC-089), resolved before the draw
/// and handed to the registry inside it.
enum ModalTransition {
    /// A picker just opened: its cells are snapshotted from the composed
    /// frame *inside* the draw (they exist only after it is composed).
    Open(Rect),
    /// A picker just closed: its exit cells are the cached snapshot of its
    /// last composed frame (ratatui 0.30 exposes no previous-frame buffer,
    /// and the picker is gone from this one).
    Close { rect: Rect, cells: Buffer },
    /// No transition; the picker, if open, keeps displaying.
    None,
}

/// The most recent ops the undo list (`:undo`, DC-024) shows.
const UNDO_LIST_LIMIT: usize = 20;

/// The open `:undo` list (DC-024): recent destructive ops (newest first),
/// the selected index, an optional bounded before-vs-after preview of the
/// selected op, and the last restore error (shown under the list — restore
/// failures never crash, they stay put).
#[derive(Debug)]
struct UndoView {
    /// The ops (newest first).
    ops: Vec<crate::journal::restore::Op>,
    /// The selected op's index.
    selected: usize,
    /// The composed preview lines for the selected op; `None` = list view.
    preview: Option<Vec<Line<'static>>>,
    /// The restore-guard warning (task 029). While this is open the ops
    /// list is hidden and a second `r` is required to restore.
    warning: Option<UndoWarning>,
    /// The last restore error.
    error: Option<String>,
}

/// The restore-guard warning (task 029): the op it belongs to and the
/// composed lines — the hard warning, the drift detail, and the
/// before-vs-current diff.
#[derive(Debug)]
struct UndoWarning {
    index: usize,
    lines: Vec<Line<'static>>,
}

/// A key action for the open undo list.
enum UndoAction {
    /// Close the list.
    Close,
    /// Move the selection by ±1 (wrapping).
    Move(i32),
    /// Toggle the bounded preview of the op at the index.
    TogglePreview(usize),
    /// Restore the op at the index.
    Restore(usize),
}

/// Style one preview entry as a ratatui line, bounded to `width` cells.
fn preview_to_lines(
    preview: &[(crate::journal::restore::PreviewKind, String)],
    width: usize,
) -> Vec<Line<'static>> {
    preview
        .iter()
        .map(|(kind, text)| {
            let style = match kind {
                crate::journal::restore::PreviewKind::Header => {
                    Style::default().add_modifier(Modifier::BOLD)
                }
                crate::journal::restore::PreviewKind::Removed => {
                    Style::default().fg(theme::ansi(1))
                }
                crate::journal::restore::PreviewKind::Added => Style::default().fg(theme::ansi(2)),
                crate::journal::restore::PreviewKind::Context
                | crate::journal::restore::PreviewKind::Note => {
                    Style::default().add_modifier(Modifier::DIM)
                }
                crate::journal::restore::PreviewKind::File => Style::default(),
            };
            let text: String = text.chars().take(width).collect();
            Line::styled(text, style)
        })
        .collect()
}

/// One warning-state header legend.
fn undo_warning_header() -> String {
    crate::i18n::t("app-undo-external-change-detected-r-restore-anyway")
}

/// Truncate `text` to `width` characters (overlay lines do not wrap).
fn truncate_line(text: &str, width: usize) -> String {
    text.chars().take(width).collect()
}

/// Truncate to `width` chars keeping the *tail*, prefixed with an ellipsis.
///
/// Used for the undo warning's file lines: a long path (the macOS temp dirs
/// are routinely over 100 columns) must not push the file name and the reason
/// off the end, so the head is what gets cut.
fn truncate_keep_tail(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let len = text.chars().count();
    if len <= width {
        return text.to_owned();
    }
    let keep = width.saturating_sub(1);
    let mut out = String::with_capacity(width);
    out.push('…');
    out.extend(text.chars().skip(len - keep));
    out
}

/// The restore-guard warning lines (task 029): the hard warning, one
/// dim line naming each drifted/deleted file, the confirm hint, and the
/// before-vs-current diff (task 014's preview — the visibility floor).
fn undo_warning_lines(
    op: &crate::journal::restore::Op,
    drift: &crate::journal::restore::DriftReport,
    snapshots_dir: &std::path::Path,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        truncate_line(&crate::journal::restore::warning_line(op), width),
        style_for(TKind::Error).add_modifier(Modifier::BOLD),
    )];
    for detail in crate::journal::restore::drift_details(drift) {
        lines.push(Line::styled(
            truncate_keep_tail(&detail, width),
            Style::default().add_modifier(Modifier::DIM),
        ));
    }
    lines.push(Line::styled(
        truncate_line(
            &crate::i18n::t("app-r-again-to-restore-anyway-esc-cancels"),
            width,
        ),
        Style::default().add_modifier(Modifier::DIM),
    ));
    lines.extend(preview_to_lines(
        &crate::journal::restore::preview(op, snapshots_dir),
        width,
    ));
    lines
}

/// Apply one `r` press to the undo view through the restore gate
/// (task 029, DC-024): the common case (current content matches the
/// post-command fingerprint) proceeds immediately; an observed external
/// change opens the warning view instead and returns `false` — the
/// restore must not run until the user presses `r` again on the warning.
///
/// Kept free of journal/restore side effects so the double-confirm state
/// machine is unit-testable.
fn undo_confirm_press(
    view: &mut UndoView,
    verify_external: bool,
    snapshots_dir: &std::path::Path,
    width: usize,
) -> bool {
    let Some(op) = view.ops.get(view.selected).cloned() else {
        return false;
    };
    // The second explicit confirmation: `r` on the open warning proceeds.
    if view
        .warning
        .as_ref()
        .is_some_and(|warning| warning.index == view.selected)
    {
        return true;
    }
    match crate::journal::restore::gate(&op, verify_external) {
        crate::journal::restore::Gate::Proceed => true,
        crate::journal::restore::Gate::Warn(drift) => {
            view.preview = None;
            view.warning = Some(UndoWarning {
                index: view.selected,
                lines: undo_warning_lines(&op, &drift, snapshots_dir, width),
            });
            false
        }
    }
}

/// Compose the undo list/preview overlay lines (DC-024): the header (with
/// the key legend), the op list — or the selected op's preview — and the
/// error line under the list. Ops without any snapshot are dimmed
/// "no snapshot" (not restorable); the selected op is reversed. Tail-capped
/// to `capacity` (the newest lines win).
fn undo_view_lines(view: &UndoView, capacity: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        if view.warning.is_some() {
            undo_warning_header()
        } else {
            crate::i18n::ta(
                "app-undo-operation-s-move-enter-preview-r",
                &[("arg1", format!("{}", view.ops.len()))],
            )
        },
        Style::default().add_modifier(Modifier::DIM),
    )];
    if let Some(warning) = &view.warning {
        lines.extend(warning.lines.iter().cloned());
    } else if let Some(preview) = &view.preview {
        lines.extend(preview.iter().cloned());
    } else {
        for (i, op) in view.ops.iter().enumerate() {
            let files = if op.count > 1 {
                crate::i18n::ta("app-saves", &[("arg1", format!("{}", op.count))])
            } else {
                crate::i18n::ta(
                    "app-file",
                    &[
                        ("arg1", format!("{}", op.files.len())),
                        (
                            "arg2",
                            format!("{}", if op.files.len() == 1 { "" } else { "s" }),
                        ),
                    ],
                )
            };
            let mut text = format!("{}. {}  {}  ({files})", i + 1, op.line, op.time);
            if op.author.is_agent() {
                text.push_str("  ⚙");
            }
            if op.partial {
                text.push_str(&crate::i18n::t("app-partial"));
            }
            if !op.has_snapshot() {
                text.push_str(&crate::i18n::t("app-no-snapshot"));
            }
            let style = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else if !op.has_snapshot() {
                Style::default().add_modifier(Modifier::DIM)
            } else {
                Style::default()
            };
            lines.push(Line::styled(text, style));
        }
    }
    if let Some(err) = &view.error {
        lines.push(Line::styled(format!("! {err}"), style_for(TKind::Error)));
    }
    if lines.len() > capacity {
        let skip = lines.len() - capacity;
        lines = lines.split_off(skip);
    }
    lines
}

/// The open fuzzy history picker (`Ctrl+R`, task 019): the journal's
/// entries (newest first), the typed query, the current scope, and the
/// selected row.
#[derive(Debug)]
struct HistoryView {
    /// All loaded entries (newest first).
    all: Vec<crate::history::HistoryEntry>,
    /// The entries visible after scope + query filtering.
    entries: Vec<crate::history::HistoryEntry>,
    /// The typed query (fuzzy).
    query: String,
    /// The current scope (Tab cycles it).
    scope: crate::history::Scope,
    /// The selected row's index.
    selected: usize,
}

impl HistoryView {
    /// Re-apply the scope + query filter, clamping the selection.
    fn refilter(&mut self, cwd: Option<&str>, session: &str) {
        self.entries = crate::history::filter(&self.all, &self.query, self.scope, cwd, session);
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }
}

/// The open reply overlay (BR-017): a scrollable view of a `:`-command's
/// listing (`:notes`, `:memory`, `:skills`). Opened instead of a one-line
/// notice so a long reply is readable in full, stays until the user closes it,
/// and can be scrolled when it outgrows the screen. It owns the keyboard like
/// the other pickers; no key of it reaches the shell.
#[derive(Debug, Clone, Default)]
struct InfoView {
    /// The listing text; wrapped to the pane width at compose time (`\n`
    /// separates sections, so one item per line stays one item per line).
    text: String,
    /// Lines scrolled from the top. The upper clamp is applied at compose
    /// time, where the wrapped line count is known.
    scroll: usize,
}

/// Compose the reply overlay's lines (BR-017): a pinned, dim hint row, then
/// the wrapped listing, scrolled by `view.scroll` and capped to `capacity`.
/// The hint never scrolls away, so the keys are always on screen.
fn info_view_lines(view: &InfoView, width: usize, capacity: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if capacity == 0 {
        return lines;
    }
    lines.push(Line::styled(
        crate::i18n::t("app-info-scroll-hint").to_owned(),
        Style::default().add_modifier(Modifier::DIM),
    ));
    let body_capacity = capacity - 1;
    let body = wrapped_reasoning_lines(&view.text, width);
    let scroll = view.scroll.min(body.len().saturating_sub(body_capacity));
    for text in body.into_iter().skip(scroll).take(body_capacity) {
        lines.push(Line::styled(text, Style::default()));
    }
    lines
}

/// Compose the command palette's overlay lines (task 046): a header, one row
/// per matching command (`keys  help`, the selected row highlighted), and a
/// hint when nothing matches. Rows are truncated, never wrapped.
fn palette_view_lines(
    palette: &crate::input::palette::Palette,
    width: usize,
    capacity: usize,
) -> Vec<Line<'static>> {
    use crate::input::palette::ENTRIES;

    let mut lines = Vec::new();
    let header = if palette.query().is_empty() {
        crate::i18n::t("palette-header")
    } else {
        crate::i18n::ta(
            "palette-header-filter",
            &[("query", palette.query().to_owned())],
        )
    };
    lines.push(Line::styled(
        header,
        Style::default()
            .fg(theme::ansi(15))
            .add_modifier(Modifier::BOLD),
    ));
    if palette.is_empty() {
        lines.push(Line::styled(
            crate::i18n::ta(
                "palette-no-match",
                &[("query", format!("{:?}", palette.query()))],
            ),
            Style::default().fg(theme::ansi(1)),
        ));
        return lines;
    }
    let selected_keys = palette.selected().map(|entry| entry.keys);
    let selected = palette
        .matches()
        .iter()
        .position(|index| ENTRIES.get(*index).map(|e| e.keys) == selected_keys)
        .unwrap_or(0);
    // Keep the selected row visible: a window of `capacity - 2` rows.
    let window = capacity.saturating_sub(2).max(1);
    let first = selected
        .saturating_sub(window / 2)
        .min(palette.len().saturating_sub(window));
    for offset in 0..window {
        let Some(index) = palette.matches().get(first + offset) else {
            break;
        };
        let Some(entry) = ENTRIES.get(*index) else {
            continue;
        };
        let is_selected = first + offset == selected;
        let text = format!(
            "{} {:<22} {}",
            if is_selected { "▸" } else { " " },
            entry.keys,
            crate::input::palette::help_text(entry)
        );
        let text: String = text.chars().take(width).collect();
        let style = if is_selected {
            Style::default()
                .fg(theme::bg())
                .bg(theme::ansi(4))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::ansi(7))
        };
        lines.push(Line::styled(text, style));
    }
    lines.push(Line::styled(
        crate::i18n::t("palette-footer"),
        Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
    ));
    // Pad to the previous frame's height so a narrowed list cannot leave the
    // rows it no longer fills on screen (the overlay paints only what it
    // returns).
    while lines.len() < capacity {
        lines.push(Line::default());
    }
    lines
}

/// Compose the history picker's overlay lines (task 019): the header
/// (scope + legend), one row per entry — `time  cwd  command` with the
/// AI-author mark (`⚙`) and the known exit mark (`✓`/`✗`) — and the
/// "no history yet" notice when the scoped history is empty. Rows are
/// truncated (no wrap) and head-capped to `capacity` (the newest rows win).
fn history_view_lines(view: &HistoryView, width: usize, capacity: usize) -> Vec<Line<'static>> {
    let home = dirs::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        crate::i18n::ta(
            "app-history-of-tab-scope-enter-insert-alt",
            &[
                ("arg1", format!("{}", view.scope.label())),
                ("arg2", format!("{}", view.entries.len())),
                ("arg3", format!("{}", view.all.len())),
            ],
        ),
        Style::default().add_modifier(Modifier::DIM),
    )];
    if view.entries.is_empty() {
        lines.push(Line::styled(
            crate::i18n::t("app-no-history-yet"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    } else {
        for (i, entry) in view.entries.iter().enumerate() {
            let base = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            let dim = base.add_modifier(Modifier::DIM);
            let cwd = entry
                .cwd
                .as_deref()
                .map(|c| crate::history::shorten_cwd(c, &home, 24))
                .unwrap_or_else(|| "—".to_owned());
            let marks_len = (entry.author.is_agent()) as usize + entry.exit.is_some() as usize;
            // Room left for the command: header parts + marks + one cell of
            // slack. Truncated with an ellipsis (head kept), never wrapped.
            let room = width.saturating_sub(
                entry.time.chars().count() + 2 + cwd.chars().count() + 2 + marks_len * 2 + 1,
            );
            let cmd = if entry.line.chars().count() > room {
                let head: String = entry.line.chars().take(room.saturating_sub(1)).collect();
                format!("{head}…")
            } else {
                entry.line.clone()
            };
            let mut spans = vec![
                Span::styled(entry.time.clone(), dim),
                Span::styled("  ", base),
                Span::styled(cwd, dim),
                Span::styled("  ", base),
                Span::styled(cmd, base),
            ];
            if entry.author.is_agent() {
                spans.push(Span::styled(" ⚙", dim));
            }
            match entry.exit {
                Some(true) => spans.push(Span::styled(" ✓", base.fg(theme::ansi(2)))),
                Some(false) => spans.push(Span::styled(" ✗", base.fg(theme::ansi(1)))),
                None => {}
            }
            lines.push(Line::from(spans));
        }
    }
    if lines.len() > capacity {
        lines.truncate(capacity);
    }
    lines
}

/// The open session picker (`:resume`, task 020): the saved conversations
/// (file mtime, newest first), the typed query, the filtered row indices,
/// and the selected row.
#[derive(Debug)]
struct ResumeView {
    /// All loaded sessions (newest first).
    all: Vec<crate::ai::persistence::SessionListItem>,
    /// The indices into `all` visible after the query filter.
    entries: Vec<usize>,
    /// The typed query (fuzzy, against the title and the cwd).
    query: String,
    /// The selected row's index into `entries`.
    selected: usize,
}

/// The session picker's fuzzy filter (task 020): every session whose
/// title *or* cwd scores against the query (the history picker's fuzzy
/// scorer; the better of the two scores wins), sorted by score — ties keep
/// the mtime order (newest first). An empty query shows everything,
/// newest first.
#[must_use]
fn filter_resume_entries(
    all: &[crate::ai::persistence::SessionListItem],
    query: &str,
) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..all.len()).collect();
    }
    let mut scored: Vec<(u32, usize)> = Vec::new();
    for (i, item) in all.iter().enumerate() {
        let title = crate::history::score(query, &item.record.title);
        let cwd = item
            .record
            .cwd
            .as_deref()
            .and_then(|cwd| crate::history::score(query, cwd));
        if let Some(score) = Option::max(title, cwd) {
            scored.push((score, i));
        }
    }
    // Stable: score ties keep the mtime-descending order.
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, i)| i).collect()
}

/// Compose the session picker's overlay lines (task 020): the header
/// (count + legend), one row per session — `HH:MM  ~/cwd  "title"  N
/// turns` plus the read-only mark (`RO`) — truncated (no wrap) and
/// head-capped to `capacity` (the newest rows win).
fn resume_view_lines(view: &ResumeView, width: usize, capacity: usize) -> Vec<Line<'static>> {
    let home = dirs::home_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut lines: Vec<Line<'static>> = vec![Line::styled(
        crate::i18n::ta(
            "app-sessions-type-to-filter-move-enter-resume",
            &[("arg1", format!("{}", view.entries.len()))],
        ),
        Style::default().add_modifier(Modifier::DIM),
    )];
    if view.entries.is_empty() {
        lines.push(Line::styled(
            crate::i18n::t("app-no-matching-sessions"),
            Style::default().add_modifier(Modifier::DIM),
        ));
    } else {
        for (i, &idx) in view.entries.iter().enumerate() {
            let record = &view.all[idx].record;
            let base = if i == view.selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            let dim = base.add_modifier(Modifier::DIM);
            let time = view.all[idx]
                .mtime
                .map(|t| t.format("%H:%M").to_string())
                .unwrap_or_else(|| "—".to_owned());
            let cwd = record
                .cwd
                .as_deref()
                .map(|c| crate::history::shorten_cwd(c, &home, 24))
                .unwrap_or_else(|| "—".to_owned());
            // Turns = user messages (each one is a user turn).
            let turns = record
                .messages
                .iter()
                .filter(|m| m.role == crate::llm::ChatRole::User)
                .count();
            let turns_text = crate::i18n::ta(
                "app-turns-turn",
                &[
                    ("turns", format!("{turns}")),
                    ("arg1", format!("{}", if turns == 1 { "" } else { "s" })),
                ],
            );
            let ro_len = if record.read_only { 3 } else { 0 }; // " RO"
                                                               // Room left for the quoted title: header parts + marks + one
                                                               // cell of slack. Truncated with an ellipsis (head kept), never
                                                               // wrapped.
            let room = width.saturating_sub(
                time.chars().count()
                    + 2
                    + cwd.chars().count()
                    + 2
                    + 2
                    + turns_text.chars().count()
                    + 2
                    + ro_len
                    + 1,
            );
            let quoted = format!("\"{}\"", record.title);
            let title = if quoted.chars().count() > room {
                let head: String = quoted.chars().take(room.saturating_sub(1)).collect();
                format!("{head}…")
            } else {
                quoted
            };
            let mut spans = vec![
                Span::styled(time, dim),
                Span::styled("  ", base),
                Span::styled(cwd, dim),
                Span::styled("  ", base),
                Span::styled(title, base),
                Span::styled(format!("  {turns_text}"), dim),
            ];
            if record.read_only {
                spans.push(Span::styled(" RO", dim));
            }
            lines.push(Line::from(spans));
        }
    }
    if lines.len() > capacity {
        lines.truncate(capacity);
    }
    lines
}

/// The dim scrollback banner committed when a session is resumed (task
/// 020).
#[must_use]
fn resume_banner(time: &str, messages: usize) -> String {
    crate::i18n::ta(
        "app-resumed-session-from-time-messages-messages",
        &[
            ("time", format!("{time}")),
            ("messages", format!("{messages}")),
        ],
    )
}

/// Drop the oldest tool steps so the transcript holds at most
/// [`MAX_ACTIVITY`] of them.
fn trim_activity(activity: &mut Vec<ActivityEntry>) {
    while activity.len() > MAX_ACTIVITY {
        activity.remove(0);
    }
}

/// Which way an ↑/↓ recall step moves (BR-016).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecallDir {
    /// ↑: toward older entries.
    Back,
    /// ↓: toward newer entries, and back to the stashed line.
    Forward,
}

/// Append `line` to a recall list (BR-016), collapsing a consecutive duplicate
/// and bounding the length to [`RECALL_MAX`] (oldest dropped). Pure, so the
/// journal seed and the live append cannot drift.
fn recall_push(list: &mut Vec<String>, line: &str) {
    if line.is_empty() || list.last().map(String::as_str) == Some(line) {
        return;
    }
    list.push(line.to_owned());
    if list.len() > RECALL_MAX {
        list.remove(0);
    }
}

/// One ↑/↓ step over the recall list (BR-016). Pure, so the readline-like
/// behaviour is unit-testable without an `App` or a PTY.
///
/// `history` is oldest-first. Returns the new cursor and the line to place in
/// the shell (`None` = no change: an empty history, or ↑ already at the oldest
/// entry). On ↑ from `None` the browse begins at the newest entry; on ↓ past
/// the newest it ends and `stash` — the line that was there when the browse
/// began — comes back.
fn recall_step(
    history: &[String],
    cursor: Option<usize>,
    stash: &str,
    dir: RecallDir,
) -> (Option<usize>, Option<String>) {
    if history.is_empty() {
        return (cursor, None);
    }
    match dir {
        RecallDir::Back => match cursor {
            None => {
                let last = history.len() - 1;
                (Some(last), Some(history[last].clone()))
            }
            Some(0) => (Some(0), None),
            Some(i) => (Some(i - 1), Some(history[i - 1].clone())),
        },
        RecallDir::Forward => match cursor {
            None => (None, None),
            Some(i) if i + 1 < history.len() => (Some(i + 1), Some(history[i + 1].clone())),
            Some(_) => (None, Some(stash.to_owned())),
        },
    }
}

/// A completed compaction, rendered in the turn transcript (task 022,
/// DC-029): the one-line `┆ context compacted …` marker, with the full
/// summary expandable (Tab — the same interaction as the reasoning
/// collapse).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompactionNote {
    /// The token total before the compaction.
    before: usize,
    /// The token total after the compaction.
    after: usize,
    /// The full summary (its first non-empty line is the gist).
    summary: String,
    /// Whether the full summary is currently shown (Tab toggles).
    expanded: bool,
}

impl CompactionNote {
    /// The one-line transcript form (task 022 requirement 2).
    #[must_use]
    fn line(&self) -> String {
        crate::agent::compaction::compact_line_text(self.before, self.after, &self.summary)
    }
}

/// Apply one agent event to the running turn's transcript state (the pure
/// core of the inline overlay and the end-of-turn commit).
///
/// A reasoning delta marks the turn as having reasoned (the `> Reasoning…`
/// marker) and accumulates the streamed text (shown when the marker is
/// uncollapsed with Tab); a tool start pushes an activity entry; a tool
/// finish completes it (status); a notice is appended; content deltas extend
/// the answer — and the answer's block context (task 125), which is what lets
/// the live overlay's bounded window keep the styling of a construct that
/// opened above its cut. The context is fed here, on the delta, so the frame
/// never scans the answer (the performance budget is a hard constraint).
/// A compaction event (task 022) sets the compaction note. Approval and
/// `Finished` events are handled on the turn itself, not here.
// The turn's fields are passed separately so this pure core is unit-testable
// without an `App` (and without a PTY); the context is one more of them.
#[allow(clippy::too_many_arguments)]
fn apply_event_to_turn(
    answer: &mut String,
    context: &mut crate::ai::markdown::BlockContext,
    reasoning: &mut bool,
    reasoning_text: &mut String,
    activity: &mut Vec<ActivityEntry>,
    notes: &mut Vec<String>,
    compaction: &mut Option<CompactionNote>,
    event: AgentEvent,
) {
    match event {
        AgentEvent::ReasoningDelta(text) => {
            *reasoning = true;
            reasoning_text.push_str(&text);
        }
        AgentEvent::ContentDelta(text) => {
            context.feed(&text);
            answer.push_str(&text);
        }
        AgentEvent::ToolStarted {
            call_id, display, ..
        } => {
            activity.push(ActivityEntry {
                call_id,
                display,
                ok: None,
                auto: false,
                afk_auto: false,
            });
            trim_activity(activity);
        }
        AgentEvent::ToolFinished { call_id, ok, .. } => {
            // The most recent step with this call id (tool ids are run-unique,
            // so the first match would do too).
            if let Some(pos) = activity.iter().rposition(|e| e.call_id == call_id) {
                activity[pos].ok = Some(ok);
            }
        }
        AgentEvent::Notice(text) => {
            notes.push(text);
        }
        AgentEvent::Compacted {
            before,
            after,
            summary,
        } => {
            *compaction = Some(CompactionNote {
                before,
                after,
                summary,
                expanded: false,
            });
        }
        AgentEvent::ApprovalRequested { .. } | AgentEvent::Finished { .. } => {}
        // The UI action (task 084) is the turn's, not the transcript's: it is
        // recorded in `apply_turn_event` and applied in `end_turn`.
        AgentEvent::AppActionRequested { .. } => {}
        // A running command (task 111) is the turn's, not the transcript's:
        // it is recorded on the turn in `apply_turn_event`.
        AgentEvent::CommandStarted { .. } => {}
    }
}

/// The transcript's head lines, in display order: the user's prompt (if
/// non-empty), the reasoning marker (if any), one line per tool step, one
/// line per notice. When the step list is at its cap ([`MAX_ACTIVITY`]) a dim
/// `… (truncated)` marker leads the steps, so a shortened list is never
/// silent (task 106, defect F). The model's answer is rendered separately as
/// markdown (see [`crate::ai::markdown`]) and the error line comes after it
/// (see [`tail_line`]).
///
/// The lines are plain text at their natural width; the shared, width-aware
/// composer [`compose_turn_head`] is what wraps them to a surface's width
/// (DC-091).
///
/// `frame` is the turn's current spinner frame (task 105): while a step is
/// running, the *last* running step's leading glyph shows
/// `SPINNER_FRAMES[frame % 10]` instead of the static `>`, and the trailing
/// `…` mark stays — the glyph is the animation, the mark is the state.
/// `None` renders every glyph static: the commit path and the committed
/// panel turns pass it, so the scrollback never carries a stray spinner
/// frame (a step stopped mid-flight commits as `> …`, deterministic).
///
/// `running` (task 111, DC-094): the commands the turn started that are
/// still running. A step with a matching running command shows its process
/// id and elapsed time — `> ran: sleep 45 (pid 2026…-e2cdfd, 12s)` — so the
/// user sees what a stop will cancel.
#[must_use]
fn head_lines(
    prompt: &str,
    reasoning: bool,
    activity: &[ActivityEntry],
    notes: &[String],
    frame: Option<usize>,
    running: &[RunningCommand],
) -> Vec<TLine> {
    let mut lines = Vec::new();
    if !prompt.is_empty() {
        lines.push(TLine {
            text: format!("> {prompt}"),
            kind: TKind::Prompt,
        });
    }
    if reasoning {
        lines.push(TLine {
            text: crate::i18n::t("app-reasoning").to_owned(),
            kind: TKind::Reasoning,
        });
    }
    // Only the last running step animates (task 105): the head is
    // chronological, so two spinners would read as two running commands. An
    // earlier `ok: None` left behind by a bug still reads as running — its
    // static `>` glyph keeps the `…` mark — just without the spin.
    if activity.len() >= MAX_ACTIVITY {
        // The step list was capped ([`MAX_ACTIVITY`]): older steps were
        // dropped, so say so rather than showing a silently shortened list
        // (defect F).
        lines.push(TLine {
            text: format!("· {}", truncated_marker()),
            kind: TKind::Notice,
        });
    }
    let spinning = frame.and_then(|frame| {
        activity
            .iter()
            .rposition(|step| step.ok.is_none())
            .map(|idx| (idx, frame % SPINNER_FRAMES.len()))
    });
    for (idx, step) in activity.iter().enumerate() {
        let (mark, kind) = match step.ok {
            Some(true) => ("✓", TKind::ToolOk),
            Some(false) => ("✗", TKind::ToolFail),
            None => ("…", TKind::ToolRun),
        };
        // One tag at most: the trust auto-approval wins the display slot
        // (it is the rarer, more noteworthy case).
        let auto_tag = if step.auto {
            auto_tag()
        } else if step.afk_auto {
            afk_tag()
        } else {
            String::new()
        };
        let glyph = match spinning {
            Some((spin_idx, f)) if spin_idx == idx => SPINNER_FRAMES[f],
            _ => ">",
        };
        // A step with a running command shows its id and elapsed time
        // (task 111): the cancel target, in the line the user reads.
        let running_tag = running
            .iter()
            .find(|command| command.call_id == step.call_id)
            .map(|command| {
                format!(
                    " (pid {}, {}s)",
                    command.process_id,
                    command.started_at.elapsed().as_secs()
                )
            })
            .unwrap_or_default();
        lines.push(TLine {
            text: format!("{glyph} {} {mark}{auto_tag}{running_tag}", step.display),
            kind,
        });
    }
    for note in notes {
        lines.push(TLine {
            text: format!("· {note}"),
            kind: TKind::Notice,
        });
    }
    lines
}

/// Whether the turn's reasoning line should animate the spinner: true while
/// the turn has produced nothing visible yet — no streamed answer, no tool
/// step (running or finished), no pending approval, and not finished. The
/// moment any of those appears it has its own indicator, so the spinner stops.
#[must_use]
fn turn_spinner_pending(turn: &ActiveTurn) -> bool {
    turn.reason.is_none()
        && turn.answer.is_empty()
        && turn.approval_pending.is_none()
        && !turn.activity.iter().any(|step| step.ok.is_none())
}

/// Whether the turn is waiting on a running command (task 105): true while
/// at least one tool step is still in flight (`ok == None`). The two
/// spinner states are disjoint — `turn_spinner_pending` is *waiting on the
/// model* (nothing visible yet), this is *waiting on a command* (a step has
/// started and reads as alive). An unanswered approval is not "running"
/// (it waits for the user), so it counts as neither.
#[must_use]
fn turn_step_pending(turn: &ActiveTurn) -> bool {
    turn.approval_pending.is_none() && turn.activity.iter().any(|step| step.ok.is_none())
}

/// Whether the shared spinner clock should run for this turn (task 105):
/// while the reasoning line is animating *or* a command step is running.
/// One clock ([`SPINNER_TICK`]), two states — the mid-loop tick advances
/// `spinner_frame` and repaints while this holds, and the loop returns to
/// `POLL_TIMEOUT` (idle stays idle) the moment both are false.
#[must_use]
fn turn_spinner_running(turn: &ActiveTurn) -> bool {
    turn_spinner_pending(turn) || turn_step_pending(turn)
}

/// The animated reasoning marker line: `> Reasoning <spinner frame>`. The
/// frame index cycles modulo [`SPINNER_FRAMES`].
#[must_use]
fn reasoning_head_line(frame: usize) -> TLine {
    TLine {
        text: crate::i18n::ta(
            "app-reasoning-2",
            &[(
                "arg1",
                format!("{}", SPINNER_FRAMES[frame % SPINNER_FRAMES.len()]),
            )],
        ),
        kind: TKind::Reasoning,
    }
}

/// Greedy word-wrap `text` into lines of at most `width` display characters,
/// honoring explicit line breaks. Used for the uncollapsed reasoning stream
/// (Tab during a turn).
fn wrapped_reasoning_lines(text: &str, width: usize) -> Vec<String> {
    let max = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        let mut current_len = 0usize;
        for word in paragraph.split_whitespace() {
            let word_len = word.chars().count();
            if current_len > 0 && current_len + 1 + word_len > max {
                out.push(std::mem::take(&mut current));
                current_len = 0;
            }
            if current_len > 0 {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(word);
            current_len += word_len;
        }
        out.push(current);
    }
    out
}

/// Word-wrap one possibly ANSI-styled line into lines of at most `width`
/// visible characters, breaking at spaces. Escape sequences count as zero
/// width and are kept in place; a line that already fits is returned
/// unchanged (byte-exact). A word longer than the width overflows alone
/// (the VT hard-wraps it — nothing is lost).
fn wrap_ansi_line(line: &str, width: usize) -> Vec<String> {
    let max = width.max(1);
    if display_len(line) <= max {
        return vec![line.to_owned()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    let mut word = String::new();
    let mut word_len = 0usize;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            // An escape sequence is zero-width and never a word break: keep
            // it attached to the current word so its styling survives the
            // wrap. Only SGR/CSI and OSC-shaped sequences are produced by
            // the markdown renderer; anything else degrades to ESC + one
            // char, which is harmless in the VT stream.
            word.push(c);
            if let Some(seq) = consume_escape(&mut it) {
                word.push_str(&seq);
            }
            continue;
        }
        if c == ' ' || c == '\t' {
            flush_wrapped_word(
                &mut word,
                &mut word_len,
                &mut current,
                &mut current_len,
                &mut out,
                max,
            );
        } else {
            word.push(c);
            word_len += 1;
        }
    }
    flush_wrapped_word(
        &mut word,
        &mut word_len,
        &mut current,
        &mut current_len,
        &mut out,
        max,
    );
    out.push(current);
    out
}

/// Remove ANSI escape sequences while preserving non-ASCII text (the
/// `seam::strip_ansi` helper keeps ASCII bytes only, which would drop
/// non-ASCII prompt characters).
fn strip_ansi_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let _ = consume_escape(&mut it);
        } else {
            out.push(c);
        }
    }
    out
}

/// The visible character count of a line (ANSI escapes are zero-width,
/// non-ASCII characters count once — unlike `seam::strip_ansi`, which keeps
/// only ASCII bytes).
fn display_len(line: &str) -> usize {
    let mut n = 0usize;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            let _ = consume_escape(&mut it);
        } else {
            n += 1;
        }
    }
    n
}

/// Consume one escape sequence (the leading ESC already consumed) and
/// return its text, or `None` at the end of the line. Handles CSI (`ESC [`,
/// up to a final byte `@`..=`~`), OSC (`ESC ]`, up to BEL or ST) and any
/// other one-character escape.
fn consume_escape(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut seq = String::new();
    match it.next()? {
        '[' => {
            seq.push('[');
            for f in it.by_ref() {
                seq.push(f);
                if ('@'..='~').contains(&f) {
                    break;
                }
            }
        }
        ']' => {
            seq.push(']');
            while let Some(f) = it.next() {
                seq.push(f);
                if f == '\x07' {
                    break;
                }
                if f == '\x1b' && it.peek() == Some(&'\\') {
                    seq.push('\\');
                    it.next();
                    break;
                }
            }
        }
        f => seq.push(f),
    }
    Some(seq)
}

/// Append the pending word to the current wrapped row, starting a new row
/// when it no longer fits (a single space joins words on a row).
fn flush_wrapped_word(
    word: &mut String,
    word_len: &mut usize,
    current: &mut String,
    current_len: &mut usize,
    out: &mut Vec<String>,
    max: usize,
) {
    if word.is_empty() {
        return;
    }
    if *current_len > 0 && *current_len + 1 + *word_len > max {
        out.push(std::mem::take(current));
        *current_len = 0;
    }
    if *current_len > 0 {
        current.push(' ');
        *current_len += 1;
    }
    current.push_str(word);
    *current_len += *word_len;
    word.clear();
    *word_len = 0;
}

/// The human-readable error message of a failed turn, if the reason is
/// [`FinishReason::Error`]. The pure derivation shared by the overlay and the
/// committed transcript, so both always agree on what the error line is.
#[must_use]
fn error_of(reason: Option<&FinishReason>) -> Option<&str> {
    match reason {
        Some(FinishReason::Error(message)) => Some(message.as_str()),
        _ => None,
    }
}

/// Write `text` to the host clipboard through OSC 52 (task 088, DC-075) — the
/// same payload `:export clip` has always used, so Basher needs no `pbcopy`
/// and copy works over SSH and in terminals that only accept the escape.
///
/// The escape goes to the app's own stdout (the terminal that owns the
/// clipboard) — never to the PTY master (that is the shell's stdin). `Err`
/// carries the reason: an oversized payload, or a failed write.
fn write_clipboard(text: &str) -> Result<(), String> {
    let Some(payload) = crate::export::osc52_clipboard(text) else {
        return Err(crate::i18n::ta(
            "app-too-large-for-the-clipboard-kb-use",
            &[("arg1", format!("{}", text.len() / 1024))],
        ));
    };
    use std::io::Write as _;
    let mut stdout = std::io::stdout();
    stdout
        .write_all(payload.as_bytes())
        .and_then(|_| stdout.flush())
        .map_err(|err| {
            crate::i18n::ta(
                "app-clipboard-write-failed-err",
                &[("err", format!("{err}"))],
            )
        })
}

/// The last `n` raw lines of `text` (cut at a newline). Wrapping plain text
/// is line-independent, so the tail of the wrap equals the wrap of the tail —
/// bounding the per-frame cost of the uncollapsed reasoning view while the
/// streamed text grows.
#[must_use]
fn last_raw_lines(text: &str, n: usize) -> &str {
    let count = text.bytes().filter(|&b| b == b'\n').count();
    if count < n {
        return text;
    }
    // Skip past the first `count - n + 1` newlines: `n` lines remain.
    let skip = count - n + 1;
    let mut seen = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen == skip {
                return &text[i + 1..];
            }
        }
    }
    text
}

/// The transcript's tail line: the `> error: …` line of a failed turn (shown
/// after the model's answer), if any.
#[must_use]
fn tail_line(error: Option<&str>) -> Option<TLine> {
    error.map(|err| TLine {
        text: crate::i18n::ta("app-error-err", &[("err", format!("{err}"))]),
        kind: TKind::Error,
    })
}

/// The transcript's closing line for a user stop (task 086, DC-073): dim, so a
/// stopped answer is never mistaken for a finished one. Before this, a stop
/// left no trace at all — the owner read that as "the AI was aborted".
#[must_use]
fn stopped_line(reason: Option<&FinishReason>) -> Option<TLine> {
    matches!(reason, Some(FinishReason::Stopped)).then(|| TLine {
        text: crate::i18n::t("app-stopped").to_owned(),
        kind: TKind::Notice,
    })
}

/// The dim tag appended to a step that was auto-approved by a session trust
/// rule (task 021); the overlay renders it as its own dim span.
fn auto_tag() -> String {
    crate::i18n::t("app-auto-approved")
}

/// The dim tag appended to a read-only command auto-run by AFK mode
/// (task 025, DC-030); rendered like [`AUTO_TAG`].
fn afk_tag() -> String {
    crate::i18n::t("app-auto")
}

/// The prompt marker's AUTO prefix (task 109, DC-096): the `>` of the prompt
/// and lane lines is preceded by this, so a turn that runs without prompts is
/// unmistakable in the transcript itself. Deliberately the same glyph family
/// as [`AUTO_TAG`]'s `⚙` and the strip's `⚠`.
const GO_MARKER: &str = "⚡";

/// The dim style of the auto-approval tag (and the describe line).
#[must_use]
fn auto_tag_style() -> Style {
    Style::default()
        .fg(theme::ansi(8))
        .add_modifier(Modifier::DIM)
}

/// Render one transcript head line as an overlay line. A trailing
/// [`AUTO_TAG`] or [`AFK_TAG`] becomes its own dim span; everything else
/// keeps the line's base style.
#[must_use]
fn head_line_to_line(t: &TLine) -> Line<'static> {
    // A line carries at most one tag; the trust tag is checked first (it is
    // the longer of the two, so it can never be a suffix of the AFK one).
    let tag = t
        .text
        .rfind(&auto_tag())
        .map(|_| auto_tag())
        .or_else(|| t.text.rfind(&afk_tag()).map(|_| afk_tag()));
    let Some(tag) = tag else {
        return Line::styled(t.text.clone(), style_for(t.kind));
    };
    let pos = t.text.len() - tag.len();
    let (head, _) = t.text.split_at(pos);
    Line::from(vec![
        Span::styled(head.to_owned(), style_for(t.kind)),
        Span::styled(tag.to_owned(), auto_tag_style()),
    ])
}

/// The approval line's marker while the gate is answerable (DC-028).
fn approval_marker() -> String {
    crate::i18n::t("app-allow-y-n-d-a")
}

/// The approval line's marker while the gate is *deferred* (task 108,
/// DC-093): a program or a full-screen app owns the tty, so the prompt is
/// queued — the key set is never advertised where it cannot reach the gate.
fn approval_deferred_marker() -> String {
    crate::i18n::t("app-approval-waits-for-the-program-to-exit")
}

/// The inline approval prompt as styled spans (task 021): the reverse-video
/// base with the command's dangerous tokens (the [`crate::agent::is_destructive`]
/// set) in red.
///
/// `deferred` (task 108, DC-093) swaps the answerable marker for the queued
/// one and drops the reverse video: a prompt that cannot be answered must not
/// look like one that can.
#[must_use]
fn approval_line(command: &str, deferred: bool) -> Line<'static> {
    let base = if deferred {
        Style::default()
            .fg(theme::ansi(3))
            .add_modifier(Modifier::DIM)
    } else {
        Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED)
    };
    let danger = if deferred {
        base.bold()
    } else {
        Style::default()
            .fg(theme::ansi(1))
            .add_modifier(Modifier::REVERSED)
            .bold()
    };
    let dangers = crate::agent::danger_tokens(command);
    let marker = if deferred {
        approval_deferred_marker()
    } else {
        approval_marker()
    };
    let mut spans = vec![Span::styled(marker.to_owned(), base)];
    let mut rest = command;
    while !rest.is_empty() {
        let Some(token) = rest.split_whitespace().next() else {
            break;
        };
        let style = if dangers.iter().any(|d| d == token) {
            danger
        } else {
            base
        };
        spans.push(Span::styled(token.to_owned(), style));
        let after = &rest[token.len()..];
        let ws_len = after.chars().take_while(|c| c.is_whitespace()).count();
        if ws_len > 0 {
            spans.push(Span::styled(
                after.chars().take(ws_len).collect::<String>(),
                base,
            ));
            rest = &after[ws_len..];
        } else {
            rest = after;
        }
    }
    Line::from(spans)
}

// ---------------------------------------------------------------------------
// The shared, width-aware head composer (task 106, DC-091)
//
// One invariant holds the panel's rendering together: **every composed line
// fits its target width**. Before this, only the answer body was width-aware —
// every head line (`> {prompt}`, `> ran: {command}`, `· {note}`) and the
// approval line were emitted at natural width and painted by a `Paragraph`
// without `.wrap()`, so anything wider than the panel was silently clipped at
// the right edge. The worst case was the approval prompt: the command you were
// being asked to approve lost its tail.
//
// The fix is structural, not a call site at a time: `compose_turn_head` (the
// prompt, the reasoning marker, the steps, the notices) and
// `compose_gate_lines` (the describe row and the approval line) are the *one*
// composer the inline overlay, the side panel and the commit path share, and
// they wrap every line with a hanging indent under its marker. Head content is
// never elided — the owner's decision was wrapping, not ellipsis — so the
// approval command is fully readable however long it is. A `debug_assert!` in
// the compose path checks the invariant for every line.
// ---------------------------------------------------------------------------

/// The display-cell width of one character (East-Asian wide characters and
/// emoji take two cells, combining marks zero) — the unit every width check
/// and the panel's selection use (DC-091).
#[must_use]
fn cell_width(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// The display-cell width of a plain string.
#[must_use]
fn str_cells(text: &str) -> usize {
    text.chars().map(cell_width).sum()
}

/// The display-cell width of a transcript line (all its spans, in order).
#[must_use]
fn line_display_width(line: &Line<'_>) -> usize {
    line_chars(line).map(cell_width).sum()
}

/// A composed line's plain text (all its spans, in order) — the commit path's
/// view of a head line.
#[must_use]
fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// Group per-cell `(char, style)` runs into spans, merging neighbours with an
/// equal style so a wrap does not fragment a styled run per character.
#[must_use]
fn cells_to_spans(cells: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in cells {
        match spans.last_mut() {
            Some(last) if last.style == *style => last.content.to_mut().push(*ch),
            _ => spans.push(Span::styled(ch.to_string(), *style)),
        }
    }
    spans
}

/// Wrap one composed head/gate line to `width` display cells with a hanging
/// indent (DC-091): the line's first `indent` cells (its marker) stay on the
/// first row and every continuation row is prefixed with `indent` spaces, so
/// the text aligns under the marker and **no cell is ever elided**. Words
/// break at spaces; a word longer than a row is hard-broken. The marker cells
/// keep their own style, so the approval line keeps its reverse-video base and
/// its red danger tokens.
#[must_use]
fn wrap_head_line(line: Line<'static>, indent: usize, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    // Reserve at least two cells for the body on every row: a hanging indent
    // wider than that leaves no room for a two-cell glyph, which cannot be
    // split across rows.
    let indent = indent.min(width.saturating_sub(2));
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|span| {
            let style = span.style;
            span.content.chars().map(move |ch| (ch, style))
        })
        .collect();
    let split = indent.min(cells.len());
    let (marker, body) = cells.split_at(split);
    let body_width = width - indent;
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut row: Vec<(char, Style)> = Vec::new();
    let mut row_width = 0usize;
    let mut index = 0usize;
    while index < body.len() {
        let mut spaces = 0usize;
        while index < body.len() && body[index].0 == ' ' {
            spaces += 1;
            index += 1;
        }
        let start = index;
        while index < body.len() && body[index].0 != ' ' {
            index += 1;
        }
        let word = &body[start..index];
        if word.is_empty() {
            // A trailing run of spaces: layout, not content — dropped.
            break;
        }
        let word_width: usize = word.iter().map(|(ch, _)| cell_width(*ch)).sum();
        if row_width > 0 && row_width + spaces + word_width > body_width {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        if row_width > 0 {
            for _ in 0..spaces {
                if row_width >= body_width {
                    break;
                }
                row.push((' ', Style::default()));
                row_width += 1;
            }
        }
        for (ch, style) in word {
            let w = cell_width(*ch);
            if row_width > 0 && row_width + w > body_width {
                rows.push(std::mem::take(&mut row));
                row_width = 0;
            }
            row.push((*ch, *style));
            row_width += w;
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, cells)| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if i == 0 {
                spans.extend(cells_to_spans(marker));
            } else if indent > 0 {
                spans.push(Span::raw(" ".repeat(indent)));
            }
            spans.extend(cells_to_spans(&cells));
            Line::from(spans)
        })
        .collect()
}

/// The render-relevant head of a live or committed turn, fed to the one
/// shared composer (DC-091) so the inline overlay, the side panel and the
/// commit path cannot drift (DC-045/DC-019).
struct TurnHead<'a> {
    /// The user's prompt (`""` when there is none).
    prompt: &'a str,
    /// Whether the turn produced reasoning (the `> Reasoning…` marker).
    reasoning: bool,
    /// The tool steps, in event order.
    activity: &'a [ActivityEntry],
    /// The inline loop notices.
    notes: &'a [String],
    /// The live turn's spinner frame (task 105); `None` renders every glyph
    /// static (the commit path and the committed panel turns).
    frame: Option<usize>,
    /// Whether the marker shows its spinner (the turn has produced nothing
    /// visible yet).
    spinner_pending: bool,
    /// The streamed reasoning to show, already cut to the caller's tail bound
    /// (`""` when the marker is collapsed).
    reasoning_stream: &'a str,
    /// The commands the turn started that are still running (task 111,
    /// DC-094): their steps show `(pid …, …s)`. Empty on the commit path —
    /// by then every command has finished, been killed, or been reported.
    running: &'a [RunningCommand],
    /// The human lane's live line, already display-composed (the cursor mark
    /// included), or `""` when the lane is empty (task 110, DC-095). It is
    /// painted directly under the prompt — the user's own words, wrapping
    /// rather than eliding (requirement 9).
    lane: &'a str,
    /// The queued assistant lines, in order (task 110): one `> queued: …`
    /// row each, directly under the lane.
    queued: &'a [String],
    /// AUTO is on (task 109, DC-096): the prompt's `>` marker and the lane's
    /// `you:` marker become the loud `⚡` form, so a turn that is running
    /// without prompts is unmistakable in the transcript itself.
    go: bool,
}

impl<'a> TurnHead<'a> {
    /// A static head with no reasoning stream — the commit path and the
    /// committed panel turns (deterministic, no spinner frame).
    fn static_head(
        prompt: &'a str,
        reasoning: bool,
        activity: &'a [ActivityEntry],
        notes: &'a [String],
    ) -> Self {
        Self {
            prompt,
            reasoning,
            activity,
            notes,
            frame: None,
            spinner_pending: false,
            reasoning_stream: "",
            running: &[],
            // The commit path never carries the lane (task 110, DC-095): the
            // lane's text stays in the lane, and the committed transcript is
            // exactly what it was before the lane existed (requirement 7).
            lane: "",
            queued: &[],
            // The commit path never carries AUTO (task 109, DC-096): the
            // committed transcript is exactly what it was before the mode
            // existed, byte for byte.
            go: false,
        }
    }
}

/// The one width-aware head composer (DC-091): the turn's head lines — the
/// prompt, the reasoning marker (with its uncollapsed stream), the tool steps
/// and the notices — wrapped to `width` with a hanging indent under each
/// marker. Returns the lines and the row of the live `> Reasoning…` marker
/// within them (the click target, DC-060).
#[must_use]
fn compose_turn_head(width: usize, head: &TurnHead<'_>) -> (Vec<Line<'static>>, Option<usize>) {
    let mut tl = head_lines(
        head.prompt,
        head.reasoning,
        head.activity,
        head.notes,
        head.frame,
        head.running,
    );
    // The human lane (task 110, DC-095): the user's own live line and the
    // queued prompts ride directly under the prompt, so the transcript reads
    // `> you: git status▌` where the user is typing. Spliced *before* the
    // marker arithmetic below, so the reasoning row stays correct.
    if !head.lane.is_empty() || !head.queued.is_empty() {
        let at = usize::from(tl.first().is_some_and(|line| line.kind == TKind::Prompt));
        tl.splice(at..at, lane_head_lines(head.lane, head.queued, head.go));
    }
    // AUTO (task 109, DC-096): the prompt marker changes while the mode is
    // on, so a turn running with no prompts says so on its own first line —
    // in the live overlay, in the side panel, and in the transcript the user
    // scrolls back through. The glyph rides *after* the two-character `> `
    // marker, because the wrapper splits the marker off by character count
    // (a wide glyph in the marker itself would break the fit invariant).
    if head.go {
        if let Some(line) = tl.first_mut() {
            if line.kind == TKind::Prompt {
                line.text = format!("> {GO_MARKER}{}", &line.text[1..]);
            }
        }
    }
    let marker_pos = tl.iter().position(|l| l.kind == TKind::Reasoning);
    if let Some(marker) = tl.iter_mut().find(|l| l.kind == TKind::Reasoning) {
        if head.spinner_pending {
            *marker = reasoning_head_line(head.frame.unwrap_or(0));
        }
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut marker_row: Option<usize> = None;
    for (i, t) in tl.iter().enumerate() {
        if Some(i) == marker_pos {
            marker_row = Some(out.len());
        }
        out.extend(wrap_head_line(head_line_to_line(t), HEAD_INDENT, width));
    }
    // The uncollapsed reasoning stream rides directly below its marker.
    if let Some(row) = marker_row {
        if !head.reasoning_stream.is_empty() {
            let wrapped: Vec<Line<'static>> = wrapped_reasoning_lines(head.reasoning_stream, width)
                .into_iter()
                .map(|text| Line::styled(text, style_for(TKind::Reasoning)))
                .collect();
            out.splice(row + 1..row + 1, wrapped);
        }
    }
    debug_assert_fit(width, "head", &out);
    (out, marker_row)
}

/// The human lane's head lines (task 110, DC-095): the live line the user is
/// typing (`> you: …`) and the queued assistant prompts (`> queued: …`), in
/// that order — the queue is what happens *next*, so it reads below the line
/// being typed.
///
/// The text is the user's own: the shared composer wraps it (never elides —
/// requirement 9), and the commit path never calls this (an empty lane is
/// byte-neutral).
#[must_use]
fn lane_head_lines(lane: &str, queued: &[String], go: bool) -> Vec<TLine> {
    // AUTO (task 109, DC-096): the lane's marker changes with the mode, so
    // the line the user is typing into says what mode it is typing into.
    // The glyph rides after the `> ` marker for the same reason the prompt
    // line's does (the wrapper splits the marker by character count).
    let prefix = if go {
        format!("> {GO_MARKER} ")
    } else {
        "> ".to_owned()
    };
    let mut lines = Vec::new();
    if !lane.is_empty() {
        lines.push(TLine {
            text: crate::i18n::ta(
                "app-prefix-you-lane",
                &[("prefix", format!("{prefix}")), ("lane", format!("{lane}"))],
            ),
            kind: TKind::Lane,
        });
    }
    for line in queued {
        lines.push(TLine {
            text: crate::i18n::ta(
                "app-prefix-queued-line",
                &[("prefix", format!("{prefix}")), ("line", format!("{line}"))],
            ),
            kind: TKind::Queue,
        });
    }
    lines
}

/// The offer line for a queue that was kept back (task 110, DC-095): a stop,
/// a denial or an error leaves the queued prompts in the user's hands —
/// `2 queued — Enter runs the next, Esc drops`.
#[must_use]
fn queue_offer_line(queued: usize) -> String {
    crate::i18n::ta(
        "app-queued-queued-enter-runs-the-next-esc",
        &[
            ("queued", format!("{queued}")),
            (
                "arg1",
                format!("{}", if queued == 1 { "it" } else { "them" }),
            ),
        ],
    )
}

/// The shared approval-gate rows (DC-091): the describe row (`┆ describing…`
/// or the ready text) and the `allow? [y/N/d/a] {command}` line, both wrapped
/// with the hanging indent so the command being approved is fully readable —
/// the card's acceptance case. One composer for the overlay and the panel.
#[must_use]
fn compose_gate_lines(
    width: usize,
    approval: &str,
    describe: &DescribeState,
    deferred: bool,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    match describe {
        DescribeState::Pending => out.extend(wrap_head_line(
            Line::styled(
                crate::i18n::t("app-describing").to_owned(),
                auto_tag_style(),
            ),
            HEAD_INDENT,
            width,
        )),
        DescribeState::Ready(text) => out.extend(wrap_head_line(
            Line::styled(format!("┆ {text}"), auto_tag_style()),
            HEAD_INDENT,
            width,
        )),
        DescribeState::Idle => {}
    }
    out.extend(wrap_head_line(
        approval_line(approval, deferred),
        APPROVAL_INDENT,
        width,
    ));
    debug_assert_fit(width, "gate", &out);
    out
}

/// The debug-only guard of the render invariant (DC-091): every composed line
/// fits its target width, so `paint_panel`'s `Paragraph` (which never wraps)
/// can never clip. Compiled out of release builds.
fn debug_assert_fit(width: usize, what: &str, lines: &[Line<'_>]) {
    // A content width below two cells cannot hold a two-cell glyph at all
    // (and cannot be split), so the check has nothing to say there.
    if width < 2 {
        return;
    }
    debug_assert!(
        lines.iter().all(|line| line_display_width(line) <= width),
        "{what} line exceeds {width} cells: {:?}",
        lines.iter().map(line_text).find(|t| str_cells(t) > width)
    );
}

/// `text` shortened to at most `width` display cells, ending in a visible `…`
/// when anything was dropped — a truncation is never silent (defect C).
#[must_use]
fn truncate_with_marker(text: &str, width: usize) -> String {
    if str_cells(text) <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = cell_width(ch);
        if used + w + 1 > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// A count abbreviated for a narrow header (`1234` → `1.2k`), so the context
/// label keeps its meaning instead of being clipped (defect C).
#[must_use]
fn compact_count(n: usize) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 10_000 {
        let tenths = n / 100;
        return format!("{}.{}k", tenths / 10, tenths % 10);
    }
    format!("{}k", (n + 500) / 1_000)
}

/// The panel's context label (`screen: N lines`) shortened to fit `budget`
/// cells: the full form, then without `lines`, then with an abbreviated count
/// (`screen: 1.2k`), then a truncated form with a visible `…`. An empty string
/// means there was no room for a label at all (defect C).
#[must_use]
fn context_label_for(screen_lines: usize, budget: usize) -> String {
    if screen_lines == 0 {
        return truncate_with_marker(&crate::i18n::t("app-no-screen"), budget);
    }
    let candidates = [
        crate::i18n::ta(
            "app-screen-screen-lines-lines",
            &[("screen_lines", format!("{screen_lines}"))],
        ),
        crate::i18n::ta(
            "app-screen-screen-lines",
            &[("screen_lines", format!("{screen_lines}"))],
        ),
        crate::i18n::ta(
            "app-screen",
            &[("arg1", format!("{}", compact_count(screen_lines)))],
        ),
    ];
    for candidate in &candidates {
        if str_cells(candidate) <= budget {
            return candidate.clone();
        }
    }
    truncate_with_marker(&candidates[2], budget)
}

/// The panel's header row at `width` (defect C, DC-091): the title is never
/// dropped — the context label is shortened to fit, and dropped when there is
/// no room — so the header never wraps and the title never loses meaning. When
/// the transcript has grown below a scrolled-back viewport, a `↓ new`
/// affordance is appended (defect G) and the label yields the cells to it.
#[must_use]
fn compose_panel_header(
    width: usize,
    app_mode: bool,
    screen_lines: usize,
    new_below: bool,
    title_style: Style,
    label_style: Style,
) -> Line<'static> {
    let title = if app_mode {
        crate::i18n::t("app-ai-app-mode")
    } else {
        crate::i18n::t("app-ai-side-panel")
    };
    let title_cells = str_cells(&title);
    if width <= title_cells {
        return Line::styled(truncate_with_marker(&title, width), title_style);
    }
    // Two cells separate the title from whatever follows.
    let mut rest = width.saturating_sub(title_cells).saturating_sub(2);
    let tail = new_below && rest >= 7;
    if tail {
        rest -= 7; // "  ↓ new"
    }
    let label = context_label_for(screen_lines, rest);
    let mut spans: Vec<Span<'static>> = vec![Span::styled(title.to_owned(), title_style)];
    if !label.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(label, label_style));
    }
    if tail {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(crate::i18n::t("app-new"), label_style));
    }
    Line::from(spans)
}

/// The panel's empty-state hints (defect I): the three things a fresh panel
/// cannot teach by itself — `Esc` returns to the app, the wheel or the arrows
/// scroll the transcript, and the panel's own chord closes it. The chord text
/// comes from the platform policy (DC-078), never a hardcoded key.
#[must_use]
fn empty_state_lines() -> [String; 3] {
    [
        crate::i18n::t("app-ask-about-what-is-on-screen").to_owned(),
        crate::i18n::t("app-esc-returns-to-the-app-wheel-or").to_owned(),
        crate::i18n::ta(
            "app-shift-wheel-over-an-app-scrolls-too",
            &[("arg1", format!("{}", crate::input::Chord::Panel.label()))],
        ),
    ]
}

/// The overlay style for a transcript line (theme colors, no background
/// blocks).
#[must_use]
fn style_for(kind: TKind) -> Style {
    match kind {
        // The prompt line shares the panel's prompt style, so the inline and
        // panel transcripts render the user's words identically (DC-045).
        TKind::Prompt => panel_prompt_style(),
        TKind::Reasoning => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::ToolOk => Style::default().fg(theme::ansi(2)),
        TKind::ToolFail => Style::default().fg(theme::ansi(1)),
        TKind::ToolRun => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::Notice => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        // The lane is the user's live line (`> you: …`): loud bold red, so it
        // can never be glanced over while the agent is still working — it is
        // the one row the user has to see to know their words landed. The
        // color is the theme's alert red (tuned per palette for contrast),
        // never a raw ANSI red that could vanish into a dark background.
        TKind::Lane => Style::default()
            .fg(theme::alert())
            .add_modifier(Modifier::BOLD),
        // A queued line is the user's words waiting their turn: dim, so the
        // live lane stays the brightest of the two.
        TKind::Queue => Style::default()
            .fg(theme::ansi(8))
            .add_modifier(Modifier::DIM),
        TKind::Error => Style::default().fg(theme::ansi(1)),
        TKind::Approval => Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED),
    }
}

/// The terminal reason to synthesize when the agent thread died without
/// delivering a `Finished` event, or `None` when the thread is still alive
/// (or the turn already has a reason). A dead thread would otherwise wedge
/// the turn forever: the panel keeps owning the keyboard with no way out
/// (task 010).
#[must_use]
fn death_reason(thread_finished: bool, has_reason: bool) -> Option<FinishReason> {
    (thread_finished && !has_reason).then(|| {
        FinishReason::Error(
            crate::i18n::t("app-the-agent-thread-died-before-finishing-the").to_owned(),
        )
    })
}

/// Draw the composed overlay into `f`, starting at the anchor row.
///
/// A plain overlay (the transcript, a choice, the lane) paints its lines
/// directly. A boxed picker paints a floating box first: a `bar_bg` fill
/// behind an all-sides border, then its lines inside — so the grid content
/// underneath (a banner, shell output) can never bleed through the box. The
/// lines are already capped to fit by [`App::compose_overlay`], and
/// [`overlay_area`] re-clamps the box to the grid's bottom as a defense
/// (task 010).
fn draw_overlay(f: &mut ratatui::Frame, overlay: &Overlay, term_area: Rect) {
    let Some(area) = overlay_area(overlay, term_area) else {
        return;
    };
    if overlay.is_boxed {
        let surface = Style::default().bg(theme::bar_bg()).fg(theme::fg());
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme::ansi(8)).bg(theme::bar_bg()))
            .style(surface);
        let inner = block.inner(area);
        // Clear the box area first: a Paragraph only writes the cells its text
        // covers, so without this the grid's own glyphs (a banner, shell
        // output) would still show through the gaps between a picker's rows.
        // `Clear` blanks every symbol; `set_style` then fills the box surface.
        f.render_widget(ratatui::widgets::Clear, area);
        f.buffer_mut().set_style(area, surface);
        f.render_widget(block, area);
        let rows = (inner.height as usize).min(overlay.lines.len());
        f.render_widget(Paragraph::new(&overlay.lines[..rows]).style(surface), inner);
    } else {
        f.render_widget(Paragraph::new(&overlay.lines[..area.height as usize]), area);
    }
}

/// The area the overlay renders into, or `None` when nothing should be
/// drawn: an out-of-range anchor draws nothing, and the lines are capped to
/// the space between the anchor and the bottom of the grid, so the overlay
/// can never paint past the grid's bottom (task 010). A boxed overlay reserves
/// two extra rows for its top and bottom borders.
#[must_use]
fn overlay_area(overlay: &Overlay, term_area: Rect) -> Option<Rect> {
    if overlay.lines.is_empty() {
        return None;
    }
    let border = u16::from(overlay.is_boxed) * 2;
    let anchor = overlay.anchor_row as u16;
    let height = term_area.height.checked_sub(anchor)?;
    if height == 0 {
        return None;
    }
    let height = (overlay.lines.len() as u16 + border).min(height);
    Some(Rect::new(
        term_area.x,
        term_area.y + anchor,
        term_area.width,
        height,
    ))
}

/// The overlay's anchor screen row (task 011): one row below the shell
/// cursor, plus the extra rows of a multi-row AI-mode editor so the
/// transcript starts below the editor, never on top of it.
#[must_use]
fn overlay_anchor_row(cursor_row: usize, editor_extra_rows: usize) -> usize {
    cursor_row.saturating_add(1 + editor_extra_rows)
}

/// The overlay's anchor clamped to the grid: when there is no room below the
/// cursor (the prompt sits on the grid's last row), the anchor lands on the
/// cursor row itself so the overlay's last line stays visible (task 017: the
/// not-found modal and the live transcript were invisible on a full screen).
#[must_use]
fn overlay_anchor_clamped(anchor_row: usize, grid_height: u16) -> usize {
    anchor_row.min(grid_height.saturating_sub(1) as usize)
}

/// The absolute screen row of the overlay's `> Reasoning…` marker (DC-060):
/// the grid's top row plus the anchor plus the marker's index within the
/// visible lines. `None` when the marker is not on screen (no turn
/// transcript, or it fell out of the tail cap) — the mouse handler only
/// toggles on a hit.
#[must_use]
fn overlay_reasoning_screen_row(overlay: &Overlay, area_y: u16) -> Option<u16> {
    overlay.reasoning_row.map(|row| {
        area_y
            .saturating_add(overlay.anchor_row as u16)
            .saturating_add(row as u16)
    })
}

/// The absolute screen row of the panel's `> Reasoning…` marker (DC-060):
/// the panel's top row, plus the frame's top border, plus the header row,
/// plus the marker's row within the visible body window. `None` when the
/// panel is closed or the marker is outside the window.
#[must_use]
fn panel_reasoning_screen_row(reasoning_row: Option<usize>, area_y: u16) -> Option<u16> {
    reasoning_row.map(|row| area_y.saturating_add(2).saturating_add(row as u16))
}

/// A command the turn started that is still running (task 111, DC-094).
///
/// Published by the tool's `CommandStarted` event the moment the process id
/// exists; dropped when the tool finishes (whichever comes first). While a
/// command is here, `Esc`/`Ctrl+C` cancels it — the UI thread sends the
/// `kill_process` (the agent thread is blocked in a status poll and cannot).
#[derive(Debug, Clone)]
struct RunningCommand {
    /// The `run_command` call that started it (pairs with the activity step).
    call_id: String,
    /// The service's process id (`2026…-e2cdfd`) — the `kill_process` target.
    process_id: String,
    /// The command text (the `> ran: …` line's, for notices).
    command: String,
    /// When the `CommandStarted` event landed (the head's elapsed time).
    started_at: Instant,
}

/// The turn's cancel bookkeeping (task 111, DC-094): which signal each pid
/// has already received, so a cancel is pid-matched and idempotent — a late
/// cancel is a no-op, and a double cancel never kills twice.
#[derive(Debug)]
struct CancelState {
    /// When the cancel was first requested (the 2 s escalation clock).
    requested_at: Instant,
    /// The pids that received SIGTERM (a second press escalates these).
    terminated: HashSet<String>,
    /// The pids that received SIGKILL (never sent twice).
    killed: HashSet<String>,
    /// The automatic escalation has already fired (it fires once, even if
    /// the kills failed): a *user* second press can still retry, but the
    /// loop's timer must not hammer the service every 16 ms.
    force_attempted: bool,
}

impl CancelState {
    fn new() -> Self {
        Self {
            requested_at: Instant::now(),
            terminated: HashSet::new(),
            killed: HashSet::new(),
            force_attempted: false,
        }
    }
}

/// Task 111 / DC-094: the stop key's verb. The Esc table (DC-073, extended
/// by DC-094): an approval pending is a deny and an open choice a decline
/// (both handled before this runs); with a command running the key stops
/// the turn *and* cancels the work; with nothing running it is the plain
/// stop. A cancel in flight escalates to `SIGKILL` on the second press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopVerb {
    /// The plain stop: the flag, the loop notices it between steps.
    Stop,
    /// Stop plus `kill_process` for every running command.
    Cancel { force: bool },
}

/// The stop key's verb for one press (task 111, DC-094). A cancel in flight
/// (`cancel_pending`) escalates to `SIGKILL`; with nothing running the key
/// is the plain stop.
fn stop_key_verb(running: bool, cancel_pending: bool) -> StopVerb {
    if running {
        StopVerb::Cancel {
            force: cancel_pending,
        }
    } else {
        StopVerb::Stop
    }
}

/// The pid-matched, idempotent kill plan for one cancel pass: every
/// running command that has not yet received this pass's signal. A late
/// cancel (the command already finished) is a no-op — it is not in
/// `running` — and a double cancel never signals the same pid twice.
fn cancel_kill_plan(
    running: &[RunningCommand],
    state: &CancelState,
    force: bool,
) -> Vec<(String, bool)> {
    running
        .iter()
        .filter(|command| {
            if force {
                !state.killed.contains(&command.process_id)
            } else {
                !state.terminated.contains(&command.process_id)
            }
        })
        .map(|command| (command.process_id.clone(), force))
        .collect()
}

/// How many assistant lines the human lane's queue holds (task 110, DC-095):
/// a cap, not a setting — the queue exists to hold what the user typed while
/// the agent worked, and five lines is already more than one turn's worth of
/// follow-ups. Beyond it the lane says so rather than dropping text silently.
const QUEUE_MAX: usize = 5;

/// How long the lane waits before giving up on a prompt-return signal that
/// never comes (task 110, DC-095): a shell *builtin* (`cd`, `export`,
/// `echo`) never yields the tty, so `sync_foreground` never sees a job — the
/// bounded wait is its fallback, and the agent's own bounded wait is the
/// second one.
const HUMAN_LEASE_FALLBACK: Duration = Duration::from_secs(2);

/// The human lane (task 110, DC-095): a Basher-owned line editor painted
/// under the prompt while a turn runs, plus the FIFO queue of assistant
/// lines typed there.
///
/// The lane is *Basher's* buffer, never raw keystrokes into bash: bash's
/// line discipline and the turn's commit paint cannot share one row safely
/// (the commit erases the rows below the cursor and then sends a newline).
/// The lane owns the text, so the shell's line stays empty and the commit is
/// exactly as safe as it was before the lane existed.
#[derive(Debug, Default)]
struct HumanLane {
    /// The line being typed (`> you: …`).
    editor: AiEditor,
    /// The assistant lines typed in the lane, in the order they arrived.
    queue: std::collections::VecDeque<String>,
}

impl HumanLane {
    /// Whether the lane holds anything at all — the text being typed or a
    /// queued prompt. An empty lane is invisible and byte-neutral.
    #[must_use]
    fn is_active(&self) -> bool {
        !self.editor.is_empty() || !self.queue.is_empty()
    }

    /// Queue one assistant line, capped at [`QUEUE_MAX`] (task 110, DC-095).
    /// Returns `false` when the queue is full: the caller says so — the lane
    /// never drops the user's text silently.
    fn push(&mut self, line: String) -> bool {
        if self.queue.len() >= QUEUE_MAX {
            return false;
        }
        self.queue.push_back(line);
        true
    }

    /// The next queued line, in arrival order (FIFO).
    fn pop(&mut self) -> Option<String> {
        self.queue.pop_front()
    }
}

/// Whether a finished turn hands the next queued prompt over (task 110,
/// DC-095): a clean end does. A stop, a denial or an error does not — the
/// queue is kept and offered (`N queued — Enter runs the next, Esc drops`),
/// so the user decides whether the next prompt is still worth a turn. A turn
/// already running is never pre-empted, and a quitting app drains nothing.
#[must_use]
fn should_drain_queue(failed: bool, queued: usize, quit: bool, turn_running: bool) -> bool {
    !failed && !quit && !turn_running && queued > 0
}

/// Where one submitted lane line goes (task 112, amending DC-095's `:`
/// fall-through): a built-in `:`-command is the lane's own dispatch, because
/// [`input::intent::route`] assumes that dispatch already happened (its `:`
/// arm returns `Shell`); everything else keeps the shared router.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LaneSubmit {
    /// A `:`-command (a known one, or `Unknown`): run it, never the shell and
    /// never the model.
    Builtin(builtins::Builtin),
    /// The assistant's line: queued, or a turn when none is running.
    Ai,
    /// The shell's line: run it now. `ask` keeps the trace honest — an ask
    /// gate's default is the shell, so it is not a separate destination.
    Shell { ask: bool },
}

/// Decide where a lane line goes **before** it can touch the PTY (task 112,
/// BR-009). The built-in check comes first: `intent::route`'s `:` arm is a
/// documented no-op ("the built-in dispatch runs before this"), and without
/// it the lane sent `:settings` to bash, whose `command not found` the 127
/// seam answered with an assistant turn — whose model then opened the
/// settings panel as a `basher` action, after the reply.
#[must_use]
fn lane_submit(
    line: &str,
    is_command: &dyn Fn(&str) -> bool,
    ctx: input::intent::Context,
) -> LaneSubmit {
    if let Some(builtin) = builtins::parse_line(line) {
        return LaneSubmit::Builtin(builtin);
    }
    match input::intent::route(line, is_command, ctx) {
        input::intent::Route::Ai => LaneSubmit::Ai,
        input::intent::Route::Shell => LaneSubmit::Shell { ask: false },
        input::intent::Route::Ask(_) => LaneSubmit::Shell { ask: true },
    }
}

/// The lease a human shell command holds (task 110, DC-095): set when the
/// lane submits a shell line, cleared when the shell is back at its prompt.
/// `run_command` reads the shared flag; this side keeps the bookkeeping that
/// decides when the flag is honest.
#[derive(Debug, Clone, Copy)]
struct HumanLease {
    /// When the line was submitted (the fallback timer's origin).
    since: Instant,
    /// The shell has lost the foreground at least once since — the command
    /// really started. A builtin never does, and the fallback covers it.
    seen_job: bool,
}

/// What one key press does in the human lane (task 110, DC-095) — one pure
/// policy, so the precedence (the gate's keys, then Enter, then Tab, then
/// the line editor) is a unit test rather than a chain of `if`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneKey {
    /// The lane's editor consumes the key (printable, Backspace, arrows …).
    Edit,
    /// `Enter`: submit the lane. It never answers a pending approval.
    Submit,
    /// `Tab` on an empty lane: toggle the reasoning (or the compaction note).
    Toggle,
    /// Not the lane's key.
    Pass,
}

/// The lane's key policy (task 110, DC-095).
///
/// - `Enter` always belongs to the lane and **never** resolves a pending
///   approval (requirement 5): the gate is answered with `y`/`n`/`d`/`a` (or
///   `Esc`), and the strip says so.
/// - A pending approval keeps its own answer keys — `y`/`n`/`d`/`a` and `Esc`
///   — so those are never lane text while it is up.
/// - `Tab` toggles the reasoning while the lane is empty (requirement 6); a
///   non-empty lane keeps it, so the user's text is never truncated by it.
/// - Everything else that can edit a line edits the lane (requirement 1):
///   no keystroke reaches the PTY while the lane is being edited.
#[must_use]
fn lane_key_action(key: &KeyEvent, approval_pending: bool, lane_empty: bool) -> LaneKey {
    if key.code == KeyCode::Enter {
        return LaneKey::Submit;
    }
    if approval_pending && is_approval_answer_key(key) {
        return LaneKey::Pass;
    }
    if key.code == KeyCode::Tab {
        return if lane_empty {
            LaneKey::Toggle
        } else {
            LaneKey::Pass
        };
    }
    if is_lane_edit_key(key) {
        LaneKey::Edit
    } else {
        LaneKey::Pass
    }
}

/// The approval's own answer keys (task 110, DC-095): the set
/// [`classify_approval_key`] reads, minus `Enter` — which the lane owns, so
/// a pending approval can never be declined by submitting the lane.
#[must_use]
fn is_approval_answer_key(key: &KeyEvent) -> bool {
    key.code == KeyCode::Esc
        || matches!(
            key.code,
            KeyCode::Char(c) if matches!(c.to_ascii_lowercase(), 'y' | 'n' | 'd' | 'a')
        )
}

/// Whether a key edits a single-line buffer (task 110, DC-095). `Ctrl`/`Alt`
/// chords are never lane text: they belong to Basher's own bindings
/// (`Ctrl+C`'s stop, `Ctrl+Q`, the topbar hotkeys) or to readline.
///
/// The two exceptions are readline's own line-editing chords (BR-001,
/// 0.19.0): `Ctrl+A` (home) and `Ctrl+E` (end) are handled by
/// [`App::edit_lane`], so they must reach it — otherwise the arms exist but
/// nothing can ever call them.
#[must_use]
fn is_lane_edit_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('a') | KeyCode::Char('e')
            if key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            true
        }
        KeyCode::Char(_) => !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
        KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Home
        | KeyCode::End => true,
        _ => false,
    }
}

/// What a lane key does to the line editor (task 110, DC-095). Pure, so the
/// BR-001 chords are testable without an App.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneEdit {
    Home,
    End,
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
}

/// Classify a key as a lane edit (task 110, DC-095). `None` means the key is
/// not the lane's.
///
/// The readline chords `Ctrl+A` (home) and `Ctrl+E` (end) are the two
/// `Ctrl`+character exceptions (BR-001): they are line editing, not a
/// Basher binding, and without them the arms below are unreachable.
#[must_use]
fn lane_edit(key: &KeyEvent) -> Option<LaneEdit> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('a') if ctrl => Some(LaneEdit::Home),
        KeyCode::Char('e') if ctrl => Some(LaneEdit::End),
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(LaneEdit::Insert(c))
        }
        KeyCode::Backspace => Some(LaneEdit::Backspace),
        KeyCode::Delete => Some(LaneEdit::Delete),
        KeyCode::Left => Some(LaneEdit::Left),
        KeyCode::Right => Some(LaneEdit::Right),
        KeyCode::Home => Some(LaneEdit::Home),
        KeyCode::End => Some(LaneEdit::End),
        _ => None,
    }
}

/// The lane's display text with the cursor mark inserted (task 110): the
/// composer draws `> you: {…▌…}`, and the mark is where the user's cursor is
/// — the lane is a real editor, so the mark must be honest.
#[must_use]
fn lane_display(buffer: &str, cursor: usize) -> String {
    if buffer.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (index, ch) in buffer.chars().enumerate() {
        if index == cursor {
            out.push(LANE_CURSOR);
        }
        out.push(ch);
    }
    if cursor >= buffer.chars().count() {
        out.push(LANE_CURSOR);
    }
    out
}

/// The lane's cursor mark (U+258C, the half block every terminal has): the
/// same glyph the AI-mode editor's prompt uses for the same purpose.
const LANE_CURSOR: char = '▌';

/// A running agent turn: the thread, its stop flag, and everything the
/// panel renders from the events received so far.
struct ActiveTurn {
    /// The line the user submitted, before shell-context injection
    /// (DC-060): shown as the first transcript line so the user's own words
    /// stay visible for the whole turn and in the committed scrollback.
    /// For side-panel turns this equals the panel prompt.
    prompt: String,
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
    /// The answer's block/inline context (task 125), advanced on every
    /// `ContentDelta` — never on the frame. It is what lets the live overlay's
    /// bounded window (DC-069) keep the styling of a construct that opened
    /// above its cut, without scanning the answer in `draw`.
    answer_context: crate::ai::markdown::BlockContext,
    /// Whether the `> Reasoning…` marker line shows. Initialized to `true` at
    /// turn start (immediate visible feedback below the command) and stays
    /// true once a reasoning delta arrives.
    reasoning: bool,
    /// Accumulated streamed reasoning text (ReasoningDeltas), shown when the
    /// marker is uncollapsed.
    reasoning_text: String,
    /// Whether the streamed reasoning text is currently shown (Tab toggles).
    reasoning_expanded: bool,
    /// The current spinner frame index (modulo [`SPINNER_FRAMES`]).
    spinner_frame: usize,
    /// The tool steps, in event order (capped at [`MAX_ACTIVITY`]).
    activity: Vec<ActivityEntry>,
    /// The inline loop notices, in event order (e.g. `(compressing: …)`).
    notes: Vec<String>,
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
    /// The session's trust rules for this turn (task 021, DC-028): checked
    /// on the UI side when an approval request arrives, and stored back
    /// into the sticky session when the turn ends.
    trust: TrustRules,
    /// The display strings of the steps auto-approved this turn (task 021),
    /// most recent last — tagged in the transcript with `⚙ auto-approved`.
    auto_approved: Vec<String>,
    /// Generation counter of the describe call (`d` at the approval prompt):
    /// results for a stale generation are dropped.
    describe_gen: u64,
    /// The in-flight/ready description of the pending approval (task 021).
    describe: DescribeState,
    /// The compaction that ran before this turn started (task 022);
    /// `None` when the turn started without a compaction.
    compaction: Option<CompactionNote>,
    /// AFK mode (task 025, DC-030) at turn start: read-only commands
    /// auto-run (tagged in the transcript), mutating ones still ask.
    /// Always `false` when the turn ends (a turn's end exits AFK).
    afk: bool,
    /// AUTO (task 109, DC-096) at turn start: the assistant runs its commands
    /// with no prompt at all. Session-scoped — unlike AFK, a turn's end does
    /// *not* clear it (`:go off`, `:new`, `:resume` and the process do).
    go: bool,
    /// How many commands this turn ran on its own under AUTO (task 109,
    /// DC-096): the turn-end announcement's number, and the evidence that the
    /// mode actually did something.
    auto_ran: usize,
    /// The AFK episodes of this conversation (task 025), carried through the
    /// turn and stored back into the sticky session when it ends.
    afk_windows: Vec<crate::ai::session::AfkWindow>,
    /// The in-flight `run_command` commands by call_id (task 028, req 2):
    /// a finish with a known non-zero exit marks the remembered pair
    /// failed (`memory.record_failure`).
    running_commands: std::collections::HashMap<String, String>,
    /// A UI action the assistant's `basher` tool asked for (task 084), applied
    /// once the turn has finished: `end_turn` reads it and quits, opens the
    /// settings, or opens the command list. Never applied mid-turn.
    pending_app_action: Option<AppAction>,
    /// The commands this turn started that are still running (task 111,
    /// DC-094): the head shows them (`(pid …, …s)`), and a stop cancels them.
    /// Empty at turn end — every command has finished, been killed, or been
    /// reported (`end_turn` enforces: no orphans).
    running: Vec<RunningCommand>,
    /// The cancel bookkeeping, once a stop has cancelled a running command
    /// (task 111); `None` while no cancel is in flight.
    cancel: Option<CancelState>,
    /// The sidecar info, handed over from the agent thread the moment the
    /// service is up (task 111, DC-094): a mid-turn cancel builds the service
    /// client from it. Drained into `App::sidecar_info` on every loop tick.
    sidecar_info_rx: Option<Receiver<SidecarInfo>>,
    /// The session id, captured at turn start (task 111, DC-094): the agent
    /// thread owns `App::ai` for the whole turn, so a mid-turn cancel reads
    /// the id from here, not from `App::ai`.
    session_id: String,
    /// The user declined an approval during this turn (task 110, DC-095):
    /// the queued assistant lines are *kept* and offered rather than drained
    /// — the user said no to something, so the next prompt is their call.
    denied: bool,
}

/// Which pane owns the keyboard while the side panel is open (task 058,
/// DC-048). The panel closed always means [`PaneFocus::App`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneFocus {
    /// The full-screen app: every key except `Ctrl+Alt+B` is raw app input
    /// (task 057's rule).
    App,
    /// The Basher side panel: keys edit its prompt or scroll its transcript;
    /// the app receives nothing.
    Panel,
}

/// One finished turn kept by the side panel (task 058): the user's prompt and
/// the raw turn state, re-rendered with the same markdown/transcript renderer
/// as the inline path so the conversation looks the same wherever it appears
/// (DC-045's two-target agreement, extended to the panel).
#[derive(Debug, Clone)]
struct PanelTurn {
    /// The user's panel prompt, as typed.
    input: String,
    /// The streamed answer text (bounded to [`PANEL_TURN_MAX_CHARS`]).
    answer: String,
    /// Whether the turn produced reasoning.
    reasoning: bool,
    /// The tool steps, in event order.
    activity: Vec<ActivityEntry>,
    /// The inline loop notices.
    notes: Vec<String>,
    /// The turn's final error, when it failed.
    error: Option<String>,
    /// The user stopped this turn (task 086, DC-073): the panel shows the same
    /// dim `> stopped` line as the inline transcript.
    stopped: bool,
    /// The answer was clipped to its last [`PANEL_TURN_MAX_CHARS`] characters:
    /// the panel renders a visible `… (truncated)` marker (defect F), so a
    /// clipped tail can never read as the whole answer.
    truncated: bool,
}

/// The side panel's composed frame for one draw (task 058).
struct PanelView {
    /// `AI · app mode` plus the screen-context indicator.
    header: Line<'static>,
    /// The transcript (already windowed to the visible tail).
    body: Vec<Line<'static>>,
    /// The prompt editor rows (`> …` with the reverse-video caret), bottom
    /// aligned in the panel.
    input: Vec<Line<'static>>,
    /// The caret's `(column, row)` relative to the panel's inner area (the
    /// frame's border excluded).
    cursor: (u16, u16),
    /// The row (within `body`, 0-based) of the live turn's `> Reasoning…`
    /// marker, when it is visible in the window — the left-click target for
    /// toggling the streamed reasoning (DC-060).
    reasoning_row: Option<usize>,
}

/// The running application state.
struct App {
    terminal: Terminal<CrosstermBackend<std::io::Stdout>>,
    /// The terminal's last known `(width, height)` in cells. The tty winsize
    /// is the source of truth; `draw` re-queries it and converges the state
    /// machine to it (see [`App::draw`]) because `terminal.draw` auto-resizes
    /// its buffers to the live size — a desync between the two panicked in
    /// `Buffer::index` (task 010).
    size: (u16, u16),
    pty: Pty,
    state: TerminalState,
    /// Whether a full-screen app currently owns the alternate screen (task
    /// 057, DC-047). Kept in sync with [`TerminalState::app_owns_screen`] by
    /// [`App::sync_app_mode`], which also runs the transition side effects
    /// (disarm/re-arm the line mirror, clear pending state, abort ghost
    /// text). The routing reads this field so a transition's bookkeeping can
    /// never be skipped while a key is being routed.
    app_owns_screen: bool,
    seam: CommandNotFoundDetector,
    /// The PTY→VT output filter that hides the 127 line from the grid while
    /// AI is enabled (DC-019). Disabled (byte pass-through) when AI is off.
    filter: LineFilter,
    /// The rolling capture of the last visible output lines (task 017): fed
    /// from the *same* display tap as the grid (post-filter), so `Ctrl+X` /
    /// `:explain` attach what the user actually saw — 127 lines never reach
    /// the buffer.
    capture: OutputCapture,
    /// The last exit code the seam actually knows (task 017): `Some(127)`
    /// after a detected `command not found`, cleared when the next line is
    /// submitted. `None` = unknown — exit-code detection is otherwise
    /// deferred to shell integration.
    last_exit: Option<i32>,
    /// The startup config, kept for the `:settings` prefill fallback and for
    /// starting agent turns.
    config: Config,
    /// Mirrors the shell's current line to intercept built-in `:`-commands.
    watcher: builtins::LineWatcher,
    /// Basher's own input history for ↑/↓ recall (BR-016): shell commands,
    /// `:`-builtins and prose turns alike, oldest first. Seeded lazily from the
    /// journal's human records and appended on every submission.
    recall: Vec<String>,
    /// Whether the journal seed has run (lazy: no startup read).
    recall_loaded: bool,
    /// The recall position while ↑/↓ browse it (`None` = not browsing).
    recall_cursor: Option<usize>,
    /// The line that was in the shell when a browse started; restored on ↓ past
    /// the newest entry (readline's behaviour).
    recall_stash: String,
    /// A one-line notice (text + when it was set). It stays until the next key
    /// event clears it (BR-017) — no timer expiry.
    notice: Option<(String, Instant)>,
    dirty: bool,
    last_hud: Instant,
    /// When the reasoning spinner last advanced (its animation tick clock).
    spinner_at: Instant,
    /// The animation registry (task 097, DC-084): one master switch, one
    /// switch per effect, and a frame clock that only runs while an effect is
    /// active. Resolved from the config at startup and after every Save.
    animations: crate::anim::Animations,
    /// The sticky AI conversation (DC-016, amended by DC-033); `None` =
    /// none active. It persists across real shell commands for the app's
    /// lifetime and is cleared only by `:new` (or `:resume` replacing it).
    /// It is moved into the agent thread for the duration of a turn and
    /// moved back when the turn ends.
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
    /// An open "talk to the assistant?" choice for a submitted line with an
    /// unterminated quote (DC-020, kept by DC-032): its Enter was swallowed
    /// rather than sent, and the choice owns the keyboard until resolved. A
    /// detected `command not found` no longer opens a choice — it starts the
    /// turn directly.
    quote_choice: Option<QuoteChoice>,
    /// The open `quit Basher?` confirmation (task 084): raised by the user's
    /// `exit`/`:exit` or by the assistant's `basher` tool, and answered with
    /// the same keys as the quote choice. `y` sets [`App::quit_requested`],
    /// which the event loop turns into Ctrl+Q's teardown.
    exit_choice: Option<ExitChoice>,
    /// An assistant `basher` request parked while a full-screen app owns the
    /// screen (task 085, DC-072): applied the moment the app exits, so the
    /// request is never painted over the app.
    deferred_action: Option<AppAction>,
    /// Whether the open side panel belongs to a *full-screen app's* split
    /// (task 089, DC-076): an app-mode panel collapses when the app exits
    /// mid-turn and the transcript commits inline (DC-048), while a panel
    /// opened at the shell prompt is the conversation's own home and stays.
    panel_app: bool,
    /// Whether a left-button drag is currently making a text selection (task
    /// 088, DC-075). The selection itself lives in the alacritty `Term`.
    selection_dragging: bool,
    /// Whether the drag moved since the press: a release copies only then, so
    /// a stray click never overwrites the clipboard.
    selection_moved: bool,
    /// A selection inside the panel's transcript (task 090, DC-077), in body
    /// coordinates. Starting a grid drag clears it and vice versa: one
    /// selection at a time.
    panel_selection: Option<LineSelection>,
    /// Whether the previous submitted line was answered by the assistant (task
    /// 093, DC-080): mid-conversation, a command-shaped line with a couple of
    /// spaces is more likely prose, so the router asks about it. Set when a
    /// turn starts, cleared when a line reaches the shell; `:`-commands leave
    /// it alone (they are not conversation).
    last_was_ai: bool,
    /// The last line submitted to the shell (sticky-conversation
    /// bookkeeping, DC-016).
    pending: PendingLine,
    /// The sidecar manager (lazily created before the first turn).
    sidecar: Option<Sidecar>,
    /// Info about the running sidecar instance (set by the first turn).
    sidecar_info: Option<SidecarInfo>,
    /// The managed web-search manager (DC-037): present only while
    /// `tools.searxng.managed` is on.
    searxng: Option<SearxngSidecar>,
    /// The managed llama.cpp manager (card 041, DC-053): present when the
    /// local-model mode is configured, so the server dies with Basher.
    llama: Option<LlamaSidecar>,
    /// What GPU detection concluded at startup, and therefore which official
    /// llama.cpp runtime the native mode uses (DC-062). Detected once (the
    /// probe runs a query tool) and never a user choice.
    gpu: gpu::Detection,
    /// The UI side of the approval channel of the running turn; `None` when
    /// no turn is active (dropping it makes the gates default to Deny).
    gate_sender: Option<Sender<ApprovalDecision>>,
    /// Read-only mode (DC-017), toggled with `:ro`.
    read_only: bool,
    /// AFK mode (task 025, DC-030), toggled with `:afk`: an approval-policy
    /// overlay — read-only commands auto-run, mutating ones still ask.
    /// Always `false` while a turn runs (the flag is then on the turn).
    afk: bool,
    /// The session's live approval policy (task 109, DC-096). A shared
    /// handle: `:go`/`:go off` and the settings row store into it, and the
    /// running turn's `Agent` reads it before every command, so the change
    /// lands mid-turn. Seeded from `agent.approval_policy` when the app
    /// starts, when a conversation is created (`:new`) and when one is
    /// restored (`:resume`) — never persisted beyond the process.
    policy: Arc<AtomicU8>,
    /// An open `:go` confirmation (task 109, DC-096): the one-sentence
    /// explanation is on screen and the mode flips on `y` or a repeat `:go`.
    go_choice: Option<GoChoice>,
    /// AI mode (DC-021): Basher owns the prompt row and every submitted
    /// line goes to the AI. Toggled with Ctrl+Space.
    ai_mode: bool,
    /// A built-in run from AI mode asked to leave (task 046): the event loop
    /// performs the teardown when this is set.
    quit_requested: bool,
    /// The open command palette (task 046): every command and key binding,
    /// filterable, `F1` to open.
    palette: Option<crate::input::palette::Palette>,
    /// The open reply overlay (BR-017): a scrollable listing from a
    /// `:`-command (`:notes`, `:memory`, `:skills`). `None` = closed.
    info_view: Option<InfoView>,
    /// The shell's prompt text captured from the grid's cursor row (used to
    /// compose the AI-mode editor row); empty until captured.
    ai_prompt: String,
    /// The prompt-capture stability gate (the capture races the shell's
    /// post-commit prompt redraw): a capture is only promoted into
    /// [`App::ai_prompt`] once it is consistent — the grid cursor ends the
    /// captured row and the same capture was seen on two consecutive draws.
    prompt_capture: PromptCapture,
    /// A short window after a turn commit during which the prompt capture is
    /// frozen: the shell is redrawing its prompt right then, and a mid-redraw
    /// capture would garble the AI-mode editor row. The pre-turn prompt is
    /// still correct (the shell receives no input while AI mode is on).
    ai_prompt_frozen_until: Option<Instant>,
    /// The AI-mode line editor (the Basher-owned input line).
    editor: AiEditor,
    /// The shell lines run since the previous AI turn (the context
    /// injection, DC-021), most recent last, capped at [`SHELL_LOG_MAX`].
    shell_log: Vec<String>,
    /// The topbar segment under the mouse (hover highlight); `None` when
    /// the pointer is not over a clickable segment.
    hovered: Option<TopbarAction>,
    /// The absolute screen row of the inline transcript's `> Reasoning…`
    /// marker from the last draw (the left-click target, DC-060); `None`
    /// when no turn transcript (or its marker) is on screen.
    overlay_reasoning_row: Option<u16>,
    /// The absolute screen row of the side panel's `> Reasoning…` marker
    /// from the last draw (the left-click target, DC-060); `None` when the
    /// panel is closed or its marker is outside the visible window.
    panel_reasoning_row: Option<u16>,
    /// The open undo list (`:undo`, DC-024); `None` = closed.
    undo_view: Option<UndoView>,
    /// The open fuzzy history picker (`Ctrl+R`, task 019); `None` = closed.
    history_view: Option<HistoryView>,
    /// The open session picker (`:resume`, task 020); `None` = closed.
    resume_view: Option<ResumeView>,
    /// The in-grid picker's rect from the last draw (task 102): the modal
    /// entrance compares it against the current frame to detect an open/close
    /// transition. Gates, the transcript and the compact editor are never
    /// recorded here (a decision surface is never animated, DC-073).
    modal_rect: Option<Rect>,
    /// The open picker's cells as last composed (task 102): the source of
    /// the reverse exit. ratatui 0.30 exposes no previous-frame buffer, so
    /// the snapshot is kept fresh every frame the picker is on screen.
    modal_cells: Option<Buffer>,
    /// The shell's current working directory for the status strip (task
    /// 016), refreshed on the HUD tick; `None` when the PTY cwd is
    /// unreadable.
    strip_cwd: Option<std::path::PathBuf>,
    /// Ghost text (task 018): the NL→command suggestion state machine.
    ghost: ghost::Ghost,
    /// Ghost text (task 018): the per-prefix suggestion cache.
    ghost_cache: ghost::SuggestionCache,
    /// Ghost text (task 018): the suggestion thread's result channel,
    /// carrying `(generation, request line, result)`.
    ghost_tx: Sender<(u64, String, Result<ghost::GhostPayload, AppError>)>,
    ghost_rx: Receiver<(u64, String, Result<ghost::GhostPayload, AppError>)>,
    /// Ghost text (task 018): when the last ghost-relevant keystroke
    /// happened (the debounce clock); `None` until the first one or after a
    /// request has been issued.
    ghost_input_at: Option<Instant>,
    /// Ghost text (task 018): when the in-flight suggestion was requested
    /// (the spinner frame clock).
    ghost_pending_at: Option<Instant>,
    /// The command names the router (DC-044) and the ghost trigger (task 018)
    /// can trust: the PATH executables plus the user's shell aliases and
    /// functions, read once at startup (DC-067).
    known_commands: HashSet<String>,
    /// NL→command memory (task 023): the remembered phrase→command pairs
    /// (`journal/memory.jsonl`); `disabled` when journaling is off.
    memory: journal::memory::Memory,
    /// Ghost text (task 023): whether the current ready suggestion is a
    /// memory hit (rendered with the `· remembered` tag).
    ghost_remembered: bool,
    /// The drift guard (task 028) flagged the ready memory hit: rendered
    /// with the `⚠ stale?` tag after `· remembered`.
    ghost_stale: bool,
    /// Describe call (task 021): the result channel of the in-flight
    /// "what will this command do?" model call, carrying
    /// `(generation, sanitized description result)`.
    describe_tx: Sender<(u64, Result<String, AppError>)>,
    describe_rx: Receiver<(u64, Result<String, AppError>)>,
    /// Compaction steering prompt (task 022): whether the `compact ▸ …`
    /// row is open (Ctrl+K); the keyboard is owned while it is.
    compact_open: bool,
    /// Compaction steering prompt (task 022): the one-line editor for the
    /// optional steering text (empty = the default summary).
    compact_editor: AiEditor,
    /// Compaction (task 022): the generation counter of the in-flight
    /// summary call (stale results are dropped).
    compact_gen: u64,
    /// Compaction (task 022): the result channel of the in-flight summary
    /// call, carrying `(generation, summary result)` (the ghost/describe
    /// pattern).
    compact_tx: Sender<(u64, Result<String, AppError>)>,
    compact_rx: Receiver<(u64, Result<String, AppError>)>,
    /// Compaction (task 022): the plan computed when the summary call was
    /// issued (applied to the state when the result arrives).
    compact_plan: Option<crate::agent::compaction::CompactionPlan>,
    /// Compaction (task 022): a completed compaction awaiting display —
    /// the collapsible `┆ context compacted …` line (Tab expands the full
    /// summary, Esc/Enter dismisses).
    compact_note: Option<CompactionNote>,
    /// The side panel is open (task 058, DC-048). App mode only, off by
    /// default: it is never opened by the app's alt-screen transition, only
    /// by `Ctrl+Alt+B` or the topbar's `Panel(Ctrl+Alt+B)` segment. While it
    /// is open the PTY and the grid are resized to the app pane.
    panel_open: bool,
    /// Which pane owns the keyboard (task 058). Always [`PaneFocus::App`]
    /// while the panel is closed.
    panel_focus: PaneFocus,
    /// Whether the shell — not a foreground job — owns typed input, as of the
    /// last event (task 098). Refreshed by [`App::sync_foreground`] before
    /// every event; when false the key and paste handlers are a pure
    /// passthrough, so a program's input (a password prompt's answer above
    /// all) can never be mirrored and routed to the assistant.
    shell_foreground: bool,
    /// The panel's prompt line (a separate editor from AI mode's: the two
    /// surfaces never share a buffer).
    panel_editor: AiEditor,
    /// The human lane (task 110, DC-095): the user's own line and the queued
    /// assistant prompts, painted under the prompt while the agent works.
    human: HumanLane,
    /// The lane's lease, shared with the tools (task 110, DC-095): set while
    /// a shell command the *user* typed in the lane is running, so the
    /// agent's next `run_command` waits instead of racing it. The
    /// `Arc<AtomicBool>` is handed to the turn's agent thread.
    human_busy: Arc<AtomicBool>,
    /// The lease's UI-side bookkeeping (task 110): when it was taken and
    /// whether the shell has really been busy since. `None` while no human
    /// command is running.
    human_lease: Option<HumanLease>,
    /// The finished turns shown in the panel, oldest first, capped at
    /// [`PANEL_HISTORY_MAX`]. Their transcripts are never injected into the
    /// app's PTY.
    panel_history: Vec<PanelTurn>,
    /// How many transcript lines the panel is scrolled back from the live
    /// tail (PageUp/PageDown).
    panel_scroll: usize,
    /// The body length when `panel_scroll` was last anchored (`None` = the
    /// viewport follows the newest lines). New output below an anchored
    /// viewport must not drag it (defect G), so the window counts from this
    /// stable bottom.
    panel_scroll_base: Option<usize>,
    /// The composed body length of the last panel frame (used to anchor
    /// `panel_scroll` at the moment of a scroll).
    panel_body_len: usize,
    /// New output arrived below a scrolled-back viewport (defect G): the
    /// header shows a `↓ new` affordance until the user returns to the bottom.
    panel_new_below: bool,
    /// The visible rows captured by the last panel submit — what the panel's
    /// `screen: N lines` indicator reports. `0` = nothing captured yet
    /// (`no screen`).
    panel_screen_lines: usize,
    /// The pending gate is deferred (task 108, DC-093): an approval (or a
    /// choice) is waiting while a program or a full-screen app owns the tty,
    /// so it must not be shown as answerable and printable keys must not reach
    /// the owner. Kept in step with the tty's owner by [`App::sync_gate`].
    approval_deferred: bool,
    /// Lines that arrived while the user was scrolled back (task 108,
    /// DC-093). The viewport stays pinned (alacritty keeps `display_offset`
    /// fixed when the grid scrolls), and the strip says `↓ N new lines` until
    /// the user returns to the live output. Never reset by output itself.
    scrollback_new_lines: usize,
    /// Lines counted in the current trace window (task 108, DC-093) — the
    /// output-rate line under `BASHER_TRACE=1`.
    output_window_lines: usize,
    /// When the current trace window opened.
    output_window_at: Instant,
}

/// Run the Basher terminal application until the user quits.
///
/// `typeahead` carries the structured input (key events and pastes) collected
/// by the splash (keys typed while the splash was up); they are replayed
/// through the line mirror and forwarded into the PTY shell on start.
/// `config` is the loaded config, used as the `:settings` prefill fallback
/// and for the AI agent turns.
pub fn run(typeahead: &[splash::SplashInput], config: &Config) -> Result<(), AppError> {
    // Guard the driving terminal (idempotent): a driverless Basher must shut
    // down instead of spinning on crossterm's EOF busy-loop (see
    // [`liveness`]).
    liveness::install();
    // If the terminal is already gone (it disappeared while the splash or the
    // wizard was up), there is nothing to draw into or read from: exit
    // quietly.
    if liveness::lost() {
        return Ok(());
    }
    // Before the terminal is taken over: capture its original state and
    // install the guard so a panic or an external signal can restore it
    // (task 010).
    capture_terminal_state();
    install_abnormal_exit_guard();
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Show, EnableMouseCapture).map_err(AppError::Io)?;

    let result = run_inner(typeahead, config);

    // A driverless Basher shutting down is a clean exit, even when the final
    // write to the vanished terminal failed (see [`liveness`]): nobody is left
    // to see an error status, and a non-zero code would look like a crash to
    // whatever reaps the process.
    let result = if liveness::lost() { Ok(()) } else { result };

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
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();

    result
}

/// The core loop (separated so the cleanup in [`run`] always runs).
fn run_inner(typeahead: &[splash::SplashInput], config: &Config) -> Result<(), AppError> {
    let backend = CrosstermBackend::new(std::io::stdout());
    let terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;

    // Size the terminal grid to the area below the 1-row HUD.
    let size = terminal.size().map_err(AppError::Io)?;
    let (cols, rows) = terminal_area(size.width, size.height);

    let pty = Pty::spawn(rows, cols)?;
    let writer = pty.writer();
    // The status strip's cwd (task 016), read once at spawn and refreshed
    // on the HUD tick.
    let strip_cwd = pty.cwd();
    let mut state = TerminalState::new(rows as usize, cols as usize);
    // The startup banner (card 040/066): the wordmark above the first prompt,
    // injected as grid content so it scrolls away with output like a MOTD. The
    // splash's settle ends at the same top-left origin ([`brand::CHROME_TOP_ROWS`]),
    // so the two surfaces hand off without the wordmark ever vanishing.
    if banner_enabled(config.ui.banner) {
        if let Some(art) = brand::wordmark_for(cols, brand::unicode_ok()) {
            if usize::from(rows) > art.len() + 1 {
                state.feed(&brand::banner_bytes(
                    art,
                    theme::gradient(),
                    brand::color_ok(),
                ));
            }
        }
        if config.ui.banner == BannerMode::FirstLaunch {
            splash::mark_banner_seen();
        }
    }
    let seam = CommandNotFoundDetector::new();
    // The 127-line filter is enabled iff AI is enabled (DC-019); a disabled
    // filter is a byte pass-through (pure terminal, errors visible).
    let filter = LineFilter::new(AiAvailability::from_config(config).is_enabled());

    // Replay input typed during the splash (task 107, DC-092): every event is
    // fed to the line mirror so the first quick line is routed exactly like
    // any other, and its bytes are written to the shell as a real terminal
    // would keep type-ahead alive — except a submitting Enter, which is
    // withheld so the line stays live at the prompt and the user's next Enter
    // is routed.
    let mut watcher = builtins::LineWatcher::new();
    let splash_bytes = replay_splash_input(&mut watcher, typeahead);
    if !splash_bytes.is_empty() {
        writer.write(&splash_bytes)?;
    }

    // Ghost text (task 018): the suggestion thread's channel, and the
    // executable names of the PATH directories (the NL trigger's command
    // set) collected once at startup. A missing PATH variable degrades to
    // an empty set (everything then looks like natural language).
    let (ghost_tx, ghost_rx) = channel();
    // Describe call (task 021): the result channel of the in-flight
    // "what will this command do?" model call (the ghost pattern).
    let (describe_tx, describe_rx) = channel();
    // Compaction (task 022): the result channel of the in-flight manual
    // summary call (the same pattern).
    let (compact_tx, compact_rx) = channel();
    let mut known_commands =
        ghost::path_executable_names(&std::env::var("PATH").unwrap_or_default());
    // The user's aliases and functions live in the rc files, not on the PATH;
    // without them the router sends `ll` to the assistant instead of the shell
    // (DC-067). Resolve the shell exactly as the PTY spawn does (DC-098), so an
    // unset `$SHELL` cannot make the router read bash's rc files while a zsh
    // shell is running.
    let shell = crate::terminal::pty::shell();
    known_commands.extend(input::shell_defs::names(
        &shell,
        dirs::home_dir().as_deref(),
    ));

    let mut app = App {
        terminal,
        size: (size.width, size.height),
        pty,
        state,
        app_owns_screen: false,
        seam,
        filter,
        capture: OutputCapture::new(),
        last_exit: None,
        config: config.clone(),
        watcher,
        recall: Vec::new(),
        recall_loaded: false,
        recall_cursor: None,
        recall_stash: String::new(),
        notice: None,
        dirty: true,
        last_hud: Instant::now(),
        spinner_at: Instant::now(),
        animations: crate::anim::Animations::new(&config.ui),
        ai: None,
        context_usage: None,
        turn: None,
        quote_choice: None,
        exit_choice: None,
        deferred_action: None,
        panel_app: false,
        selection_dragging: false,
        selection_moved: false,
        panel_selection: None,
        last_was_ai: false,
        pending: PendingLine::new(),
        sidecar: None,
        sidecar_info: None,
        searxng: None,
        llama: None,
        gpu: gpu::detect(),
        gate_sender: None,
        read_only: false,
        afk: false,
        // The live approval policy (task 109, DC-096): seeded from the config
        // so `agent.approval_policy = auto` starts the session already in
        // AUTO, exactly as the settings row warns.
        policy: Arc::new(AtomicU8::new(
            ApprovalPolicy::from(config.agent.approval_policy).as_u8(),
        )),
        go_choice: None,
        ai_mode: false,
        quit_requested: false,
        palette: None,
        info_view: None,
        ai_prompt: String::new(),
        prompt_capture: PromptCapture::default(),
        ai_prompt_frozen_until: None,
        editor: AiEditor::new(),
        shell_log: Vec::new(),
        hovered: None,
        overlay_reasoning_row: None,
        panel_reasoning_row: None,
        undo_view: None,
        history_view: None,
        resume_view: None,
        modal_rect: None,
        modal_cells: None,
        strip_cwd,
        ghost: ghost::Ghost::new(),
        ghost_cache: ghost::SuggestionCache::new(),
        ghost_tx,
        ghost_rx,
        ghost_input_at: None,
        ghost_pending_at: None,
        known_commands,
        memory: journal::get()
            .map(|j| journal::memory::Memory::load(j.journal_dir()))
            .unwrap_or_else(journal::memory::Memory::disabled),
        ghost_remembered: false,
        ghost_stale: false,
        describe_tx,
        describe_rx,
        compact_open: false,
        compact_editor: AiEditor::new(),
        compact_gen: 0,
        compact_tx,
        compact_rx,
        compact_plan: None,
        compact_note: None,
        panel_open: false,
        panel_focus: PaneFocus::App,
        shell_foreground: true,
        panel_editor: AiEditor::new(),
        human: HumanLane::default(),
        human_busy: Arc::new(AtomicBool::new(false)),
        human_lease: None,
        panel_history: Vec::new(),
        panel_scroll: 0,
        panel_scroll_base: None,
        panel_body_len: 0,
        panel_new_below: false,
        panel_screen_lines: 0,
        approval_deferred: false,
        scrollback_new_lines: 0,
        output_window_lines: 0,
        output_window_at: Instant::now(),
    };

    // Pre-warm the terminal-service sidecar at startup (so a first turn never
    // waits on the uv/Python/package download). Only when the Open Terminal
    // tools are enabled and AI is on. `ensure_running` is serialized by a
    // process-wide lock, so the first turn's later call reuses this instance
    // (it blocks briefly, then proceeds) instead of re-downloading.
    if config.tools.open_terminal.enabled && AiAvailability::from_config(config).is_enabled() {
        if let Some(sidecar) = Sidecar::new() {
            app.sidecar = Some(sidecar.clone());
            std::thread::spawn(move || {
                let _ = sidecar.ensure_running();
            });
        }
    }

    // Pre-warm the managed web-search service the same way (DC-037): the
    // owner's rule is that both services start with Basher and die with it.
    // Only when web search is on AND Basher manages the instance — a
    // connected instance is the user's own server, never touched. Unlike the
    // Open Terminal sidecar this is NOT gated on the AI being enabled: the
    // wizard promised "it starts and stops with Basher" to whoever installed
    // it, so an installed instance is honored whether or not a model is
    // configured yet.
    if config.tools.searxng.enabled && config.tools.searxng.managed {
        if let Some(searxng) = SearxngSidecar::new() {
            app.searxng = Some(searxng.clone());
            std::thread::spawn(move || {
                let _ = searxng.ensure_running();
            });
        }
    } else if let Some(searxng) = SearxngSidecar::new() {
        // Basher does not manage web search any more, but a previous session
        // recorded an instance in the state file: that process is Basher's
        // own (we only ever record what we started), so stop it instead of
        // leaving it running for good. A connected instance has no state file
        // and is never touched.
        searxng.terminate();
    }

    // Pre-warm the managed local model (card 041, DC-053). The saved port is
    // adopted immediately so ghost text, describe, and manual compaction can
    // reach the endpoint while the weights are still loading; the agent turn
    // re-probes and starts/reuses the server for real.
    if app.config.llm.mode == LlmMode::Native {
        let local_id = app.config.llm.local_model.clone();
        if let Some(candidate) = local_id.as_deref().and_then(llamacpp::model) {
            if let Some(llama) = LlamaSidecar::new() {
                if let Some(info) = llama.recorded_instance() {
                    app.config.llm.base_url = info.base_url();
                }
                app.config.llm.model = candidate.id.to_owned();
                app.config.llm.api_key.clear();
                let ctx = app.config.llm.effective_context_size();
                let installed = llama.model_installed(candidate);
                let flavor = app.gpu.flavor;
                app.llama = Some(llama.clone());
                if installed {
                    std::thread::spawn(move || {
                        let _ = llama.ensure_running(candidate, ctx, flavor);
                    });
                } else {
                    app.notice = Some((
                        crate::i18n::ta(
                            "app-local-model-not-installed-open-settings-to",
                            &[("arg1", format!("{}", candidate.label))],
                        ),
                        Instant::now(),
                    ));
                }
            }
        } else {
            app.notice = Some((
                crate::i18n::t("app-local-model-mode-is-on-but-no").to_owned(),
                Instant::now(),
            ));
        }
    }

    loop {
        // The terminal that drives Basher can go away (the outer pty's master
        // closed — a driver that finished or died, a wrapper that
        // double-forked): a driverless Basher has no user to serve. Shut down
        // through the same teardown as a quit (PTY child killed, sidecar
        // stopped, terminal restored) instead of spinning forever in
        // crossterm's EOF busy loop (see [`liveness`]).
        if liveness::lost() {
            app.cleanup();
            return Ok(());
        }

        // Tracing (task 047): how long one pass of the loop takes. The poll
        // alone accounts for up to POLL_TIMEOUT, so a pass over ~50 ms means
        // real work (or starvation) happened.
        let iteration_at = std::time::Instant::now();

        // Drain all pending PTY output into the state machine and the AI
        // seam. Order matters (DC-012/DC-013): the seam sees the *raw* chunk
        // before the state machine does, and the 127-line filter (DC-019)
        // decides what the state machine (the grid) sees. A 404 with AI
        // enabled starts the turn right here (DC-032) and the filter simply
        // drops the chunk's 127 line — no suspension.
        while let Ok(chunk) = app.pty.receiver.try_recv() {
            // Task 063: the first output after a PTY write is the echo. Log
            // the write→echo latency so a slow echo is visible in the trace
            // (the doc in `trace.rs` promised this measurement; it did not
            // exist).
            if let Some(at) = app.pty.take_write_at() {
                crate::trace::slow("write→echo", at.elapsed(), Duration::from_millis(10));
            }
            // Task 085 (DC-072): a full-screen app owns the byte stream.
            // Basher's two taps into it are for the *shell's* output: an app's
            // own `command not found` line is a screen the app printed (never
            // filtered away, never a turn's trigger), and its cursor-addressed
            // frames are not the rolling capture `explain` reads (the side
            // panel takes a grid snapshot instead, task 058).
            if app.app_owns_screen {
                app.state.feed(&chunk);
            } else {
                let seam_hit = app.seam.feed(&chunk);
                if let Some(command) = &seam_hit {
                    app.on_command_not_found(command);
                }
                // The filter returns the display bytes (the 127 line, if any,
                // removed).
                let display = app.filter.feed(&chunk);
                if !display.is_empty() {
                    app.feed_grid(&display);
                    // Task 017: the capture shares the grid's tap — it sees
                    // exactly what the user saw (never the filtered 127 lines).
                    app.capture.feed(&display);
                }
            }
            app.dirty = true;
        }
        // Release any held-back partial line (the shell's fresh prompt never
        // ends with a line break) so it renders before the next frame — and,
        // when a turn just started, before the overlay anchors below it.
        let flushed = app.filter.flush();
        if !flushed.is_empty() {
            app.feed_grid(&flushed);
            app.capture.feed(&flushed);
            app.dirty = true;
        }

        // Full-screen app ownership (task 057, DC-047): the alt-screen bit
        // toggles live with the app's output, so the transition (and its
        // disarm/re-arm bookkeeping) is applied here, before any key can be
        // routed against a stale mode.
        app.sync_app_mode();
        // The gate's answerability follows the tty's owner (task 108, DC-093):
        // an approval raised while an app owns the screen is queued, not shown
        // as answerable.
        app.sync_gate();

        // A full-screen app owns the screen (DC-072): its frames are not ours
        // to animate, so a vacuum that started on the entering frame is
        // dropped (task 100) — and so is a cascade (task 101), whose mask
        // would sit over the app's screen.
        if app.app_owns_screen {
            app.animations.cancel(crate::anim::EffectId::Clear);
            app.animations.cancel(crate::anim::EffectId::Output);
        }

        // Drain the agent turn's events (non-blocking).
        if app.turn.is_some() {
            app.drain_turn_events();
        }

        // The sidecar info, handed over from the agent thread the moment the
        // service is up (task 111, DC-094): a mid-turn cancel builds the
        // service client from it, and `self.sidecar_info` alone only lands at
        // turn end.
        let sidecar_info = app
            .turn
            .as_ref()
            .and_then(|turn| turn.sidecar_info_rx.as_ref())
            .and_then(|receiver| receiver.try_recv().ok());
        if let Some(info) = sidecar_info {
            app.sidecar_info = Some(info);
        }

        // Ghost text (task 018): apply the suggestion thread's results and,
        // after the debounce, serve a cache hit or spawn a new translation.
        app.pump_ghost();

        // Compaction (task 022): apply the manual summary call's result
        // (the same mid-loop pump as the ghost and describe calls).
        app.pump_compaction();

        // Advance the animation registry (task 097, DC-084): tick whatever is
        // running and keep repainting while it is. Idle, this is a no-op —
        // no per-frame work and no extra wake.
        if app.animations.tick(Instant::now()) {
            app.dirty = true;
        }

        // Refresh the HUD once per second (the clock, and the status
        // strip's cwd, which follows the shell as it moves around).
        if app.last_hud.elapsed() >= HUD_TICK {
            app.last_hud = Instant::now();
            app.strip_cwd = app.pty.cwd();
            // Tracing (task 047): a memory sample every 5 s, so a runaway
            // sidecar shows up in the timeline next to the timings.
            if crate::trace::every(5) {
                if let Some(kb) = crate::hud::ram::tree_rss_kb() {
                    crate::trace::log(format!("rss {} kB (whole tree)", kb));
                }
            }
            app.dirty = true;
        }

        // Advance the turn's spinner while it has something to show as
        // alive: the reasoning line (nothing visible yet) or a running
        // command step (task 105). The animation is mid-loop, so no
        // event-driven redraw would otherwise happen between frames; once
        // both states are gone no `dirty` is set and the loop stays idle.
        if let Some(turn) = &mut app.turn {
            if turn_spinner_running(turn) && app.spinner_at.elapsed() >= SPINNER_TICK {
                app.spinner_at = Instant::now();
                turn.spinner_frame = (turn.spinner_frame + 1) % SPINNER_FRAMES.len();
                app.dirty = true;
            }
        }

        // Task 111 / DC-094: the escalation clock. Two seconds after a
        // cancel was requested, whatever is still running is SIGKILL'd (a
        // second press does the same immediately). The kill plan is
        // pid-matched and idempotent, so once every pid has been signalled
        // this is a cheap no-op.
        let escalate = match &app.turn {
            Some(turn) if !turn.running.is_empty() => turn.cancel.as_ref().is_some_and(|state| {
                !state.force_attempted
                    && state.requested_at.elapsed() >= crate::tools::open_terminal::CANCEL_ESCALATE
            }),
            _ => false,
        };
        if escalate {
            app.cancel_running_commands(true);
        }

        // Tracing (task 047): the process tree's memory, so a runaway
        // sidecar shows up in the timeline next to the timings.
        // Advance the ghost spinner while a suggestion is in flight (the
        // same mid-loop animation tick as the turn spinner).
        if app.ghost.is_pending() && app.spinner_at.elapsed() >= SPINNER_TICK {
            app.spinner_at = Instant::now();
            app.dirty = true;
        }

        // A one-line notice (BR-017) no longer expires on a timer: the reply
        // was too short-lived to read. It is cleared by the next key event
        // (see the `Event::Key` arm), so it stays until the user acts.

        // Paint whatever this iteration produced *before* blocking on
        // input: drawing after the poll (the old position) delayed them by
        // a whole poll timeout — a keystroke drained at the top then waited
        // in a fresh `event::poll` before the render that echoes it, which
        // measured as a ~33 ms typed-character latency.
        if app.dirty {
            // Tracing (task 047): a frame that takes tens of milliseconds is
            // what "the interface slugs" looks like in numbers.
            let frame_at = std::time::Instant::now();
            match app.draw() {
                Ok(()) => {
                    crate::trace::slow(
                        "frame (draw)",
                        frame_at.elapsed(),
                        std::time::Duration::from_millis(25),
                    );
                    app.dirty = app.prompt_capture.settling();
                }
                Err(err) => {
                    // A frame write can fail because the driving terminal
                    // vanished mid-iteration (EIO): that is a clean shutdown,
                    // not an error — tear down exactly like a quit.
                    if liveness::lost() {
                        app.cleanup();
                        return Ok(());
                    }
                    return Err(err);
                }
            }
        }

        // Block until a key, a resize, or PTY output arrives. Task 063: the
        // wake pipe makes shell output event-driven, so a slow echo or an
        // app's redraw is drained the moment it lands instead of at the next
        // timeout. The timeout only paces the periodic ticks (HUD, spinner,
        // notice).
        crate::trace::slow(
            "iteration",
            iteration_at.elapsed(),
            std::time::Duration::from_millis(50),
        );
        // While an animation runs, wake on the animation frame so the effect
        // ticks smoothly (task 097); idle, keep the normal timeout and block.
        let poll = if app.animations.animating() {
            ANIM_FRAME
        } else {
            POLL_TIMEOUT
        };
        let event = match liveness::wait(poll, Some(app.pty.wake()))? {
            InputWait::Event(evt) => Some(evt),
            // A wake means the PTY has output: the next pass drains it.
            InputWait::Timeout | InputWait::Wake => None,
            InputWait::Lost => {
                // The driving terminal disappeared while we were waiting:
                // nobody can see or drive the UI anymore.
                app.cleanup();
                return Ok(());
            }
        };

        if let Some(evt) = event {
            // Task 098: refresh who owns typed input (the shell, or a
            // foreground program) before the key/paste handlers run, so the
            // line mirror is disarmed the instant a command takes the
            // terminal and re-armed when the shell gets a fresh prompt back.
            app.sync_foreground();
            // A keypress snaps every running animation to its settled frame
            // (task 098/100): the user is driving, not watching, and a
            // movement behind the cursor is never worth a frame of
            // distraction.
            if matches!(&evt, Event::Key(_)) {
                app.animations.cancel_all();
            }
            match evt {
                Event::Resize(w, h) => {
                    // The size is updated together with the state machine so
                    // a draw never mixes a fresh tty size with a stale grid
                    // (task 010).
                    app.size = (w, h);
                    app.terminal
                        .resize(ratatui::layout::Rect::new(0, 0, w, h))
                        .map_err(AppError::Io)?;
                    // Task 058: a terminal that can no longer fit both panes
                    // closes the split (neither pane may drop below its
                    // minimum); the app gets its full width back.
                    if app.panel_open && panel_width(w).is_none() {
                        app.notice = Some((
                            crate::i18n::ta(
                                "app-the-terminal-is-too-narrow-for-the",
                                &[(
                                    "PANEL_MIN_TERMINAL_COLS",
                                    format!("{PANEL_MIN_TERMINAL_COLS}"),
                                )],
                            ),
                            Instant::now(),
                        ));
                        app.collapse_panel()?;
                    }
                    app.apply_layout()?;
                    // Task 101 (DC-088): the cascade's recorded pane was
                    // computed for the old size, so it reveals everything
                    // instead of masking a stale region.
                    app.animations.cancel(crate::anim::EffectId::Output);
                    app.dirty = true;
                }
                Event::Key(key) => {
                    // BR-017: a notice stays until the next key (or Esc) — it
                    // is no longer a 1.5 s flash. The key still does its own
                    // work below; a key that raises a new notice replaces this
                    // one instead of being swallowed.
                    if app.notice.is_some() {
                        app.notice = None;
                        app.dirty = true;
                    }
                    // Basher's own keys outrank a program's or an app's
                    // keyboard (task 108, DC-093). One pure policy — scroll,
                    // the bottom key, the ownership escape, a deferred gate —
                    // consulted here, *before* the `app_owns_screen` and
                    // `!shell_foreground` passthrough branches below. The
                    // modals above still own their keys first (the chain's
                    // order is the precedence).
                    let ownership = input::key_ownership(
                        &key,
                        app.gate_pending(),
                        app.tty_owner(),
                        app.scrolled_back(),
                    );
                    // The undo list owns the keyboard while open (DC-024):
                    // Esc/q close, ↑/↓/j/k move, Enter previews, r restores.
                    if app.undo_view.is_some() {
                        app.handle_undo_key(key);
                    } else if app.history_view.is_some() {
                        // The history picker owns the keyboard (task 019):
                        // typing narrows the list, Enter inserts (editable),
                        // Alt+Enter inserts and runs, Tab cycles the scope,
                        // Esc/q/Ctrl+R close — on close nothing was
                        // forwarded, so the shell's line is exactly what it
                        // was when the picker opened (the picker is opened
                        // *before* the watcher, so the mirror is not
                        // disarmed by it).
                        // The picker forwards the chosen line; the echo is
                        // event-driven now (task 063).
                        app.handle_history_key(key);
                    } else if app.resume_view.is_some() {
                        // The session picker owns the keyboard (task 020):
                        // typing narrows the list, ↑/↓/k/j move, Enter
                        // resumes, Esc/q close — nothing is forwarded to
                        // the shell (the line was killed when the picker
                        // opened).
                        app.handle_resume_key(key);
                    } else if app.info_view.is_some() {
                        // The reply overlay (BR-017) owns the keyboard:
                        // Esc/q close, arrows/PageUp/PageDown scroll. Nothing
                        // reaches the shell.
                        app.handle_info_key(key);
                    } else if app.exit_choice.is_some() {
                        // The quit confirmation (task 084) owns the keyboard
                        // before everything else, including a running turn:
                        // the assistant's `basher` request and the user's
                        // typed `exit` share this gate.
                        app.handle_exit_choice_key(key);
                    } else if app.go_choice.is_some() && app.handle_go_choice_key(key) {
                        // The `:go` confirmation (task 109, DC-096) consumes
                        // only its own keys — `y` enables AUTO, `n`/Esc
                        // cancels. Every other key falls through to the
                        // normal dispatch, so typing `:go` again confirms.
                    } else if app.quote_choice.is_some() {
                        app.handle_quote_choice_key(key);
                    } else if app.palette.is_some() {
                        // The command palette owns the keyboard (task 046):
                        // typing filters, arrows move, Enter runs, Esc
                        // closes. It is checked before the app-mode gate
                        // (task 057) and before the side panel (task 058): it
                        // is opened *over* a full-screen app and from the
                        // panel, and once open its keys must stay its own
                        // rather than leaking into the app or the editor.
                        app.handle_palette_key(key);
                    } else if app.panel_open && app.panel_focus == PaneFocus::Panel {
                        // The side panel owns the keyboard (task 058,
                        // DC-048): keys edit the panel prompt, scroll its
                        // transcript, answer an approval, cross back to the
                        // app (Esc), or close the panel (Ctrl+Alt+B). No
                        // panel key is ever written to the app's PTY.
                        if app.handle_panel_key(key)? {
                            app.cleanup();
                            return Ok(());
                        }
                    } else if let input::KeyOwnership::Scroll(gesture) = ownership {
                        // Scrolling is Basher's (task 108, DC-093):
                        // `Ctrl+Alt+↑/↓` (macOS `Ctrl+Shift+↑/↓`) scroll the
                        // viewport in every mode — app mode, over a foreground
                        // program, during a turn, panel closed — and are never
                        // forwarded; the page keys are also Basher's wherever
                        // there is scrollback. Over an alt-screen app they stay
                        // the app's (DC-097): that screen has no history, so the
                        // page keys did nothing there and broke every ncurses
                        // pager. This sits after the panel branch, which keeps
                        // `PageUp`/`PageDown` for its own transcript.
                        match gesture {
                            input::ScrollGesture::Up(n) => app.scroll_up(n),
                            input::ScrollGesture::Down(n) => app.scroll_down(n),
                            input::ScrollGesture::PageUp => app.scroll_page(true),
                            input::ScrollGesture::PageDown => app.scroll_page(false),
                        }
                    } else if matches!(ownership, input::KeyOwnership::Bottom) {
                        // `End` while the viewport is scrolled back (task 108,
                        // DC-093): return to the live output. At the live
                        // prompt `End` stays readline's end-of-line; over a
                        // full-screen app `key_ownership` never yields this
                        // branch (DC-097), because the alt screen has no
                        // scrollback and the app may bind `End` itself.
                        app.scroll_to_bottom();
                    } else if matches!(ownership, input::KeyOwnership::Reset) {
                        // The ownership escape (task 108, DC-093):
                        // `Ctrl+Alt+X` is Basher's in every mode — it is the
                        // way out of a stuck alternate screen, so it must
                        // outrank the passthrough branches below.
                        app.reset_terminal();
                    } else if matches!(ownership, input::KeyOwnership::GateDeferred) {
                        // A Basher gate is pending but a program or an app owns
                        // the tty (task 108, DC-093): the key is an answer, so
                        // it is swallowed rather than confirmed inside that
                        // program (a `y` per line is exactly the incident this
                        // card fixes). `Ctrl+C` is excluded by the policy, so
                        // the program can always be interrupted and the shell —
                        // and the gate — regained; the panel chord, the
                        // scrollback and the reset chord are all handled above.
                    } else if app.app_owns_screen {
                        // A full-screen app owns the keyboard (task 057,
                        // DC-047). The whole Basher keyboard surface above
                        // (modals) and below (hotkeys, ghost text, the line
                        // mirror, intent routing, shell/journal
                        // bookkeeping) is bypassed: exactly one chord is
                        // Basher's, everything else is the app's, byte for
                        // byte. In particular Ctrl+Q is 0x11 (not Quit) and
                        // Ctrl+X is 0x18 (not explain). No `KILL_LINE` is
                        // ever written here. Making Ctrl+X unreachable also
                        // keeps `OutputCapture` out of a turn started over an
                        // app: it splits on newlines and cannot represent a
                        // cursor-addressed screen (the side panel attaches a
                        // grid snapshot instead, task 058).
                        //
                        // This branch sits before the running-turn branch on
                        // purpose (task 058): a panel turn can run in the
                        // background while `Esc` has given the app focus
                        // back, and the app must still own every key then.
                        //
                        // The app's DECCKM bit decides the cursor-key
                        // encoding (BR-012): ncurses apps (`less`, `htop`)
                        // bind only the application form.
                        match input::app_mode_key_action(&key, app.state.app_cursor_keys()) {
                            // The one crossing key (task 058): it toggles the
                            // side panel — opening and focusing it, or
                            // closing it and restoring the full-width app.
                            input::AppKeyAction::PanelToggle => app.toggle_panel()?,
                            input::AppKeyAction::Forward(bytes) => {
                                crate::trace::log(format!(
                                    "forward: app mode {} ({} bytes)",
                                    key_class(&key),
                                    bytes.len()
                                ));
                                writer.write(&bytes)?;
                            }
                            input::AppKeyAction::None => {}
                        }
                    } else if !app.shell_foreground {
                        // A foreground program — `scp`, `ssh`, `sudo`,
                        // `passwd`, a REPL, `cat` — owns the tty (task 098),
                        // not the shell's readline. Every key is that
                        // program's, byte for byte: Basher's line mirror,
                        // `:`-builtins, ghost text and the intent router are
                        // all bypassed, or an answer typed at a password
                        // prompt would be mirrored and — being no command —
                        // sent to the assistant in plain sight. The mirror is
                        // disarmed on every key, so even an Enter racing the
                        // program's exit cannot fire on that line. The panel
                        // chord stays Basher's, exactly as over a full-screen
                        // app.
                        app.watcher.disarm();
                        app.ghost.abort();
                        match input::app_mode_key_action(&key, app.state.app_cursor_keys()) {
                            input::AppKeyAction::PanelToggle => app.toggle_panel()?,
                            input::AppKeyAction::Forward(bytes) => {
                                crate::trace::log(format!(
                                    "forward: foreground program {}{} ({} bytes)",
                                    key_class(&key),
                                    if input::is_interrupt_key(&key) {
                                        " [interrupt]"
                                    } else {
                                        ""
                                    },
                                    bytes.len()
                                ));
                                writer.write(&bytes)?;
                            }
                            input::AppKeyAction::None => {}
                        }
                    } else if input::is_panel_key(&key) {
                        // Task 058 / task 089 (DC-076): the panel chord is
                        // Basher's everywhere Basher's keyboard is — at the
                        // prompt, in AI mode and while a turn runs (so the turn
                        // can be watched in the panel). Handled in front of the
                        // turn branch and the shell's line: the ALT-dropping
                        // key mapper would otherwise type a bare `b` into the
                        // shell line, and the turn branch swallows every key it
                        // is not interested in. (In app mode the branch above
                        // already took it, DC-047.)
                        app.toggle_panel()?;
                    } else if input::is_copy_key(&key) {
                        // Task 088 (DC-075): the selection's keyboard path —
                        // the drag already copies on release, but a later click
                        // (or a scroll) can drop the selection, so the key must
                        // work whenever the prompt is Basher's: at the prompt,
                        // in AI mode, and while a turn runs. In app mode the
                        // app owns every key (DC-047), and the mouse covers it.
                        app.copy_selection();
                    } else if app.turn.is_some()
                        && (input::is_palette_key(&key)
                            || input::topbar_action(&key) == Some(TopbarAction::Settings))
                    {
                        // Task 086 (DC-073): the two modal surfaces open during
                        // a turn as well, so the keyboard and the mouse finally
                        // agree (the topbar click already worked; `F1` and
                        // `Alt+S` were silently swallowed by the turn branch).
                        // The turn keeps running and the strip keeps saying so
                        // (`assistant: working… · Esc stops`); the modal owns
                        // the screen while it is open. `open_settings` refuses
                        // on its own while a turn runs (it takes the whole
                        // terminal), and both refuse while an approval is up.
                        match input::topbar_action(&key) {
                            Some(action) => match app.activate_topbar_action(action)? {
                                TopbarOutcome::Quit => {
                                    app.cleanup();
                                    return Ok(());
                                }
                                TopbarOutcome::None => {}
                            },
                            None => app.open_palette(),
                        }
                    } else if app.turn.is_some() {
                        // During a turn the panel owns the keyboard: no key
                        // reaches the PTY (the shell would execute it behind
                        // the panel).
                        app.handle_turn_key(key);
                    } else if app.compact_open {
                        // The compaction steering prompt owns the keyboard
                        // (task 022): nothing reaches the shell while it is
                        // open (Enter submits, Esc cancels).
                        app.handle_compact_key(key);
                    } else if app.compact_note.is_some() && app.handle_compact_note_key(&key) {
                        // The compacted-context note's keys (task 022): Tab
                        // expands the full summary, Esc/Enter dismiss.
                        // Display-only: every other key falls through to the
                        // normal routing.
                    } else if !app.ai_mode && input::is_history_key(&key) {
                        // Ctrl+R: the fuzzy history picker (task 019) — the
                        // same gate as the topbar hotkeys (no turn, no
                        // modal). In AI mode the key is *reserved* (does
                        // nothing): the AI editor has no history of its
                        // own, and the picker inserts into the shell
                        // prompt, which AI mode does not show (task 020/023
                        // may revisit it).
                        app.open_history();
                    } else if let Some(action) = input::topbar_action(&key) {
                        // Topbar hotkeys (Alt+S/A/R): the same shared
                        // actions as the clickable segments, only at the
                        // prompt — a running turn or an open choice owns
                        // the keyboard (handled above).
                        match app.activate_topbar_action(action)? {
                            TopbarOutcome::Quit => {
                                app.cleanup();
                                return Ok(());
                            }
                            TopbarOutcome::None => {}
                        }
                    } else if input::explain_key_gate(&key, app.ai_mode, app.turn.is_some()) {
                        // Ctrl+X: explain the last output (task 017) — the
                        // same gate as the topbar hotkeys (no turn, no
                        // modal), and in AI mode the key does nothing (the
                        // gate excludes it: those users already have the
                        // conversation).
                        app.explain_last_output();
                    } else if input::compact_key_gate(&key, app.turn.is_some()) {
                        // Ctrl+K: the compaction steering prompt (task
                        // 022) — only at the prompt (a running turn owns the
                        // keyboard, handled above), in shell mode AND AI
                        // mode alike (both have a conversation to compact;
                        // with none, a notice).
                        app.open_compaction();
                    } else if input::is_ai_mode_toggle(&key) {
                        // Ctrl+Space toggles AI mode (DC-021), only at the
                        // prompt: a running turn or an open choice owns the
                        // keyboard (handled above), and the key is a
                        // legitimate shell key otherwise.
                        app.toggle_ai_mode()?;
                    } else if input::is_palette_key(&key) {
                        // F1: the command list, in shell mode and AI mode
                        // alike (and, in app mode, F1 belongs to the app —
                        // the app-mode gate above handles that).
                        app.open_palette();
                    } else if app.prompt_lane_owns(&key) {
                        // The human lane at the shell prompt (task 110,
                        // DC-095): the text the lane still owns after the turn
                        // that typed it — the line being typed and the queued
                        // prompts — keeps its own keys (Enter submits, Esc
                        // drops, the editor keys edit). Nothing reaches the
                        // PTY while the lane owns the line, and an empty lane
                        // is invisible: without it this branch never runs.
                        app.handle_prompt_lane_key(key);
                    } else if app.ai_mode {
                        // AI mode: Basher owns the input line — no key
                        // reaches the shell (the agent runs commands through
                        // its own tools).
                        if app.handle_ai_mode_key(key) {
                            app.cleanup();
                            return Ok(());
                        }
                    } else if app.recall_key(&key) {
                        // BR-016: ↑/↓ (and only ↑/↓) recall Basher's own
                        // history — the shell commands, the `:`-builtins and
                        // the prose turns alike. Consumed here so the shell's
                        // readline never sees the key.
                    } else if let Some(action) = app.ghost_key_action(&key) {
                        // Ghost text (task 018): `Esc` dismisses the
                        // suggestion (nothing is written), and `Tab`/`→` at
                        // end-of-line accepts it — the completion bytes
                        // become real shell input. Every other key falls
                        // through to the normal routing, where
                        // `ghost_input_changed` dismisses the suggestion.
                        match action {
                            GhostKeyAction::Accept(bytes) => {
                                writer.write(&bytes)?;
                            }
                            GhostKeyAction::Dismiss => {}
                        }
                    } else if let Some(builtin) = app.watcher.observe(&key) {
                        // BR-016: the Enter is swallowed, so this is the only
                        // place the `:`-command can be captured for the ↑/↓
                        // recall — a built-in was never in the shell's history.
                        if let Some(line) = app.watcher.take_builtin_line() {
                            app.record_recall(&line);
                        }
                        // Built-in `:`-commands (DC-011): swallow the Enter
                        // (it must not reach the shell) and erase the
                        // half-typed command with readline's kill-line.
                        writer.write(KILL_LINE)?;
                        // A new prompt line is starting (task 018): cancel
                        // any in-flight suggestion of the half-typed line.
                        app.ghost.abort();
                        app.ghost_input_at = None;
                        app.ghost_pending_at = None;
                        app.ghost_remembered = false;
                        app.ghost_stale = false;
                        if app.run_builtin(builtin) {
                            app.cleanup();
                            return Ok(());
                        }
                    } else {
                        // Ghost text (task 018): this key (a printable
                        // char, Backspace, Enter, or a control key) reaches
                        // the shell — dismiss any suggestion, cancel an
                        // in-flight request, and restart the debounce clock.
                        app.ghost_input_changed();
                        // A completed line (Enter on a non-empty, non-
                        // builtin line): sticky-conversation bookkeeping
                        // (DC-016, amended by DC-033). The line is recorded
                        // as pending for the 127 seam, and the conversation
                        // keeps running — a real command no longer clears
                        // it; `:new` is the explicit reset.
                        let mut intercepted = false;
                        let mut submitted: Option<String> = None;
                        if let Some(sub) = app.watcher.take_submitted_line() {
                            let mirrored = sub.line;
                            // Task 107 (DC-092): an `Exact` mirror is
                            // trusted; a `Stale` one may not hold what the
                            // shell does, so it is reconciled with the grid
                            // *before* anything is routed. `None` means the
                            // stale line could not be read back — never a
                            // silent forward (the ask gate below).
                            let route_line: Option<String> = if sub.confidence
                                == builtins::Confidence::Exact
                            {
                                Some(mirrored.clone())
                            } else {
                                crate::trace::log(format!(
                                    "mirror: Enter at Stale confidence ({} mirrored chars)",
                                    mirrored.chars().count()
                                ));
                                let recovered = app.recover_prompt_line();
                                crate::trace::log(format!(
                                    "mirror: grid anchor {}, fallback {}, recovered {} chars",
                                    recovered.anchor_found,
                                    !recovered.settled_anchor,
                                    recovered.text.chars().count()
                                ));
                                if recovered.text.trim().is_empty() {
                                    crate::trace::log(
                                        "mirror: stale line not readable — asking, never forwarding",
                                    );
                                    None
                                } else {
                                    Some(recovered.text)
                                }
                            };
                            match route_line {
                                Some(line) => {
                                    // BR-016: every submitted line (a shell
                                    // command, a prose turn, or a `:`-line
                                    // recovered at a stale Enter) joins the ↑/↓
                                    // recall.
                                    app.record_recall(&line);
                                    // BR-019: a `:`-line reconciled from the
                                    // grid is a built-in exactly as an exact one
                                    // is, so parse it *before* the router —
                                    // otherwise `intent::route` hands any
                                    // `:`-line to bash (`:notes: command not
                                    // found`), which is what made the built-ins
                                    // look flaky after an unmodelled key (↑
                                    // history recall, Tab) degraded the mirror.
                                    if let Some(builtin) = builtins::parse_line(&line) {
                                        // The same swallow the exact path does:
                                        // erase the half-typed line, re-arm the
                                        // mirror at the now-empty prompt, run it.
                                        let _ = app.pty.writer().write(KILL_LINE);
                                        app.ghost.abort();
                                        app.ghost_input_at = None;
                                        app.ghost_pending_at = None;
                                        app.ghost_remembered = false;
                                        app.ghost_stale = false;
                                        app.watcher.rearm_at_prompt();
                                        app.dirty = true;
                                        if app.run_builtin(builtin) {
                                            app.cleanup();
                                            return Ok(());
                                        }
                                        intercepted = true;
                                    } else {
                                        app.pending.submit(&line);
                                        // A definition typed at the prompt changes
                                        // the shell's command set: keep the router
                                        // in step for the next line (DC-067).
                                        input::shell_defs::learn(&line, &mut app.known_commands);
                                        // Intent routing (task 051): decide where
                                        // the line goes *before* the shell sees
                                        // it. A phrase never costs a bash round
                                        // trip (or a `command not found` flash), a
                                        // command-shaped sentence asks (Enter = the
                                        // shell), and with the assistant off every
                                        // line is the shell's, as before.
                                        let ai_on =
                                            AiAvailability::from_config(&app.config).is_enabled();
                                        let route = input::intent::route(
                                            &line,
                                            &|word| app.known_commands.contains(word),
                                            input::intent::Context {
                                                ai_enabled: ai_on,
                                                after_ai: app.last_was_ai,
                                            },
                                        );
                                        let enter = match input::from_key(key) {
                                            InputAction::Raw(bytes) => Some(bytes),
                                            _ => None,
                                        };
                                        match (route, enter) {
                                            (input::intent::Route::Ai, Some(_)) => {
                                                // Straight to the assistant: the
                                                // line never reaches bash, so
                                                // erase the half-typed text it
                                                // echoed and start the turn on a
                                                // clean prompt.
                                                app.pending.take();
                                                let _ = app.pty.writer().write(KILL_LINE);
                                                app.watcher.rearm_at_prompt();
                                                app.ghost.abort();
                                                app.dirty = true;
                                                app.start_turn(line.clone());
                                                intercepted = true;
                                            }
                                            (input::intent::Route::Ask(reason), Some(enter)) => {
                                                // The Enter is withheld until the
                                                // user answers; declining hands it
                                                // over, so the shell behaviour is
                                                // one keypress away and never a
                                                // surprise.
                                                app.quote_choice = Some(QuoteChoice {
                                                    prompt: input::intent::ask_line(reason, &line),
                                                    line: line.clone(),
                                                    release: enter,
                                                });
                                                app.dirty = true;
                                                intercepted = true;
                                            }
                                            _ => {}
                                        }
                                        submitted = Some(line);
                                    }
                                }
                                None => {
                                    // The stale line could not be reconciled:
                                    // ask with the best-known text rather than
                                    // forward it blind (DC-080's gate, task
                                    // 107). The Enter is withheld, exactly as
                                    // the quote stop withholds it.
                                    if let InputAction::Raw(enter) = input::from_key(key) {
                                        app.quote_choice = Some(QuoteChoice {
                                            prompt: input::intent::ask_line(
                                                input::intent::AskReason::Unsure,
                                                &mirrored,
                                            ),
                                            line: mirrored.clone(),
                                            release: enter,
                                        });
                                        app.dirty = true;
                                        intercepted = true;
                                    }
                                    submitted = Some(mirrored);
                                }
                            }
                        }
                        if !intercepted {
                            // The line reaches the shell: record it for the
                            // AI-mode context injection (DC-021).
                            if let Some(line) = submitted {
                                // The one bookkeeping path for a human shell
                                // line (task 110, DC-095): the same call the
                                // lane's `run_human_now` makes, so the two
                                // entry points cannot drift — the sticky
                                // flags, the shell log, the prompt accent and
                                // the journal (DC-024, `human`).
                                app.note_human_command(&line);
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
                }
                Event::Paste(text) => {
                    if app.exit_choice.is_some()
                        || app.go_choice.is_some()
                        || app.quote_choice.is_some()
                        || app.approval_deferred
                    {
                        // An open choice owns the keyboard (DC-020, task 084),
                        // and a deferred gate must not let pasted text confirm
                        // something inside a program or an app (task 108,
                        // DC-093): text pasted under either must not land in
                        // the shell line, the AI editor or the owner's PTY.
                    } else if app.turn.is_none() {
                        if app.panel_open && app.panel_focus == PaneFocus::Panel {
                            // The panel has focus (task 058): the paste goes
                            // into its prompt, never into the app's PTY.
                            app.panel_editor.insert_paste(&text);
                            app.dirty = true;
                        } else if app.app_owns_screen {
                            // A full-screen app owns the screen (task 057):
                            // the paste is raw app input, never AI-editor
                            // text — even when AI mode was left on before
                            // the app started. No ghost bookkeeping either.
                            if let InputAction::Raw(bytes) = input::from_paste(&text) {
                                writer.write(&bytes)?;
                            }
                        } else if !app.shell_foreground {
                            // A foreground program owns the tty (task 098):
                            // the paste is its input — forward it verbatim
                            // and mirror nothing, so a pasted password can
                            // never reach the assistant (neither the router
                            // nor ghost text).
                            if let InputAction::Raw(bytes) = input::from_paste(&text) {
                                writer.write(&bytes)?;
                            }
                        } else if app.ai_mode {
                            // AI mode: the paste goes into the editor, not
                            // the shell (newlines collapse to spaces).
                            app.editor.insert_paste(&text);
                            app.dirty = true;
                        } else if let InputAction::Raw(bytes) = input::from_paste(&text) {
                            writer.write(&bytes)?;
                            // A bracketed paste is text the shell's readline
                            // inserts at the cursor: mirror it so the
                            // pre-shell intent routing (DC-044) sees the
                            // whole line on the next Enter, not just its
                            // first word (task 064).
                            app.watcher.observe_paste(&text);
                            // A paste reaches the shell (task 018): dismiss
                            // any suggestion and cancel an in-flight one.
                            app.ghost_input_changed();
                        }
                    }
                }
                Event::Mouse(mouse) => {
                    // Mouse routing (task 009): the topbar row always
                    // belongs to basher; over an app that tracks the
                    // mouse, grid events are encoded in the app's
                    // requested format and forwarded to the PTY (with
                    // Shift+wheel kept as the viewport escape hatch);
                    // without tracking, the wheel scrolls basher's own
                    // viewport (today's behavior). DC-060: routed while a
                    // turn runs too — the topbar, the side panel, and the
                    // transcript's `> Reasoning…` marker stay reachable,
                    // and forwarding to a mouse-tracking app is unchanged.
                    let mode = app.state.mouse_mode();
                    let (width, height) = app
                        .terminal
                        .size()
                        .map(|s| (s.width, s.height))
                        .unwrap_or((0, 0));
                    let terminal_height = height;
                    let grid = grid_rect(width, height);
                    let (main, panel) = if app.panel_open {
                        split_areas(grid)
                    } else {
                        (grid, None)
                    };
                    // The side panel is Basher's surface (task 058): clicks
                    // focus it, the wheel scrolls its transcript, and nothing
                    // on it is ever forwarded to the app. A click on the app
                    // pane gives the keyboard back to the app.
                    let on_panel = panel.is_some_and(|panel| {
                        mouse.column >= panel.x
                            && mouse.column < panel.x + panel.width
                            && mouse.row >= panel.y
                            && mouse.row < panel.y + panel.height
                    });
                    if on_panel {
                        match mouse.kind {
                            MouseEventKind::Down(MouseButton::Left) => {
                                // DC-060: a click on the panel's `>
                                // Reasoning…` marker toggles the streamed
                                // reasoning (Tab does the same).
                                if app.turn.is_some()
                                    && app.panel_reasoning_row.is_some_and(|row| row == mouse.row)
                                {
                                    if let Some(turn) = app.turn.as_mut() {
                                        turn.reasoning_expanded = !turn.reasoning_expanded;
                                    }
                                    app.dirty = true;
                                } else if let Some(area) = panel {
                                    // Task 090 (DC-077): anywhere else in the
                                    // panel starts a transcript selection
                                    // (a release copies after a real drag).
                                    app.handle_panel_selection_mouse(&mouse, area);
                                }
                                if app.panel_focus != PaneFocus::Panel {
                                    app.panel_focus = PaneFocus::Panel;
                                    app.dirty = true;
                                }
                            }
                            MouseEventKind::Drag(MouseButton::Left) => {
                                if let Some(area) = panel {
                                    app.handle_panel_selection_mouse(&mouse, area);
                                }
                            }
                            MouseEventKind::Up(MouseButton::Left) => {
                                if let Some(area) = panel {
                                    app.handle_panel_selection_mouse(&mouse, area);
                                }
                            }
                            MouseEventKind::ScrollUp => {
                                app.panel_scroll_by(PANEL_SCROLL_STEP as isize);
                            }
                            MouseEventKind::ScrollDown => {
                                app.panel_scroll_by(-(PANEL_SCROLL_STEP as isize));
                            }
                            _ => {}
                        }
                    } else {
                        if panel.is_some()
                            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                            && app.panel_focus != PaneFocus::App
                        {
                            app.panel_focus = PaneFocus::App;
                            app.dirty = true;
                        }
                        match route_mouse(mode, &mouse, terminal_height) {
                            MouseRoute::Topbar => {
                                if app.handle_topbar_mouse(&mouse) {
                                    app.cleanup();
                                    return Ok(());
                                }
                            }
                            MouseRoute::Viewport => match input::from_mouse(mouse) {
                                InputAction::ScrollUp(n) => app.scroll_up(n),
                                InputAction::ScrollDown(n) => app.scroll_down(n),
                                _ => {}
                            },
                            MouseRoute::Forward => {
                                // Task 088 (DC-075): `Shift` is the same
                                // escape hatch the wheel already has — with
                                // it held, the gesture is Basher's, so a
                                // `Shift`+drag selects with Basher's own
                                // renderer (and copies on release) even over
                                // an app that tracks the mouse.
                                if mouse.modifiers.contains(KeyModifiers::SHIFT)
                                    && is_selection_gesture(mouse.kind)
                                {
                                    app.handle_selection_mouse(&mouse, main);
                                } else {
                                    // DC-060: while a turn runs the wheel is
                                    // still forwarded (scrolling an app the AI
                                    // drives is harmless and useful), but a click
                                    // or motion is not — it would be a new way to
                                    // interfere with the very app the turn is
                                    // driving (DC-019: the turn owns the input).
                                    let wheel = forwards_to_a_running_turn(mouse.kind);
                                    if app.turn.is_none() || wheel {
                                        // Translate the pointer into the app
                                        // pane's coordinates (the panel's origin
                                        // and the chrome rows are subtracted) and
                                        // clamp to the pane's size.
                                        let x = mouse
                                            .column
                                            .saturating_sub(main.x)
                                            .min(main.width.saturating_sub(1));
                                        let y = mouse
                                            .row
                                            .saturating_sub(main.y)
                                            .min(main.height.saturating_sub(1));
                                        let sgr = mode.contains(TermMode::SGR_MOUSE);
                                        if let Some(bytes) =
                                            input::encode_mouse_report(mouse, sgr, (x, y))
                                        {
                                            writer.write(&bytes)?;
                                        }
                                    }
                                }
                            }
                            MouseRoute::Ignore => {
                                // DC-060: while a turn runs, a left click on
                                // the inline transcript's `> Reasoning…`
                                // marker toggles the streamed reasoning (the
                                // marker's row is composed and stored by
                                // `draw`).
                                let marker =
                                    matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                                        && app.turn.is_some()
                                        && app
                                            .overlay_reasoning_row
                                            .is_some_and(|row| row == mouse.row);
                                if marker {
                                    if let Some(turn) = app.turn.as_mut() {
                                        turn.reasoning_expanded = !turn.reasoning_expanded;
                                    }
                                    app.dirty = true;
                                } else if is_selection_gesture(mouse.kind) {
                                    // Task 088 (DC-075): nothing else wants
                                    // this gesture — no app tracks the mouse,
                                    // it is not the wheel, and it is not a
                                    // transcript marker — so it selects the
                                    // grid (and a release copies).
                                    app.handle_selection_mouse(&mouse, main);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // A quit the user confirmed (the `exit`/`:exit` choice, or the
        // assistant's `basher` tool — task 084) tears down exactly like
        // Ctrl+Q. Checked here so every source lands in one place: the key
        // handler, `end_turn` (a deferred tool request), or a mouse click on
        // the topbar's quit.
        if app.quit_requested {
            app.cleanup();
            return Ok(());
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

/// An open "talk to the assistant?" choice for a submitted line with an
/// unterminated quote (DC-020, kept by DC-032). A detected `command not found`
/// no longer asks: with AI enabled it starts the turn directly.
#[derive(Debug, Clone)]
pub struct QuoteChoice {
    /// The full choice prompt line (shown reverse-video).
    prompt: String,
    /// The typed line — the AI input if the choice is accepted.
    line: String,
    /// The intercepted Enter, released to the shell on decline (today's PS2
    /// behavior: the Enter was swallowed, never sent).
    release: Vec<u8>,
}

/// The choice prompt line for a submitted line with an unterminated quote
/// (DC-020). The line is shown as-is — wrapping it in quotes would misquote
/// it (it contains the very quote that broke the shell).
#[must_use]
pub fn quote_choice_line(line: &str) -> String {
    crate::i18n::ta(
        "app-unterminated-quote-line-talk-to-the-assistant",
        &[("line", format!("{line}"))],
    )
}

/// The words that ask Basher to quit when they are typed in AI mode (task
/// 084), where every line would otherwise go to the model as chat. Trimmed and
/// case-insensitive; `:`-commands (`:exit`, `:quit`, `:q`) are the built-in
/// path and never reach here.
#[must_use]
pub fn is_exit_word(line: &str) -> bool {
    let word = line.trim();
    ["exit", "quit", "logout"]
        .iter()
        .any(|candidate| word.eq_ignore_ascii_case(candidate))
}

/// An open "quit Basher?" confirmation (task 084).
///
/// One gate serves both sources: the user's own words (`exit` in AI mode,
/// `:exit`/`:quit`/`:q` anywhere) and the assistant's `basher` tool. Nothing
/// that asks Basher to disappear acts before this is accepted — the app's
/// teardown is Ctrl+Q's, and it only runs on `y`.
#[derive(Debug, Clone)]
pub struct ExitChoice {
    /// The full confirmation line (shown reverse-video).
    pub prompt: String,
}

/// The confirmation line. `source` names who asked, so the gate can never be
/// mistaken for something the user typed when the assistant asked instead.
#[must_use]
pub fn exit_choice_line(source: Option<&str>) -> String {
    match source {
        Some(who) => crate::i18n::ta(
            "app-who-asked-to-quit-basher-quit-y",
            &[("who", format!("{who}"))],
        ),
        None => crate::i18n::t("app-quit-basher-y-n").to_owned(),
    }
}

/// What a key press does to the open quit confirmation: `y`/`Y` accepts,
/// `n`/`N`/`Esc`/`Enter` declines, anything else keeps it waiting (task 084).
///
/// Deliberately the same key set as [`quote_choice_decision`] — and
/// deliberately an explicit `y`: the safe default for a destructive choice is
/// that a stray Enter declines. The one addition is Ctrl+Q, the app's own quit
/// chord: with the gate already open it is an unambiguous yes.
#[must_use]
pub fn exit_choice_decision(key: &KeyEvent) -> ChoiceDecision {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('q') {
        return ChoiceDecision::Accept;
    }
    quote_choice_decision(key)
}

/// What a `:go` request does (task 109, DC-096). Pure, so the confirmation
/// flow is testable without an App.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoRequest {
    /// AUTO is already on — nothing to do but say so.
    AlreadyOn,
    /// A confirmation is already open: this repeat `:go` *is* the
    /// confirmation (requirement 3's "or a repeat `:go`").
    Confirm,
    /// No confirmation open: raise the gate and explain what AUTO means.
    Ask,
}

/// Classify a `:go` request against the current state.
#[must_use]
fn go_request(auto_on: bool, confirming: bool) -> GoRequest {
    if auto_on {
        GoRequest::AlreadyOn
    } else if confirming {
        GoRequest::Confirm
    } else {
        GoRequest::Ask
    }
}

/// An open `:go` confirmation (task 109, DC-096).
///
/// Enabling AUTO is the loudest thing a session can do, so it never happens on
/// one keystroke: `:go` prints what it means and waits for `y` (or a repeat
/// `:go`). The gate shares [`quote_choice_decision`]'s key set, so a stray
/// Enter declines — the safe default.
#[derive(Debug, Clone)]
pub struct GoChoice {
    /// The full explanation line (shown reverse-video, like the other gates).
    pub prompt: String,
}

/// The `:go` confirmation line (task 109, DC-096): one sentence of what AUTO
/// means, and the two keys that accept it.
#[must_use]
pub fn go_choice_line() -> String {
    crate::i18n::t("app-auto-the-assistant-runs-its-commands-with").to_owned()
}

/// What a key press does to the open `:go` confirmation (task 109, DC-096):
/// `y`/`Y` accepts, `n`/`N`/`Esc` declines, and **every other key is not the
/// gate's** — it falls through to the normal dispatch.
///
/// That last part is what makes requirement 3's "or a repeat `:go`" real: the
/// gate does not own the keyboard, so typing `:go` again reaches the built-in
/// dispatch and confirms. Enter is not a decline either (it is the shell's own
/// key): the safe default for a stray Enter is to leave the gate waiting.
#[must_use]
pub fn go_choice_decision(key: &KeyEvent) -> Option<ChoiceDecision> {
    if !matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT) {
        return None;
    }
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(ChoiceDecision::Accept),
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(ChoiceDecision::Decline),
        _ => None,
    }
}

/// What a key press does to the open quote choice (DC-020): `y` accepts,
/// `n`/`N`/`Esc`/`Enter` decline, anything else keeps the choice waiting.
/// Unmodified keys only — `Ctrl+Y` is a shell binding, not an acceptance.
#[must_use]
pub fn quote_choice_decision(key: &KeyEvent) -> ChoiceDecision {
    if !matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT) {
        return ChoiceDecision::Keep;
    }
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => ChoiceDecision::Accept,
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter => {
            ChoiceDecision::Decline
        }
        _ => ChoiceDecision::Keep,
    }
}

/// The smallest grid dimension we ever hand to the PTY or the alacritty grid.
///
/// `Grid::last_column` subtracts one from the column count, so a grid with zero
/// columns panics with "attempt to subtract with overflow" on the very first
/// frame. A degenerate outer size (a pty whose `winsize` was never set, a
/// non-interactive launcher, a 0x0 or 1x1 report) must therefore never reach the
/// grid; two is the smallest sane dimension.
const MIN_GRID_DIM: u16 = 2;

/// What a key press does to the open quote choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceDecision {
    /// `y`: start the AI turn with the typed line (it never reached the
    /// shell).
    Accept,
    /// `n`/`N`/`Esc`/`Enter`: release the intercepted Enter to the shell
    /// (PS2 behavior), no turn starts.
    Decline,
    /// Anything else: the choice stays open (modal).
    Keep,
}

/// Whether the startup banner (the wordmark above the first prompt) shows this
/// launch (card 040/066).
#[must_use]
fn banner_enabled(mode: BannerMode) -> bool {
    match mode {
        BannerMode::Always => true,
        BannerMode::Never => false,
        BannerMode::FirstLaunch => !splash::banner_seen(),
    }
}

/// Whether the splash should settle into the startup banner, or end on the
/// centred wordmark (DC-057).
///
/// The settle exists only to hand the wordmark to the banner's top-left origin,
/// so it is skipped whenever nothing will paint that banner next: the
/// onboarding wizard takes the screen (first launch, or `--wizard`), and
/// `ui.banner = never` paints no art at all. Deciding it here keeps one
/// predicate for "the banner shows", the same one [`banner_enabled`] uses, so
/// the two surfaces cannot drift.
#[must_use]
pub(crate) fn splash_ending(wizard_runs: bool, banner: BannerMode) -> splash::Ending {
    if wizard_runs || !banner_enabled(banner) {
        splash::Ending::Stay
    } else {
        splash::Ending::Settle
    }
}

/// Compute the terminal-grid area from the full terminal size (minus the
/// HUD row and the status strip row).
///
/// The HUD owns the top row and the status strip (task 016) the bottom
/// row, so the shell grid gets `height - 2` rows and the full width. Both
/// rows are reserved from the first frame — the grid never shifts
/// mid-session. Every step saturates and the result is clamped to at least
/// [`MIN_GRID_DIM`] on both axes, so a degenerate outer size can never reach
/// the grid (see [`MIN_GRID_DIM`]) and a tiny/absurd size is passed through.
#[must_use]
fn terminal_area(width: u16, height: u16) -> (u16, u16) {
    let cols = width.max(MIN_GRID_DIM);
    // The chrome takes four rows: the topbar, a gap, the grid, a gap and the
    // status strip (task 053 added the two gaps).
    let rows = height.saturating_sub(4).max(MIN_GRID_DIM);
    (cols, rows)
}

/// The terminal grid's screen rect (task 058): the grid area between the two
/// chrome bars, with their DC-046 gap rows. One place for the mouse
/// translation and the panel split to agree with [`App::draw`] on the grid's
/// origin (the old mouse code subtracted a single HUD row and was one row off
/// after DC-046 added the gap).
#[must_use]
fn grid_rect(width: u16, height: u16) -> Rect {
    let areas = Layout::vertical([
        Constraint::Length(1), // topbar
        Constraint::Length(1), // gap
        Constraint::Min(0),    // the terminal grid
        Constraint::Length(1), // gap
        Constraint::Length(1), // status strip
    ])
    .split(Rect::new(0, 0, width, height));
    areas[2]
}

/// The side panel's width in columns for a terminal `width` wide (task 058),
/// or `None` when the terminal cannot fit both panes.
///
/// The width is ~[`PANEL_PERCENT`]% of the columns, clamped to
/// [[`PANEL_MIN_COLS`], [`PANEL_MAX_COLS`]], and capped so the app pane keeps
/// at least [`MAIN_MIN_COLS`] (the gap column included in the budget). Below
/// [`PANEL_MIN_TERMINAL_COLS`] there is no valid split at all: the panel is
/// refused rather than overlaying the app (v1 has no overlay fallback).
#[must_use]
fn panel_width(width: u16) -> Option<u16> {
    if width < PANEL_MIN_TERMINAL_COLS {
        return None;
    }
    let desired = (u32::from(width) * u32::from(PANEL_PERCENT) + 50) / 100;
    #[allow(clippy::cast_possible_truncation)]
    let desired = desired as u16;
    let max_for_app = width
        .saturating_sub(PANEL_GAP_COLS)
        .saturating_sub(MAIN_MIN_COLS);
    let panel = desired
        .clamp(PANEL_MIN_COLS, PANEL_MAX_COLS)
        .min(max_for_app);
    (panel >= PANEL_MIN_COLS && width.saturating_sub(panel + PANEL_GAP_COLS) >= MAIN_MIN_COLS)
        .then_some(panel)
}

/// Split the terminal *grid area* (below the topbar gap and above the strip
/// gap) into the app pane and the optional side panel (task 058).
///
/// One column of terminal background separates the two; the panel sits on
/// the right. With no room for both, the whole area is the app's (and the
/// panel refuses to open).
#[must_use]
fn split_areas(area: Rect) -> (Rect, Option<Rect>) {
    let Some(panel) = panel_width(area.width) else {
        return (area, None);
    };
    let main_width = area.width.saturating_sub(panel + PANEL_GAP_COLS);
    let main = Rect::new(area.x, area.y, main_width, area.height);
    let side = Rect::new(
        area.x + main_width + PANEL_GAP_COLS,
        area.y,
        panel,
        area.height,
    );
    (main, Some(side))
}

/// Where a mouse event goes (task 009).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseRoute {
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
enum TopbarOutcome {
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
fn route_mouse(mode: TermMode, event: &MouseEvent, height: u16) -> MouseRoute {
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
fn is_selection_gesture(kind: MouseEventKind) -> bool {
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
fn grid_point(area: Rect, mouse: &MouseEvent) -> Option<(usize, usize)> {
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
fn forwards_to_a_running_turn(kind: MouseEventKind) -> bool {
    matches!(kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown)
}

/// The key *class* for the trace log (task 108, DC-093): the code and the
/// modifiers, and for a character only the fact that it was one — never the
/// character itself. A log of what a program received must not become a log of
/// what the user typed (a password prompt's answer included).
#[must_use]
fn key_class(key: &KeyEvent) -> String {
    let code = match key.code {
        KeyCode::Char(_) => "Char".to_owned(),
        other => format!("{other:?}"),
    };
    format!("{code}+{:?}", key.modifiers)
}

/// Apply one agent event to the running turn; returns `true` when the view
/// should be redrawn. The transcript/answer updates go through the pure
/// [`apply_event_to_turn`]; only the approval prompt and the terminal reason
/// live on the turn itself.
fn apply_turn_event(turn: &mut ActiveTurn, event: AgentEvent) -> bool {
    let redraw = !matches!(event, AgentEvent::Finished { .. });
    match &event {
        AgentEvent::ApprovalRequested { id, command } => {
            turn.approval_pending = Some((*id, command.clone()));
        }
        AgentEvent::Finished { reason } => {
            turn.reason = Some(reason.clone());
        }
        AgentEvent::AppActionRequested { action } => {
            // Task 084: the assistant's `basher` tool asked for a UI action.
            // It is recorded on the turn and applied in `end_turn`, when the
            // overlay is gone and the app can hand the screen to the settings
            // pane or the command list — or raise the quit confirmation over a
            // fresh prompt.
            turn.pending_app_action = Some(*action);
        }
        AgentEvent::CommandStarted {
            call_id,
            process_id,
            command,
        } => {
            // Task 111 (DC-094): the command is running — the head shows it
            // (`(pid …, …s)`) and a stop cancels it. The same process is
            // never listed twice (a restart under the same id replaces it).
            turn.running.retain(|c| c.process_id != *process_id);
            turn.running.push(RunningCommand {
                call_id: call_id.clone(),
                process_id: process_id.clone(),
                command: command.clone(),
                started_at: Instant::now(),
            });
        }
        AgentEvent::ToolFinished { call_id, .. } => {
            // The tool returned: its command has finished (or came back as a
            // stopped result), so it is no longer a cancel target.
            turn.running.retain(|c| c.call_id != *call_id);
        }
        _ => {}
    }
    // Task 021: tag the step of a command this turn auto-approved (its
    // command was recorded when the Allow went out on the gate channel; the
    // matching `ToolStarted` arrives right after, with the `ran: …` display).
    let auto_display = match &event {
        AgentEvent::ToolStarted { display, .. } => Some(display.clone()),
        _ => None,
    };
    // AFK (task 025, DC-030): a read-only command that ran without a prompt
    // (the agent side never gated it) is tagged with the dim `⚙ auto:` mark
    // so the audit trail shows what ran unattended. Computed before the
    // `event` is moved into `apply_event_to_turn`.
    let afk_auto_tag = turn.afk
        && match &event {
            AgentEvent::ToolStarted { display, .. } => display
                .strip_prefix("ran: ")
                .is_some_and(crate::agent::is_read_only_command),
            _ => false,
        };
    // AUTO (task 109, DC-096): under the go mode *every* command the agent
    // ran went through no gate at all, so each `ran: …` step keeps the `auto`
    // mark the head already renders — and the turn counts them, so its end
    // can say how much ran unattended.
    let go_auto_tag = turn.go
        && matches!(
            &event,
            AgentEvent::ToolStarted { display, .. } if display.starts_with("ran: ")
        );
    apply_event_to_turn(
        &mut turn.answer,
        &mut turn.answer_context,
        &mut turn.reasoning,
        &mut turn.reasoning_text,
        &mut turn.activity,
        &mut turn.notes,
        &mut turn.compaction,
        event,
    );
    if let Some(display) = auto_display {
        if let Some(pos) = turn
            .auto_approved
            .iter()
            .rposition(|command| display == format!("ran: {command}"))
        {
            turn.auto_approved.remove(pos);
            if let Some(last) = turn.activity.last_mut() {
                last.auto = true;
            }
        }
    }
    // The trust tag wins the slot: a step that went through the gate
    // (auto-approved by a prefix) is `auto-approved`, not `auto:` — the
    // latter marks only what ran without a gate at all.
    if afk_auto_tag {
        if let Some(last) = turn.activity.last_mut() {
            if !last.auto {
                last.afk_auto = true;
            }
        }
    }
    // AUTO (task 109, DC-096): the same `auto` slot, but for every step of a
    // turn that ran with no gate at all.
    if go_auto_tag {
        if let Some(last) = turn.activity.last_mut() {
            last.auto = true;
        }
        turn.auto_ran = turn.auto_ran.saturating_add(1);
    }
    redraw
}

/// Drain all queued agent events from `turn` (non-blocking) and apply them.
///
/// Returns the turn's terminal reason (once the `Finished` event arrived, or
/// the thread died without one) plus whether anything changed (the caller
/// turns that into a redraw). Task 021: an approval request matching a trust
/// rule is auto-approved here — the Allow goes out on the gate channel before
/// the prompt ever appears (the hard-deny set and read-only refusals never
/// reach this point: the agent thread handles them before the gate). The
/// in-flight describe call's result is pumped in the same pass (the ghost
/// pattern): applied only for the current generation with the prompt still up.
fn drain_events(
    turn: &mut ActiveTurn,
    gate: Option<&Sender<ApprovalDecision>>,
    describe_rx: &Receiver<(u64, Result<String, AppError>)>,
    memory: &journal::memory::Memory,
) -> (Option<FinishReason>, bool) {
    let mut dirty = false;
    while let Ok(event) = turn.thread.try_recv() {
        // Failure feedback (task 028, req 2): pair each `run_command`
        // start (the command is in the `ran: …` display) with its finish;
        // a known non-zero exit marks the remembered pair failed — the
        // entry is kept, never auto-deleted (`:memory rm` is the
        // human's call). Human exit codes are unknown: only AI runs land
        // here.
        match &event {
            AgentEvent::ToolStarted {
                call_id,
                name,
                display,
                ..
            } if name == "run_command" => {
                if let Some(command) = display.strip_prefix("ran: ") {
                    turn.running_commands
                        .insert(call_id.clone(), command.to_owned());
                }
            }
            AgentEvent::ToolFinished {
                call_id, name, ok, ..
            } if name == "run_command" => {
                if let Some(command) = turn.running_commands.remove(call_id) {
                    if !ok {
                        memory.record_failure(&command);
                    }
                }
            }
            _ => {}
        }
        if let AgentEvent::ApprovalRequested { command, .. } = &event {
            if turn.trust.auto_approves(command) {
                turn.auto_approved.push(command.clone());
                if let Some(sender) = gate {
                    let _ = sender.send(ApprovalDecision::Allow);
                }
                dirty = true;
                continue;
            }
        }
        if apply_turn_event(turn, event) {
            dirty = true;
        }
        if turn.reason.is_some() {
            break;
        }
    }
    if let Some(reason) = death_reason(turn.thread.is_finished(), turn.reason.is_some()) {
        turn.reason = Some(reason);
        dirty = true;
    }
    while let Ok((gen, result)) = describe_rx.try_recv() {
        if gen != turn.describe_gen || turn.approval_pending.is_none() {
            continue;
        }
        turn.describe = match result {
            Ok(text) if !text.is_empty() => DescribeState::Ready(text),
            Ok(_) => DescribeState::Idle,
            Err(err) => {
                eprintln!("warning: describe call failed: {err}");
                DescribeState::Idle
            }
        };
        dirty = true;
    }
    (turn.reason.take(), dirty)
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

    /// Scroll a whole page (task 108, DC-093): `PageUp`/`PageDown`, the page
    /// step of the scrollback chord. alacritty owns the page size (the screen
    /// height minus one), so the seam never guesses it.
    fn scroll_page(&mut self, up: bool) {
        self.state.term().scroll_display(if up {
            alacritty_terminal::grid::Scroll::PageUp
        } else {
            alacritty_terminal::grid::Scroll::PageDown
        });
        self.dirty = true;
    }

    /// Scroll the terminal grid up by `rows` (task 043): the streaming AI
    /// transcript grows downward like real output, so the content above it
    /// (the shell prompt included) moves up and the freed rows carry the
    /// newest lines. `CSI S` scrolls the screen without moving the cursor;
    /// the cursor then follows the scrolled content so the overlay's anchor
    /// (which is derived from the cursor row) keeps tracking the prompt.
    fn scroll_grid_up(&mut self, rows: usize) {
        if rows == 0 {
            return;
        }
        let before = self.cursor_viewport_row();
        self.state.feed(format!("\x1b[{rows}S").as_bytes());
        // Defensive: alacritty's SU leaves the cursor where it was, but if a
        // future version moved it with the content, moving it again here
        // would double-count — so only move it when it did not move.
        if self.cursor_viewport_row() >= before {
            self.state.feed(format!("\x1b[{rows}A").as_bytes());
        }
        self.dirty = true;
    }

    /// The topbar's state — the single input to the segment layout, the
    /// renderer and the click mapper, so they cannot drift.
    fn topbar_state(&self) -> hud::TopbarState {
        hud::TopbarState {
            read_only: self.read_only,
            ai_active: self.turn.is_some() || self.ai_mode,
            ai_enabled: AiAvailability::from_config(&self.config).is_enabled(),
            // Task 089 (DC-076): the panel is Basher's surface everywhere, so
            // its clickable `Panel(Ctrl+Alt+B)` segment is always in the bar
            // (first, so it is the last to be trimmed from a narrow row).
            panel_open: self.panel_open,
        }
    }

    /// Keep the app-mode flag in sync with the terminal state machine and run
    /// the transition's side effects (task 057, DC-047).
    ///
    /// The alt-screen bit is live state: it is set when the app feeds
    /// `ESC[?1049h` and cleared by `ESC[?1049l`, so shortcuts return by
    /// themselves when the app exits. On entry the shell-line mirror is
    /// disarmed and any pending line is dropped — the app's keys must never
    /// become a fake shell command, a `:`-builtin, or an AI turn. On exit the
    /// mirror is re-armed at an empty prompt, because the shell is back at
    /// its own line editor. Ghost text is aborted on both transitions (the
    /// suggestion belongs to a shell line that no longer exists).
    fn sync_app_mode(&mut self) {
        let now = self.state.app_owns_screen();
        if now == self.app_owns_screen {
            return;
        }
        crate::trace::log(format!(
            "app_owns_screen: {} → {} (panel {})",
            self.app_owns_screen, now, self.panel_open
        ));
        self.app_owns_screen = now;
        if now {
            self.watcher.disarm();
            // Task 089 (DC-076): an app just took the screen with the panel
            // already open (the user opened it at the prompt, then ran nano):
            // the panel is now an app-mode split, so it collapses when that
            // app exits (DC-048).
            if self.panel_open {
                self.panel_app = true;
            }
            // Task 085 (DC-072): a turn already running (the app was launched
            // during its startup window, or the app took the screen from the
            // shell) keeps running, but its transcript can no longer paint
            // over the app. It is kept for the side panel — say so once.
            if self.turn.is_some() && !self.panel_open {
                self.notice = Some((
                    crate::i18n::ta(
                        "app-a-full-screen-app-took-the-screen",
                        &[("arg1", format!("{}", input::Chord::Panel.label()))],
                    )
                    .to_owned(),
                    Instant::now(),
                ));
            }
        } else {
            self.watcher.rearm_at_prompt();
            // Task 058: the app left. With no turn running, collapse the panel
            // and give the shell its full width back. With a turn running the
            // panel stays until `end_turn` — the transcript has nowhere else
            // to go — and only then does the split close (DC-048).
            if self.panel_open && self.turn.is_none() {
                if let Err(err) = self.collapse_panel() {
                    eprintln!("warning: could not restore the full-width shell: {err}");
                }
            }
            // Task 085 (DC-072): an assistant request parked while the app
            // owned the screen is applied now, at the prompt it was meant for.
            if let Some(action) = self.deferred_action.take() {
                match action {
                    AppAction::Quit => {
                        self.confirm_exit(Some(&crate::i18n::t("app-the-assistant")))
                    }
                    AppAction::Settings => {
                        if self.open_settings() {
                            self.quit_requested = true;
                        }
                    }
                    AppAction::Commands => self.open_palette(),
                }
            }
        }
        self.pending.take();
        self.ghost.abort();
        self.ghost_input_at = None;
        self.ghost_pending_at = None;
        self.ghost_remembered = false;
        self.ghost_stale = false;
        self.dirty = true;
    }

    /// The status strip's state (task 016) — the single input to its
    /// layout and renderer. Mode, context and usage are per-event (they
    /// change with turns and AI-mode toggles); the cwd is per-tick.
    fn strip_state(&self) -> hud::strip::StripState {
        hud::strip::StripState {
            ai_active: self.turn.is_some() || self.ai_mode,
            context: self.context_usage,
            used_tokens: self
                .ai
                .as_ref()
                .map(|session| session.state.used_total_tokens())
                .filter(|&total| total > 0),
            cwd: self
                .strip_cwd
                .as_ref()
                .map(|path| hud::strip::shorten_path(path, dirs::home_dir().as_deref())),
            // AFK (task 025, DC-030): the banner shows while the flag is on
            // — on the sticky session between turns, on the turn while one
            // runs.
            afk: self.turn.as_ref().map(|turn| turn.afk).unwrap_or(self.afk),
            // AUTO (task 109, DC-096): the banner shows whenever the live
            // policy is `auto` — `:go`, the settings row, or the config — so
            // the mode can never be on without the strip saying so.
            auto: self.go_mode(),
            // The live turn (task 086, DC-073): `Some(steps)` while a turn
            // runs, so the strip can say the assistant is still working and
            // that Esc stops it.
            turn_steps: self.turn.as_ref().map(|turn| turn.activity.len()),
            // A step of the live turn is in flight (task 105): the turn's
            // current spinner frame, so the strip's segment agrees with the
            // animated head. `None` while the turn only thinks (no step
            // running) — the segment stays static then.
            turn_step_frame: self.turn.as_ref().and_then(|turn| {
                turn_step_pending(turn)
                    .then(|| SPINNER_FRAMES[turn.spinner_frame % SPINNER_FRAMES.len()])
            }),
            // The human lane (task 110, DC-095): how many assistant lines are
            // waiting, whether a command the user typed is running (the strip
            // derives `waiting for your command…` from that — no event
            // needed), and whether an approval is up (so the two prompts can
            // never be confused).
            queued: self.human.queue.len(),
            human_busy: self.human_busy.load(Ordering::Relaxed),
            approval_pending: self
                .turn
                .as_ref()
                .is_some_and(|turn| turn.approval_pending.is_some())
                && !self.approval_deferred,
            // The state note (task 108, DC-093): what is possible right now.
            // Priority: a deferred gate, then what the viewport can do over an
            // app, then the lines that arrived below a scrolled-back viewport.
            note: hud::strip::state_note(
                self.approval_deferred,
                self.app_owns_screen,
                self.state.mouse_mode().intersects(TermMode::MOUSE_MODE),
                self.scrollback_new_lines,
            ),
        }
    }

    /// Mouse events on the topbar row: hover highlights a segment (the
    /// frame is marked dirty only when the hovered segment *changes*, so
    /// mouse-move events never force idle redraws), and a left click
    /// activates it. Wheel scrolling is handled by the caller; events on
    /// the terminal grid are no-ops. Returns `true` when the user asked to
    /// quit (Ctrl+Q in the settings panel opened from a click).
    fn handle_topbar_mouse(&mut self, mouse: &MouseEvent) -> bool {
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

    /// Run a topbar action — the one mapping shared by the clickable
    /// segments and the Alt-key hotkeys.
    fn activate_topbar_action(&mut self, action: TopbarAction) -> Result<TopbarOutcome, AppError> {
        match action {
            // The `Commands(F1)` segment (task 056): the same `open_palette`
            // the F1 key and `:help` use — one surface, never a faked key.
            TopbarAction::Commands => {
                self.open_palette();
                Ok(TopbarOutcome::None)
            }
            TopbarAction::Settings => {
                if self.open_settings() {
                    Ok(TopbarOutcome::Quit)
                } else {
                    Ok(TopbarOutcome::None)
                }
            }
            TopbarAction::ToggleAi => {
                // Task 085 (DC-072): AI mode owns the prompt row *and*
                // writes a kill-line to the shell — while a full-screen app
                // owns the PTY that byte is the app's input (Ctrl+U in
                // opencode), and the AI row would paint over its screen. The
                // keyboard chord is already the app's; the click refuses too.
                if self.app_owns_screen {
                    self.notice = Some((
                        crate::i18n::t("app-ai-mode-stays-off-while-a-full").to_owned(),
                        Instant::now(),
                    ));
                    self.dirty = true;
                    return Ok(TopbarOutcome::None);
                }
                // Task 086 (DC-073): the same rule during a turn — its branch
                // swallows `Ctrl+Space`, so the click must not do what the key
                // cannot.
                if self.turn.is_some() {
                    self.notice = Some((
                        crate::i18n::t("app-a-turn-is-running-ctrl-space-toggles").to_owned(),
                        Instant::now(),
                    ));
                    self.dirty = true;
                    return Ok(TopbarOutcome::None);
                }
                self.toggle_ai_mode()?;
                Ok(TopbarOutcome::None)
            }
            TopbarAction::ToggleReadOnly => {
                self.toggle_read_only();
                Ok(TopbarOutcome::None)
            }
            // The `Panel(Ctrl+Alt+B)` segment (task 058): the same toggle the
            // reserved chord uses, and the mouse-only path into the panel
            // (it needs no keyboard interception at all).
            TopbarAction::TogglePanel => {
                self.toggle_panel()?;
                Ok(TopbarOutcome::None)
            }
        }
    }

    /// Begin, extend or finish a grid text selection (task 088, DC-075).
    ///
    /// The selection itself lives in the alacritty `Term`, so the same state
    /// machine that owns the grid also rotates and clears it (new output drops
    /// it, exactly like a real terminal) — and the highlight and the copied
    /// text can never disagree. A release copies only after a real drag, so a
    /// stray click never clobbers the clipboard.
    fn handle_selection_mouse(&mut self, mouse: &MouseEvent, area: Rect) {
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

    /// The body width the panel composes at for the current terminal size (task
    /// 090): the same split `draw` uses, so a copy outside the draw loop agrees
    /// with the painted lines.
    fn panel_body_width(&self) -> Option<usize> {
        let width = self.terminal.size().map(|size| size.width).unwrap_or(0);
        panel_width(width).map(|panel| usize::from(panel.saturating_sub(2)).max(1))
    }

    /// The panel's transcript lines (the committed turns and the live one) at
    /// the current width; empty when the panel cannot be laid out.
    fn panel_lines(&self) -> Vec<Line<'static>> {
        match self.panel_body_width() {
            Some(width) => self.panel_body_lines(width).0,
            None => Vec::new(),
        }
    }

    /// The text the panel's transcript selection covers (task 090), if any.
    fn panel_selection_text(&self) -> Option<String> {
        let selection = self.panel_selection?;
        line_selection_text(&self.panel_lines(), selection)
    }

    /// Begin, extend or finish a transcript selection inside the panel (task
    /// 090, DC-077). A release copies only after a real drag, so a click that
    /// merely focuses the panel never clobbers the clipboard.
    fn handle_panel_selection_mouse(&mut self, mouse: &MouseEvent, area: Rect) {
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

    /// Copy the current selection (task 088, DC-075; the panel's transcript
    /// since task 090). The one copy path shared by a drag's release, `:copy`
    /// and `Ctrl+Shift+C`; without a selection it says so and copies nothing.
    fn copy_selection(&mut self) -> bool {
        let text = self
            .panel_selection_text()
            .or_else(|| self.state.selection_text().filter(|text| !text.is_empty()));
        let Some(text) = text else {
            self.notice = Some((
                crate::i18n::t("app-nothing-is-selected-drag-over-the-text").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return false;
        };
        let chars = text.chars().count();
        let lines = text.lines().count().max(1);
        let notice = match write_clipboard(&text) {
            Ok(()) if lines == 1 => crate::i18n::ta(
                "app-copied-chars-chars-1-line",
                &[("chars", format!("{chars}"))],
            ),
            Ok(()) => crate::i18n::ta(
                "app-copied-chars-chars-lines-lines",
                &[("chars", format!("{chars}")), ("lines", format!("{lines}"))],
            ),
            Err(err) => err,
        };
        self.notice = Some((notice, Instant::now()));
        self.dirty = true;
        true
    }

    /// Toggle AI mode (DC-021, the Ctrl+Space path). The echo is event-driven
    /// (task 063), so the caller need not track PTY writes.
    fn toggle_ai_mode(&mut self) -> Result<(), AppError> {
        if self.ai_mode {
            self.ai_mode = false;
            self.editor.clear();
            self.dirty = true;
            return Ok(());
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return Ok(());
        }
        // Clear any half-typed shell line so display and shell agree (the
        // only PTY write AI mode makes).
        self.pty.writer().write(KILL_LINE)?;
        // Re-arm the mirror at that empty line (task 110, DC-095): the shell's
        // line is known-empty, and a mirror still holding the killed line
        // would make the turn's commit look like it erased live text.
        self.watcher.rearm_at_prompt();
        self.ai_mode = true;
        self.editor.clear();
        self.ai_prompt.clear();
        // The toggle writes kill-line, so bash redraws its prompt: recapture
        // from scratch through the stability gate.
        self.prompt_capture = PromptCapture::default();
        self.ai_prompt_frozen_until = None;
        self.notice = Some((
            crate::i18n::t("app-ai-mode-on-type-a-message-for").to_owned(),
            Instant::now(),
        ));
        // AI mode owns the prompt row (task 018): cancel any ghost.
        self.ghost.abort();
        self.ghost_input_at = None;
        self.ghost_pending_at = None;
        self.ghost_remembered = false;
        self.ghost_stale = false;
        self.dirty = true;
        Ok(())
    }

    /// Track who owns typed input — the shell, or a foreground program — and
    /// keep the line mirror honest about it (task 098).
    ///
    /// While a foreground job (`scp`, `ssh`, `sudo`, `passwd`, a REPL, `cat`
    /// …) holds the terminal, every key is that job's and the mirror must be
    /// *disarmed*, so a later Enter can never report the job's line — the
    /// password an `scp` prompt just read, above all. When the shell takes the
    /// foreground back it prints a fresh prompt with an empty readline line,
    /// so re-arming there is safe (the same reasoning as
    /// [`LineWatcher::rearm_at_prompt`](crate::input::builtins::LineWatcher::rearm_at_prompt)).
    /// Called once per event, before the key/paste handlers read
    /// `shell_foreground`.
    fn sync_foreground(&mut self) {
        let shell_owns = self.pty.shell_owns_foreground();
        if shell_owns != self.shell_foreground {
            // The next incident's first line (task 108, DC-093): who owns
            // typed input, before and after.
            crate::trace::log(format!(
                "foreground: shell_owns_foreground {} → {}",
                self.shell_foreground, shell_owns
            ));
        }
        // The human command's lease (task 110, DC-095) ends exactly when the
        // shell is back at its prompt: the shell losing the tty is the job
        // really starting, and the shell owning it again is the job finished
        // (`seen_job` guards the window between the write and the fork, so a
        // `ls` the shell has not started yet cannot release the lease early).
        // A builtin never yields the tty, so the bounded fallback releases it.
        if let Some(lease) = self.human_lease {
            if !shell_owns {
                self.human_lease = Some(HumanLease {
                    seen_job: true,
                    ..lease
                });
            } else if lease.seen_job {
                self.clear_lease("the shell is back at its prompt");
            } else if lease.since.elapsed() >= HUMAN_LEASE_FALLBACK {
                self.clear_lease("the bounded fallback (a builtin never yields the tty)");
            }
        }
        if shell_owns {
            if !self.shell_foreground {
                // The command finished and the shell is at a fresh prompt.
                self.watcher.rearm_at_prompt();
            }
        } else {
            // A command owns the tty: the mirror must stay disarmed, and no
            // in-flight ghost suggestion may carry the typed line to a model.
            self.watcher.disarm();
            self.ghost.abort();
        }
        self.shell_foreground = shell_owns;
        self.sync_gate();
    }

    /// Who owns the tty right now (task 108, DC-093): the alternate screen
    /// first (DC-047), then a foreground job (DC-083), then the shell.
    #[must_use]
    fn tty_owner(&self) -> input::TtyOwner {
        if self.app_owns_screen {
            input::TtyOwner::App
        } else if !self.shell_foreground {
            input::TtyOwner::Program
        } else {
            input::TtyOwner::Shell
        }
    }

    /// Whether a Basher gate is waiting for a key (task 108, DC-093): the
    /// approval prompt of the running turn, or an open quote/exit choice.
    #[must_use]
    fn gate_pending(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
            || self.quote_choice.is_some()
            || self.exit_choice.is_some()
    }

    /// Recompute [`App::approval_deferred`] from the gate and the tty's owner
    /// (task 108, DC-093). Called whenever either can have changed — the
    /// per-event foreground sync, the post-drain app-mode sync, and the
    /// approval resolution — so the flag can never drift from the state it
    /// describes.
    fn sync_gate(&mut self) {
        let owner = self.tty_owner();
        let deferred = input::gate_state(self.gate_pending(), owner) == input::GateState::Deferred;
        if deferred != self.approval_deferred {
            crate::trace::log(format!(
                "gate: deferred {} → {} (owner {owner:?}, approval {})",
                self.approval_deferred,
                deferred,
                self.turn
                    .as_ref()
                    .is_some_and(|turn| turn.approval_pending.is_some())
            ));
            self.approval_deferred = deferred;
            self.dirty = true;
        }
    }

    /// Whether Basher's viewport is scrolled back from the live output
    /// (task 108, DC-093).
    fn scrolled_back(&mut self) -> bool {
        self.state.term().grid().display_offset() > 0
    }

    /// Return to the live output (task 108, DC-093): the `End` key's job while
    /// the viewport is scrolled back. Nothing is yanked automatically, so this
    /// is the one explicit way back to the bottom.
    fn scroll_to_bottom(&mut self) {
        self.state
            .term()
            .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        self.scrollback_new_lines = 0;
        self.dirty = true;
    }

    /// The ownership escape (task 108, DC-093): `Ctrl+Alt+X` / `:reset`.
    ///
    /// Sends `Ctrl+C` to the foreground job (so a password prompt or a stuck
    /// program is interrupted — the password is never typed anywhere), then
    /// `reset` and `stty sane` to the shell, and force-clears
    /// [`App::app_owns_screen`] locally so a program that died *inside* the
    /// alternate screen (and never sent `ESC[?1049l`) is recoverable.
    ///
    /// Refuses while a turn runs: the turn owns the keyboard and has its own
    /// stop (Esc), and resetting the screen under a live transcript would only
    /// hide it. Over a foreground program it works — the `Ctrl+C` is exactly
    /// the guard.
    fn reset_terminal(&mut self) {
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-esc-stops-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let sequence = crate::input::RESET_SEQUENCE;
        crate::trace::log(format!(
            "reset: {} bytes to the pty (app_owns_screen was {})",
            sequence.len(),
            self.app_owns_screen
        ));
        if let Err(err) = self.pty.writer().write(sequence) {
            self.notice = Some((
                crate::i18n::ta("app-reset-err", &[("err", format!("{err}"))]),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // The local bit, cleared *after* the bytes go out. The app's own
        // `ESC[?1049l` may never arrive (it died inside the alternate screen),
        // so the state machine's bit is cleared here too: without that, the
        // very next `sync_app_mode` would read the stale bit straight back and
        // put Basher into app mode again. Feeding the sequence is the honest
        // clear — the grid goes back to the primary screen and the normal
        // transition (re-arming the mirror, collapsing an app's panel) runs.
        if self.app_owns_screen {
            self.state.feed(b"\x1b[?1049l");
            self.sync_app_mode();
        }
        self.pending.take();
        self.scrollback_new_lines = 0;
        self.notice = Some((
            crate::i18n::ta(
                "app-reset-interrupted-the-foreground-job-and-reset",
                &[("arg1", format!("{}", input::Chord::Reset.label()))],
            ),
            Instant::now(),
        ));
        self.sync_gate();
        self.dirty = true;
    }

    /// Feed the grid, starting the `clear` vacuum first when these bytes erase
    /// the display (task 100, DC-084) and the output cascade when these bytes
    /// are a multi-line burst (task 101, DC-088).
    ///
    /// The snapshot must be taken *before* the erase reaches the state machine,
    /// and the cascade's intent must be sampled *before* the feed, so the order
    /// here is load-bearing: sample, feed, start. A full-screen app owns its
    /// screen (DC-072), so an app's erase and output are never animated; a
    /// turn's overlay owns the pane, so a turn's output is never cascaded
    /// either; and an effect is only sampled when it is switched on, so a
    /// disabled effect costs nothing.
    fn feed_grid(&mut self, bytes: &[u8]) {
        // Flood containment (task 108, DC-093): while the viewport is scrolled
        // back, the arriving lines are counted instead of dragging the view.
        // The pin itself is alacritty's (`Grid::scroll_up` keeps
        // `display_offset` fixed when it is non-zero), so the shell path needs
        // no special case — but the user is *told* what arrived, and never
        // yanked to the bottom. Sampled before the feed: the offset is what
        // the user was looking at when these bytes landed.
        let pinned = self.scrolled_back();
        let lines = crate::anim::output::burst_lines(bytes);
        let mut snapshot = None;
        if !self.app_owns_screen
            && self.animations.wants(crate::anim::EffectId::Clear)
            && crate::anim::clear::erases_display(bytes)
        {
            snapshot = Some(self.snapshot_grid());
        }
        // The cascade's gates are the feature (DC-088): only a burst of
        // newline-*terminated* lines (a chunk with no trailing break — a
        // progress bar, `read -p`, a fresh prompt — never qualifies), at the
        // prompt, and never over a turn's overlay.
        let cascade = !self.app_owns_screen
            && self.turn.is_none()
            && self.animations.wants(crate::anim::EffectId::Output)
            && lines >= crate::anim::output::BURST;
        self.state.feed(bytes);
        if pinned {
            // The viewport stays put; the affordance counts what is below it.
            self.scrollback_new_lines =
                self.scrollback_new_lines.saturating_add(usize::from(lines));
            self.dirty = true;
        } else {
            self.scrollback_new_lines = 0;
        }
        // The output-rate trace is unconditional (and a no-op unless
        // `BASHER_TRACE=1`): the incident's flood is just as likely with the
        // viewport at the bottom, where nothing pins it.
        self.trace_output_rate(usize::from(lines));
        if let Some(snapshot) = snapshot {
            self.animations.start(
                crate::anim::EffectId::Clear,
                crate::anim::Goal::Clear { snapshot },
                Instant::now(),
            );
        }
        if cascade {
            // A second burst restarts the cascade; a non-burst chunk (the
            // prompt, a partial line) never cancels it, so the prompt chunk
            // that follows a burst cannot kill the effect. The anchor is the
            // cursor row *after* the feed — the shell's prompt — so the mask
            // ends just above the fresh lines instead of at the pane's bottom
            // (BR-011).
            let (cursor_row, _) = self.grid_cursor_row();
            let anchor_row = u16::try_from(cursor_row).unwrap_or(u16::MAX);
            self.animations.start(
                crate::anim::EffectId::Output,
                crate::anim::Goal::Output {
                    area: self.app_pane(),
                    rows: lines,
                    anchor_row,
                },
                Instant::now(),
            );
        }
    }

    /// The output-rate trace (task 108, DC-093): the lines per second, with a
    /// flood marker when the drain is a burst. Only under `BASHER_TRACE=1`, and
    /// only once a second, so the log stays readable and the incident is one
    /// line away.
    fn trace_output_rate(&mut self, lines: usize) {
        if !crate::trace::enabled() || lines == 0 {
            return;
        }
        let now = Instant::now();
        self.output_window_lines = self.output_window_lines.saturating_add(lines);
        let elapsed = now.duration_since(self.output_window_at);
        if elapsed < Duration::from_secs(1) {
            return;
        }
        let rate = self.output_window_lines as f64 / elapsed.as_secs_f64();
        let flood = self.output_window_lines >= FLOOD_LINES;
        crate::trace::log(format!(
            "output: {} lines in {:.2}s ({rate:.0} lines/s){}",
            self.output_window_lines,
            elapsed.as_secs_f64(),
            if flood { " FLOOD" } else { "" }
        ));
        self.output_window_lines = 0;
        self.output_window_at = now;
    }

    /// The app pane's rect for the **current** layout: the full grid while the
    /// panel is closed, the split's left pane while it is open.
    ///
    /// The same decision [`App::draw`] makes — `split_areas` itself splits
    /// whenever the width allows, so a capture that called it directly while
    /// the panel was closed would sample a pane narrower than the frame drawn
    /// (task 099/100).
    #[must_use]
    fn app_pane(&self) -> Rect {
        let term_area = grid_rect(self.size.0, self.size.1);
        if self.panel_open {
            split_areas(term_area).0
        } else {
            term_area
        }
    }

    /// Sample the visible grid for the `clear` vacuum: the non-blank cells
    /// exactly as the renderer paints them, plus where the grid sits on screen.
    ///
    /// One extra render of the grid, only when an erase is actually about to
    /// land — the off path never calls this.
    fn snapshot_grid(&mut self) -> crate::anim::clear::Snapshot {
        let main = self.app_pane();
        let area = Rect::new(0, 0, main.width, main.height);
        let mut buf = Buffer::empty(area);
        render::draw(&mut buf, self.state.term(), area);
        let mut cells = Vec::new();
        for y in 0..main.height {
            for x in 0..main.width {
                let cell = &buf[(x, y)];
                let Some(ch) = cell.symbol().chars().next() else {
                    continue;
                };
                if ch == ' ' || ch == '\0' {
                    continue;
                }
                cells.push(crate::anim::clear::ClearCell {
                    x,
                    y,
                    ch,
                    fg: cell.fg,
                    bg: cell.bg,
                    bold: cell.modifier.contains(Modifier::BOLD),
                });
            }
        }
        crate::anim::clear::Snapshot {
            cells,
            origin: (main.x, main.y),
            size: (main.width, main.height),
        }
    }

    /// Resize the grid and the PTY to the current layout (task 058): the app
    /// pane while the panel is open, the full terminal area otherwise. This
    /// is not cosmetic — an app that believes its screen is the full width
    /// would draw over the panel — so every open, close and terminal resize
    /// goes through here.
    fn apply_layout(&mut self) -> Result<(), AppError> {
        // A terminal that cannot fit both panes keeps neither: collapse the
        // split instead of squeezing a pane under its minimum (task 058).
        // The user-facing toggle goes through `close_panel` and its approval
        // guard; this is the layout's own safety net.
        if self.panel_open && panel_width(self.size.0).is_none() {
            self.panel_open = false;
            self.panel_focus = PaneFocus::App;
            self.reset_panel_scroll();
        }
        let (width, height) = self.size;
        let (cols, rows) = terminal_area(width, height);
        let (grid_cols, grid_rows) = if self.panel_open {
            let (main, _) = split_areas(Rect::new(0, 0, cols, rows));
            (main.width, main.height)
        } else {
            (cols, rows)
        };
        self.state.resize(grid_rows as usize, grid_cols as usize);
        let (pr, pc) = pty_size(grid_rows as usize, grid_cols as usize);
        self.pty.resize(pr, pc)
    }

    /// Open the side panel (task 058, DC-048; available everywhere since
    /// DC-076) and focus it. Only when the terminal can fit both panes; every
    /// refusal is a notice, never a silent no-op. Opening resizes the PTY and
    /// the grid to the app pane, so a full-screen app (or the shell's own
    /// prompt) redraws into the narrower area (SIGWINCH).
    fn open_panel(&mut self) -> Result<(), AppError> {
        if self.panel_open {
            self.panel_focus = PaneFocus::Panel;
            self.dirty = true;
            return Ok(());
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured-2").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return Ok(());
        }
        if panel_width(self.size.0).is_none() {
            self.notice = Some((
                crate::i18n::ta(
                    "app-the-terminal-is-too-narrow-for-the-2",
                    &[(
                        "PANEL_MIN_TERMINAL_COLS",
                        format!("{PANEL_MIN_TERMINAL_COLS}"),
                    )],
                ),
                Instant::now(),
            ));
            self.dirty = true;
            return Ok(());
        }
        // Task 099 (DC-087): capture the inline transcript's lines *before*
        // the switch — once the panel is open the overlay is no longer
        // composed at all, so the frame cannot be the effect's source.
        let transcript = self.capture_overlay();
        self.panel_open = true;
        self.panel_focus = PaneFocus::Panel;
        self.reset_panel_scroll();
        // Task 089 (DC-076): remember what the panel was opened *for* — an
        // app's split (collapsed when the app exits, DC-048) or the shell
        // prompt's own surface (which stays).
        self.panel_app = self.app_owns_screen;
        // Nothing has been captured yet: the header says `no screen` until
        // the first explicit submit (the screen is read only then).
        self.panel_screen_lines = 0;
        self.apply_layout()?;
        // Task 098 (DC-086): the panel's surface wipes in over the composed
        // frame (the grid and the PTY are already at their final sizes).
        if let Some(rect) = split_areas(grid_rect(self.size.0, self.size.1)).1 {
            self.animations.start(
                crate::anim::EffectId::Panel,
                crate::anim::Goal::Panel { rect, open: true },
                Instant::now(),
            );
        }
        // Task 099 (DC-087): the transcript cross-fades out of the grid —
        // clipped to the app pane *after* the open, so the panel's columns
        // are never painted over.
        if let Some((lines, rect)) = transcript {
            let clip = self.app_pane();
            self.animations.start(
                crate::anim::EffectId::Transcript,
                crate::anim::Goal::Transcript {
                    lines,
                    rect,
                    clip,
                    into_panel: true,
                },
                Instant::now(),
            );
        }
        self.dirty = true;
        Ok(())
    }

    /// Close the side panel (task 058): restore the full-width PTY and focus
    /// the app. The conversation stays in the panel history, so reopening it
    /// (or a later app session) still shows it.
    fn close_panel(&mut self) -> Result<(), AppError> {
        // An approval must be impossible to miss (task 058): closing the
        // panel would hide the gate behind an app that never sees the
        // decision. Answer it first.
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
        {
            self.notice = Some((
                crate::i18n::t("app-answer-the-approval-first-y-n-d").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return Ok(());
        }
        self.collapse_panel()
    }

    /// Close the panel unconditionally (the system paths: the app exited, a
    /// turn ended, the terminal became too narrow). The user-facing toggle
    /// goes through [`App::close_panel`], which refuses while an approval is
    /// up.
    fn collapse_panel(&mut self) -> Result<(), AppError> {
        self.panel_focus = PaneFocus::App;
        self.reset_panel_scroll();
        self.panel_app = false;
        if !self.panel_open {
            self.dirty = true;
            return Ok(());
        }
        self.panel_open = false;
        self.apply_layout()?;
        // Task 098 (DC-086): the panel's surface wipes out in reverse (the
        // grid and the PTY are already back at full width).
        if let Some(rect) = split_areas(grid_rect(self.size.0, self.size.1)).1 {
            self.animations.start(
                crate::anim::EffectId::Panel,
                crate::anim::Goal::Panel { rect, open: false },
                Instant::now(),
            );
        }
        // Task 099 (DC-087): the transcript is composed again now, so the
        // cross-fade in can read its own lines from the switch — the panel's
        // columns no longer exist, so the whole app pane is the clip.
        if let Some((lines, rect)) = self.capture_overlay() {
            let clip = self.app_pane();
            self.animations.start(
                crate::anim::EffectId::Transcript,
                crate::anim::Goal::Transcript {
                    lines,
                    rect,
                    clip,
                    into_panel: false,
                },
                Instant::now(),
            );
        }
        self.dirty = true;
        Ok(())
    }

    /// The one toggle shared by `Ctrl+Alt+B` and the topbar segment.
    fn toggle_panel(&mut self) -> Result<(), AppError> {
        if self.panel_open {
            self.close_panel()
        } else {
            self.open_panel()
        }
    }

    /// The panel's keys (task 058): the classification is the pure
    /// [`input::panel_key_action`], the effects live here. Returns `true`
    /// when Basher should quit. No key ever reaches the app's PTY — with the
    /// panel focused the app receives nothing at all.
    fn handle_panel_key(&mut self, key: KeyEvent) -> Result<bool, AppError> {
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

    /// Enter in the panel: snapshot the visible grid and start a turn whose
    /// context is the screen the user is looking at (task 058, DC-048).
    ///
    /// The snapshot happens only here — an explicit submit — never
    /// continuously: the screen may contain secrets. Built-in `:`-commands
    /// run from the panel too (`:help` reaches the palette), but nothing is
    /// ever echoed into the app's PTY.
    fn submit_panel_line(&mut self) {
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-already-running-wait-for").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let Some(line) = self.panel_editor.take_line() else {
            return;
        };
        if let Some(builtin) = builtins::parse_line(&line) {
            // Only Basher-owned surfaces run from the panel (task 058):
            // `:help` and `:settings` never touch the app's PTY. Everything
            // else (undo, resume, explain, export) belongs to the shell
            // prompt — running it here would write into the app or restore a
            // banner behind it, so the panel refuses with a pointer instead.
            match builtin {
                builtins::Builtin::Help => self.open_palette(),
                builtins::Builtin::Settings => {
                    if self.open_settings() {
                        self.quit_requested = true;
                    }
                }
                // Task 087: `:kill` talks to the terminal service, not to the
                // app's PTY — killing a command that is stuck behind a
                // full-screen app without leaving the app is the point.
                builtins::Builtin::Kill { target, force } => {
                    let line = self.kill_commands(target.as_deref(), force);
                    self.notice = Some((line, Instant::now()));
                }
                // Task 088: `:copy` reads the selection and writes the
                // clipboard — the app pane is exactly where the text to copy
                // usually is, so the panel must not refuse it.
                builtins::Builtin::Copy => {
                    self.copy_selection();
                }
                // Task 108 (DC-093): `:reset` is the way out of a stuck
                // full-screen app — the one surface that can still be reached
                // when the alt-screen bit is wrong is the panel, so refusing it
                // here would make the escape unreachable exactly when it is
                // needed.
                builtins::Builtin::Reset => {
                    self.reset_terminal();
                }
                builtins::Builtin::Unknown(name) => {
                    self.notice = Some((
                        crate::i18n::ta(
                            "app-unknown-built-in-command-name-press-f1",
                            &[("name", format!("{name}"))],
                        ),
                        Instant::now(),
                    ));
                }
                _ => {
                    self.notice = Some((
                        crate::i18n::t("app-that-command-belongs-to-the-shell-prompt").to_owned(),
                        Instant::now(),
                    ));
                }
            }
            self.dirty = true;
            return;
        }
        let rows = screen::snapshot(self.state.term());
        self.panel_screen_lines = rows.len();
        let (cols, grid_rows) = terminal_area(self.size.0, self.size.1);
        let (main, _) = split_areas(Rect::new(0, 0, cols, grid_rows));
        let input = screen::panel_input(
            &line,
            &rows,
            self.pty.cwd().as_deref(),
            (main.width, main.height),
        );
        self.reset_panel_scroll();
        self.start_panel_turn(input, line);
        self.dirty = true;
    }

    /// Reset the panel's scroll to the bottom and clear its anchor and the
    /// `↓ new` affordance (defect G): called on open, close, submit and a
    /// resize that collapses the split.
    fn reset_panel_scroll(&mut self) {
        self.panel_scroll = 0;
        self.panel_scroll_base = None;
        self.panel_new_below = false;
    }

    /// Scroll the panel transcript by `delta` lines (positive = older).
    /// The upper clamp is applied at compose time, where the rendered line
    /// count is known.
    ///
    /// The first step back anchors the offset to the body as it is *now*
    /// (defect G), so output arriving below a scrolled-back viewport never
    /// drags it; returning to the bottom resumes following the newest lines
    /// and clears the `↓ new` affordance.
    fn panel_scroll_by(&mut self, delta: isize) {
        let next = if delta >= 0 {
            self.panel_scroll.saturating_add(delta.unsigned_abs())
        } else {
            self.panel_scroll.saturating_sub(delta.unsigned_abs())
        };
        if next != self.panel_scroll {
            if self.panel_scroll == 0 && next > 0 {
                self.panel_scroll_base = Some(self.panel_body_len);
            }
            self.panel_scroll = next;
            if next == 0 {
                self.panel_scroll_base = None;
                self.panel_new_below = false;
            }
            self.dirty = true;
        }
    }

    /// Keep a finished panel turn in the panel's history (task 058) instead
    /// of injecting it into the app's PTY. The answer is bounded to
    /// [`PANEL_TURN_MAX_CHARS`] of its tail (the panel shows the tail anyway,
    /// and the per-frame markdown parse must stay flat).
    fn record_panel_turn(&mut self, turn: &ActiveTurn, reason: Option<&FinishReason>) {
        let total = turn.answer.chars().count();
        let truncated = total > PANEL_TURN_MAX_CHARS;
        let answer = if truncated {
            turn.answer
                .chars()
                .skip(total - PANEL_TURN_MAX_CHARS)
                .collect()
        } else {
            turn.answer.clone()
        };
        self.panel_history.push(PanelTurn {
            input: turn.prompt.clone(),
            answer,
            reasoning: turn.reasoning,
            activity: turn.activity.clone(),
            notes: turn.notes.clone(),
            error: error_of(reason).map(str::to_owned),
            stopped: matches!(reason, Some(FinishReason::Stopped)),
            truncated,
        });
        while self.panel_history.len() > PANEL_HISTORY_MAX {
            self.panel_history.remove(0);
        }
    }

    /// Compose the panel's frame for one draw (task 058): the header, the
    /// transcript windowed to its visible tail (honoring the scroll offset),
    /// and the prompt rows with the caret.
    ///
    /// The eight stages, in order, and where each width comes from (task 106's
    /// audit):
    ///
    /// 1. **Geometry** — the caller ([`App::draw`]) splits the grid with
    ///    [`split_areas`]; `area` is the panel's rect, `width` is it minus one
    ///    padding column on each side.
    /// 2. **Header** — [`compose_panel_header`], which never wraps: the title
    ///    is kept and the context label yields cells to it.
    /// 3. **Prompt** — [`panel_input_line`] at `width`, up to
    ///    [`PANEL_PROMPT_MAX_ROWS`] rows; the body shrinks by the rows used.
    /// 4. **Body** — [`App::panel_body_lines`] at `width`: the committed turns,
    ///    then the live turn.
    /// 5. **Window** — [`panel_body_window`] maps the scroll offset to the
    ///    visible slice, anchored so new output cannot drag it.
    /// 6. **Selection** — the visible lines are re-styled by display cells
    ///    ([`selected_line`]).
    /// 7. **Paint** — [`paint_panel`] partitions the rows (header, body,
    ///    prompt) and renders each with a `Paragraph` that never wraps.
    /// 8. **Invariant** — every composed line fits `width`, checked by
    ///    [`debug_assert_fit`]; clipping in `paint_panel` is impossible, not
    ///    just unlikely (DC-091).
    fn compose_panel_view(&mut self, area: Rect) -> PanelView {
        let focused = self.panel_focus == PaneFocus::Panel;
        // The panel's frame (the picker's box) consumes one column and one
        // row on each side: the content composes to the block's inner rect,
        // so every line fits the inner width and the rows fill the inner
        // height (header, body, prompt).
        let width = usize::from(area.width.saturating_sub(2)).max(1);
        let title_style = if focused {
            Style::default()
                .fg(theme::fg())
                .add_modifier(Modifier::BOLD)
        } else {
            auto_tag_style()
        };

        // The prompt grows up to three rows (defect D); the body shrinks by
        // exactly the rows it uses and the prompt never paints over the
        // header (defect H). `total` is the frame's inner height: the border
        // consumes one row on top and one on the bottom.
        let total = usize::from(area.height.saturating_sub(2));
        let (mut input, cursor_rel) = panel_input_line(
            self.panel_editor.buffer(),
            self.panel_editor.cursor(),
            width,
            focused,
            PANEL_PROMPT_MAX_ROWS,
        );
        let prompt_rows = input.len().min(total.saturating_sub(1));
        let body_height = total.saturating_sub(1 + prompt_rows);
        // When the height allows fewer rows than the prompt needs, keep the
        // rows around the caret (the caret's row is the one that matters).
        let mut caret_row = usize::from(cursor_rel.1);
        if prompt_rows == 0 {
            input.clear();
        } else if input.len() > prompt_rows {
            let start = caret_row
                .saturating_sub(prompt_rows - 1)
                .min(input.len() - prompt_rows);
            input = input.split_off(start);
            caret_row -= start;
        }

        let (mut lines, marker_index) = self.panel_body_lines(width);
        let full_len = lines.len();
        // Sticky scroll (defect G): new output below an anchored viewport
        // raises the `↓ new` affordance; at the bottom we follow again.
        if self.panel_scroll > 0 && self.panel_body_len > 0 && full_len > self.panel_body_len {
            self.panel_new_below = true;
        }
        self.panel_body_len = full_len;
        let header = compose_panel_header(
            width,
            self.app_owns_screen,
            self.panel_screen_lines,
            self.panel_new_below,
            title_style,
            auto_tag_style(),
        );

        // The window into the body, shared with the mouse (task 090).
        let (window_start, window_count) = panel_body_window(
            full_len,
            body_height,
            self.panel_scroll,
            self.panel_scroll_base,
        );
        // The marker's row within the visible body window (DC-060), tracked
        // through the tail windowing below.
        let mut reasoning_row = marker_index;
        if body_height == 0 {
            lines.clear();
            reasoning_row = None;
        } else if lines.len() > body_height {
            lines = lines.split_off(window_start);
            lines.truncate(body_height);
            reasoning_row = reasoning_row.and_then(|i| i.checked_sub(window_start));
        }
        // Task 090 (DC-077): paint the transcript selection on the visible
        // lines, mapped through the same window the mouse used (defect I:
        // columns are display cells).
        if let Some(selection) = self.panel_selection {
            for (offset, line) in lines.iter_mut().enumerate() {
                let index = window_start + offset;
                if index >= window_start + window_count {
                    break;
                }
                let count = line_display_width(line);
                if let Some((from, to)) = selection.columns_on(index, count) {
                    *line = selected_line(line, from, to);
                }
            }
        }
        // The render invariant (DC-091): nothing composed here may exceed the
        // panel's content width.
        debug_assert_fit(width, "panel header", std::slice::from_ref(&header));
        debug_assert_fit(width, "panel body", &lines);

        PanelView {
            header,
            body: lines,
            input,
            cursor: (
                cursor_rel.0,
                (total.saturating_sub(prompt_rows) as u16).saturating_add(caret_row as u16),
            ),
            reasoning_row,
        }
    }

    /// The panel's transcript lines, oldest first: the committed panel turns
    /// and then the live turn, all rendered with the inline path's renderer
    /// (DC-045) so the conversation reads the same wherever it appears.
    /// Returns the lines and the index of the live turn's `> Reasoning…`
    /// marker within them (the click target, DC-060), if any.
    fn panel_body_lines(&self, width: usize) -> (Vec<Line<'static>>, Option<usize>) {
        let mut lines: Vec<Line<'static>> = Vec::new();
        for turn in &self.panel_history {
            push_panel_turn(&mut lines, turn, width);
        }
        let marker_index = self.turn.as_ref().and_then(|turn| {
            // The human lane belongs to the panel too (task 110, DC-095): a
            // turn watched in the panel must show the user's own line and the
            // queue, or the lane would be typeable but invisible.
            let lane = lane_display(self.human.editor.buffer(), self.human.editor.cursor());
            let queued: Vec<String> = self.human.queue.iter().cloned().collect();
            let view = LivePanelTurn::from_active(turn, self.approval_deferred, &lane, &queued);
            push_live_panel_turn(&mut lines, &view, width)
        });
        if lines.is_empty() {
            // The empty state earns its space (defect I): the hints a fresh
            // panel cannot teach by itself.
            for text in empty_state_lines() {
                lines.extend(wrap_head_line(
                    Line::styled(text, auto_tag_style()),
                    0,
                    width,
                ));
            }
        }
        (lines, marker_index)
    }

    /// The ghost-text key action (task 018), if the key is consumed by the
    /// ghost: `Esc` dismisses a ready or pending suggestion (the key is
    /// swallowed, nothing reaches the shell), and `Tab`/`→` at end-of-line
    /// accepts a ready one — the mirror is armed (no cursor movement since
    /// the last Enter, so the cursor is at the end of the line). Returns
    /// `None` for every other key, which falls through to the normal
    /// routing (where it dismisses the suggestion via
    /// [`App::ghost_input_changed`]).
    fn ghost_key_action(&mut self, key: &KeyEvent) -> Option<GhostKeyAction> {
        if key.kind != KeyEventKind::Press
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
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
            KeyCode::Tab | KeyCode::Right
                if self.ghost.is_ready()
                    && self.watcher.armed()
                    // The acceptance appends bytes computed from the whole
                    // line, which readline only does at the end (DC-070).
                    && self.watcher.cursor_at_end() =>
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

    /// A ghost-relevant keystroke just reached the shell (task 018): any
    /// active suggestion is dismissed and an in-flight request is cancelled
    /// (the generation bump makes a late result stale), and the debounce
    /// clock restarts.
    fn ghost_input_changed(&mut self) {
        if self.ghost.is_ready() || self.ghost.is_pending() {
            self.ghost.on_new_input();
            self.ghost_remembered = false;
            self.ghost_stale = false;
            self.dirty = true;
        }
        self.ghost_input_at = Some(Instant::now());
    }

    /// Drive the ghost-text suggestion pipeline (task 018): apply the
    /// suggestion thread's results (only while the ghost is allowed), and —
    /// after the debounce has elapsed on a natural-language line with no
    /// active suggestion — serve a validated memory hit (task 028: the
    /// drift guard's path probes run on the suggestion thread, never on
    /// the keystroke path), a cache hit, or a fresh non-streaming
    /// translation call on a background thread.
    fn pump_ghost(&mut self) {
        let guard = ghost::allowed(
            AiAvailability::from_config(&self.config).is_enabled(),
            self.turn.is_some(),
            self.ai_mode,
            self.quote_choice.is_some()
                || self.exit_choice.is_some()
                || self.go_choice.is_some()
                || self.undo_view.is_some()
                || self.history_view.is_some()
                || self.resume_view.is_some(),
        );

        // Results from the suggestion thread (non-blocking). A result is
        // applied only while the ghost is allowed; a stale generation is
        // dropped inside `on_result`.
        let mut memory_missed = false;
        while let Ok((gen, line, result)) = self.ghost_rx.try_recv() {
            if !guard {
                continue;
            }
            match result {
                Ok(ghost::GhostPayload::Model(raw)) => {
                    let suggestion = ghost::sanitize_suggestion(&raw);
                    if suggestion.is_empty() {
                        continue;
                    }
                    self.ghost_cache.insert(line, suggestion.clone());
                    if self.ghost.on_result(gen, &suggestion) {
                        // A model suggestion replaces any memory tag.
                        self.ghost_remembered = false;
                        self.ghost_stale = false;
                        self.dirty = true;
                    }
                }
                Ok(ghost::GhostPayload::Memory { command, stale }) => {
                    // A validated memory hit (task 028): the `· remembered`
                    // tag, plus `⚠ stale?` when the drift guard flagged
                    // the pair.
                    if self.ghost.on_result(gen, &command) {
                        self.ghost_remembered = true;
                        self.ghost_stale = stale;
                        self.dirty = true;
                    }
                }
                Ok(ghost::GhostPayload::MemoryMiss) => {
                    // The drift guard found no usable hit: fall through to
                    // the cache/model request below (same frame — the flag
                    // stops the memory tier re-spawning for this line).
                    memory_missed = true;
                    self.ghost.dismiss();
                }
                Err(err) => {
                    // A failed suggestion is invisible to the user: no
                    // notice, just a log (failures are data). The ghost
                    // goes back to idle — an error must not leave the
                    // spinner spinning.
                    eprintln!("warning: ghost suggestion failed: {err}");
                    self.ghost.dismiss();
                    self.ghost_pending_at = None;
                    self.ghost_remembered = false;
                    self.ghost_stale = false;
                    self.dirty = true;
                }
            }
        }

        // A new request? Only when allowed, idle (nothing ready or in
        // flight), the mirror is in sync, the line looks like natural
        // language, and the debounce has elapsed.
        if !guard
            || self.ghost.is_ready()
            || self.ghost.is_pending()
            || !self.watcher.armed()
            // A suggestion appends after the whole line; with the cursor
            // mid-line (DC-070) that is not what readline would do.
            || !self.watcher.cursor_at_end()
            || !ghost::should_request(self.watcher.line(), &self.known_commands)
        {
            return;
        }
        let Some(last_key) = self.ghost_input_at else {
            return;
        };
        if last_key.elapsed() < Duration::from_millis(ghost::GHOST_DEBOUNCE_MS) {
            return;
        }

        let line = self.watcher.line().to_owned();

        // NL→command memory (task 023/028): a remembered pair is still
        // served instantly (no model call), with the `· remembered` tag —
        // but the drift guard's path probes run on the suggestion thread,
        // post-debounce: the filesystem checks never touch the keystroke
        // path. The cheap candidate lookup (no I/O) gates the spawn; a
        // `MemoryMiss` falls through to the cache/model below.
        if !memory_missed {
            let cwd = self.pty.cwd().map(|p| p.display().to_string());
            let same_cwd_only = self.config.tools.memory.same_cwd_only;
            if self
                .memory
                .scoped_lookup(&line, cwd.as_deref(), same_cwd_only)
                .is_some()
            {
                let memory = self.memory.clone();
                self.ghost.begin();
                // No spinner: the local validation resolves in
                // milliseconds (no `ghost_pending_at`).
                let gen = self.ghost.generation();
                let tx = self.ghost_tx.clone();
                std::thread::spawn(move || {
                    let payload = memory
                        .validated_lookup(&line, cwd.as_deref(), same_cwd_only)
                        .map(|(entry, freshness)| match freshness {
                            journal::memory::Freshness::Fresh => ghost::GhostPayload::Memory {
                                command: entry.command,
                                stale: false,
                            },
                            journal::memory::Freshness::Stale => ghost::GhostPayload::Memory {
                                command: entry.command,
                                stale: true,
                            },
                            journal::memory::Freshness::Gone => ghost::GhostPayload::MemoryMiss,
                        })
                        .unwrap_or(ghost::GhostPayload::MemoryMiss);
                    let _ = tx.send((gen, line, Ok(payload)));
                });
                self.dirty = true;
                return;
            }
        }

        self.ghost_input_at = None;

        // A cache hit is instant: no call, no spinner.
        if let Some(cached) = self.ghost_cache.get(&line) {
            let cached = cached.to_owned();
            if self.ghost.on_result(self.ghost.generation(), &cached) {
                // A cached model suggestion replaces any memory tag.
                self.ghost_remembered = false;
                self.ghost_stale = false;
                self.dirty = true;
            }
            return;
        }

        // A fresh call on a background thread: the same client/config as
        // the agent turns, a short non-streaming request (the one LLM
        // client path).
        self.ghost.begin();
        self.ghost_pending_at = Some(Instant::now());
        let gen = self.ghost.generation();
        let tx = self.ghost_tx.clone();
        let (base_url, key, model) = self.llm_target();
        std::thread::spawn(move || {
            let result = LlmClient::new(base_url, key).with_model(model).chat(
                &[
                    ChatMessage::system(ghost::system_prompt()),
                    ChatMessage::user(&line),
                ],
                100,
                0.0,
            );
            let _ = tx.send((gen, line, result.map(ghost::GhostPayload::Model)));
        });
        self.dirty = true;
    }

    /// The endpoint, key, and model a one-shot LLM job should use. Native
    /// mode resolves the dynamic loopback port from the managed state file,
    /// so ghost text, describe, and manual compaction follow the same client
    /// path without special-casing (DC-053).
    fn llm_target(&self) -> (String, Option<String>, String) {
        if self.config.llm.mode == LlmMode::Native {
            let model = self
                .config
                .llm
                .local_model
                .clone()
                .unwrap_or_else(|| self.config.llm.model.clone());
            let base_url = self
                .llama
                .clone()
                .or_else(LlamaSidecar::new)
                .and_then(|llama| llama.recorded_instance())
                .map_or_else(|| self.config.llm.base_url.clone(), |info| info.base_url());
            return (base_url, None, model);
        }
        let api_key =
            (!self.config.llm.api_key.trim().is_empty()).then(|| self.config.llm.api_key.clone());
        (
            self.config.llm.base_url.clone(),
            api_key,
            self.config.llm.model.clone(),
        )
    }

    /// Open the single-page settings panel on the app's terminal (the
    /// `:settings` path, no terminal setup/teardown): prefill from a fresh
    /// config load, falling back to the startup config on error. Returns
    /// `true` when the user asked to quit (Ctrl+Q in the panel).
    fn open_settings(&mut self) -> bool {
        // Task 086 (DC-073): the settings pane takes the whole terminal for as
        // long as it is open, so a running turn would be invisible behind it
        // (its transcript, its strip and its stop affordance). Refuse instead
        // of hiding it; the turn keeps the screen and `Esc` stops it.
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-2").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return false;
        }
        let prefill = match Config::load() {
            Ok(loaded) => loaded,
            Err(err) => {
                eprintln!("warning: could not reload config for the settings panel: {err}");
                self.config.clone()
            }
        };
        // The Open Terminal row shows "service running" while the sidecar
        // is up.
        let terminal_status = self.sidecar_info.as_ref().map(|info| info.port);
        match settings::run_modal(
            &mut self.terminal,
            &prefill,
            self.read_only,
            self.context_usage,
            terminal_status,
        ) {
            Ok(settings::SettingsOutcome::Saved { config, read_only }) => {
                let saved_ok = config.save().is_ok();
                // Hot-reload (task 026): the saved config becomes the live
                // config — the next turn registers its tools, nothing needs
                // a restart. A disk-save failure still applies the in-memory
                // draft (with a warning) so the app state never lags the
                // user's intent.
                self.apply_config(config);
                // The read-only toggle lives in the panel, not the config
                // file: apply it without clobbering the save notice.
                if read_only != self.read_only {
                    self.read_only = read_only;
                    if let Some(session) = &mut self.ai {
                        session.read_only = self.read_only;
                    }
                }
                if !saved_ok {
                    eprintln!("warning: failed to save config after the settings panel");
                }
            }
            Ok(settings::SettingsOutcome::Cancelled) => {}
            Ok(settings::SettingsOutcome::Quit) => {
                self.dirty = true;
                return true;
            }
            Err(err) => {
                eprintln!("warning: settings panel failed: {err}");
            }
        }
        self.dirty = true;
        false
    }

    /// Apply a saved config to the live app (task 026 hot-reload): the next
    /// turn builds its tool registry from the new config, the 127-line
    /// filter mirrors the new AI availability, and the context ring picks
    /// up a new context size. Nothing requires a restart after a Save.
    fn apply_config(&mut self, config: Config) {
        // The approval policy (task 109, DC-096): the settings row is the
        // persistent form of `:go`, so changing it here changes the live mode
        // too — but only when it actually changed, so saving an unrelated
        // setting never silently drops a runtime `:go`.
        let policy_changed = config.agent.approval_policy != self.config.agent.approval_policy;
        self.config = config;
        // A theme change takes effect on the next frame (task 048).
        crate::theme::set_by_name(&self.config.ui.theme);
        // A language change repaints on the next frame too (task 078 DC-066):
        // the panel edits the draft and Save applies it here.
        crate::i18n::set_by_name(&self.config.ui.language);
        // The animation switches (task 097, DC-084): re-resolve the master and
        // every effect; turning one off cancels it immediately.
        self.animations.set_config(&self.config.ui);
        self.filter
            .set_enabled(AiAvailability::from_config(&self.config).is_enabled());
        // Journal master switch (DC-024): hot-applied; retention/caps take
        // effect at the next startup prune.
        crate::journal::set_enabled(self.config.tools.journal.enabled);
        // The approval policy row (task 109, DC-096): the live handle follows
        // the config when the row changed.
        if policy_changed {
            let policy = ApprovalPolicy::from(self.config.agent.approval_policy);
            self.set_approval_policy(policy);
        }
        // The conversation's context size was captured at creation; re-derive
        // it so compression and the ring total track the new config.
        if let Some(session) = self.ai.as_mut() {
            session.state.context_size = self.config.llm.effective_context_size();
        }
        // Managed local model (DC-053): hot-apply a mode/model change from
        // `:settings`. Leaving Native stops the server; entering it adopts the
        // saved port and pre-warms when the model is installed.
        if self.config.llm.mode == LlmMode::Native {
            if let Some(candidate) = self
                .config
                .llm
                .local_model
                .as_deref()
                .and_then(llamacpp::model)
            {
                if self.llama.is_none() {
                    self.llama = LlamaSidecar::new();
                }
                if let Some(llama) = self.llama.clone() {
                    if let Some(info) = llama.recorded_instance() {
                        self.config.llm.base_url = info.base_url();
                    }
                    self.config.llm.model = candidate.id.to_owned();
                    self.config.llm.api_key.clear();
                    let ctx = self.config.llm.effective_context_size();
                    let flavor = self.gpu.flavor;
                    if llama.model_installed(candidate) {
                        std::thread::spawn(move || {
                            let _ = llama.ensure_running(candidate, ctx, flavor);
                        });
                    }
                }
            }
        } else if let Some(llama) = &self.llama {
            llama.terminate();
        }
        self.context_usage = self.context_usage_of();
        self.notice = Some((
            crate::i18n::t("app-settings-saved-the-new-config-is-active").to_owned(),
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Toggle read-only mode (DC-017, the `:ro` path): applies to new turns
    /// and the current conversation's next turn; a turn already running
    /// keeps the mode it started with.
    fn toggle_read_only(&mut self) {
        self.read_only = !self.read_only;
        if let Some(session) = &mut self.ai {
            session.read_only = self.read_only;
        }
        self.notice = Some((
            crate::i18n::ta(
                "app-read-only-mode",
                &[(
                    "arg1",
                    format!("{}", if self.read_only { "on" } else { "off" }),
                )],
            ),
            Instant::now(),
        ));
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

    /// The shell reported `command not found` for `command` (DC-016). With AI
    /// enabled the turn starts **directly** (DC-032, amending DC-020): no
    /// per-typo `[y/N]` question. With AI off nothing happens — the shell error
    /// stays visible (the filter is a pass-through). The sticky conversation is
    /// reused when one is active.
    fn on_command_not_found(&mut self, command: &str) {
        // Task 085 (DC-072): a full-screen app owns the screen and the byte
        // stream. `command not found` in its output is the *app's* text, not
        // the shell's failure — a turn started here would react to a log line
        // and paint over the app (the reported chaos). The 127 line is not
        // filtered either (see the drain loop), so the app keeps its screen.
        if self.app_owns_screen {
            return;
        }
        // Task 017: the seam now *knows* an exit code (127) — the explain
        // input carries it until the next line is submitted.
        self.last_exit = Some(127);
        if !AiAvailability::from_config(&self.config).is_enabled() || self.turn.is_some() {
            return;
        }
        if self.quote_choice.is_some() || self.exit_choice.is_some() || self.go_choice.is_some() {
            // A quote choice is open: its intercepted Enter never reached the
            // shell, so this 127 cannot belong to it — leave it alone. The
            // quit confirmation (task 084) holds the keyboard the same way.
            return;
        }
        // The AI input is the full pending line when this 127 is for it
        // (arguments survive), else the bare detected command name. The
        // matched pending line is consumed.
        let input = input_for_seam(&self.pending.peek().map(str::to_owned), command);
        self.pending.matched(command);
        // The line already ran and was recorded as shell work; it becomes the
        // turn's input, so take it back from the context log (DC-021).
        self.unlog_shell_line(&input);
        // The DC-019 filter drops the 127 line silently while the turn runs;
        // no suspension/reveal is involved anymore.
        self.dirty = true;
        self.start_turn(input);
    }

    /// Resolve the open quote choice with a key press (DC-020): `y` accepts —
    /// the typed line goes to the AI untouched (bash's readline is cleared,
    /// since the line is not a shell command anymore) and the turn starts
    /// with it; `n`/`N`/`Esc`/`Enter` decline — the intercepted Enter is
    /// handed to the shell (today's PS2 behavior); any other key is swallowed
    /// while the choice is open.
    fn handle_quote_choice_key(&mut self, key: KeyEvent) {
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
    fn handle_exit_choice_key(&mut self, key: KeyEvent) {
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
                    crate::i18n::t("app-quit-cancelled").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
            }
            // Keep waiting: the confirmation stays open.
            ChoiceDecision::Keep => self.exit_choice = Some(choice),
        }
    }

    /// Raise the quit confirmation (task 084), `source` naming who asked
    /// (`None` = the user's own typed word, `Some("the assistant")` = the
    /// model's `basher` tool). Nothing else about the app changes: quitting
    /// happens only if the user answers `y`.
    fn confirm_exit(&mut self, source: Option<&str>) {
        // A turn owns the overlay (task 112): a confirmation opened from the
        // lane would be invisible behind the live transcript while still
        // eating `y`/`n`. Refuse it with a notice, like `:settings`.
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-3").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.exit_choice = Some(ExitChoice {
            prompt: exit_choice_line(source),
        });
        self.dirty = true;
    }

    /// Open the undo list (`:undo`, DC-024): the recent destructive ops
    /// from the journal, newest first. The previous op's post-command
    /// fingerprint is taken first (task 029) — opening the list is one of
    /// the observation points, and the restore guard needs it. A notice
    /// for the degenerate cases (no journal, nothing undoable).
    fn open_undo(&mut self) {
        // A turn owns the overlay (task 112): the lane can now reach `:undo`
        // mid-turn, but the list would fight the live transcript for the same
        // rows — say so instead, exactly as `:resume` does.
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-undo-is-unavailable").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let Some(journal) = crate::journal::get() else {
            self.notice = Some((
                crate::i18n::t("app-journal-not-initialized-nothing-to-undo").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        // Task 029: the previous op has finished by the time the list
        // opens; hash its tracked files so the guard can compare.
        crate::journal::fingerprint_previous();
        let records = crate::journal::restore::load_records(journal.journal_dir());
        let ops = crate::journal::restore::build_ops(&records, UNDO_LIST_LIMIT);
        if ops.is_empty() {
            self.notice = Some((
                crate::i18n::t("app-no-undoable-operations-in-the-journal").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.undo_view = Some(UndoView {
            ops,
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        });
        self.dirty = true;
    }

    /// Handle one key while the undo list is open (DC-024): the list owns
    /// the keyboard. Esc/q close (or cancel the warning first), ↑/↓/k/j
    /// move (wrapping), Enter toggles the bounded before-vs-after preview,
    /// r restores. With external verification on (task 029) a drifted op
    /// first opens the warning view; a second r on it restores anyway. The
    /// fresh safety snapshot always runs first, then the restore, then the
    /// undo is journaled — the list stays open on a failure, with the
    /// error line.
    fn handle_undo_key(&mut self, key: KeyEvent) {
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

    /// Restore the op at the index (DC-024): a fresh safety snapshot of the
    /// current state is taken *before* anything is written (so the undo is
    /// itself undoable), then the restore runs and the undo itself is
    /// journaled. A conflict or failure keeps the list open with the error
    /// line — it never crashes.
    fn undo_restore(&mut self, index: usize) {
        let Some(journal) = crate::journal::get() else {
            self.undo_error(crate::i18n::t("app-journal-not-initialized-2"));
            return;
        };
        let Some(op) = self
            .undo_view
            .as_ref()
            .and_then(|view| view.ops.get(index))
            .cloned()
        else {
            return;
        };
        match crate::journal::restore::restore(&journal, &op, crate::journal::Author::Human) {
            Ok(report) if report.ok() => {
                self.undo_view = None;
                self.notice = Some((report.summary(), Instant::now()));
                self.dirty = true;
            }
            Ok(report) => self.undo_error(report.summary()),
            Err(message) => self.undo_error(message),
        }
    }

    /// Record a restore failure in the open list (the list stays open).
    fn undo_error(&mut self, message: impl Into<String>) {
        if let Some(view) = self.undo_view.as_mut() {
            view.error = Some(message.into());
        }
        self.dirty = true;
    }

    /// Open the fuzzy history picker (`Ctrl+R`, task 019): the journal's
    /// entries (all sessions, newest first), exit marks for AI-run commands
    /// from the persisted conversations. A notice for the degenerate case
    /// (no journal). The picker reads the file on open — it is pruned at
    /// startup (DC-024) and re-opened per keystroke is wasteful.
    fn open_history(&mut self) {
        let Some(journal) = crate::journal::get() else {
            self.notice = Some((
                crate::i18n::t("app-journal-not-initialized-no-history").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let all = crate::history::load(
            journal.journal_dir(),
            crate::ai::persistence::sessions_dir().as_deref(),
        );
        let session = journal.session().to_owned();
        let cwd = self.strip_cwd.as_ref().map(|p| p.display().to_string());
        let mut view = HistoryView {
            all,
            entries: Vec::new(),
            query: String::new(),
            scope: crate::history::Scope::Global,
            selected: 0,
        };
        view.refilter(cwd.as_deref(), &session);
        self.history_view = Some(view);
        self.dirty = true;
    }

    /// Re-apply the open picker's scope + query filter (the cwd and session
    /// come from the live PTY and the journal).
    fn refilter_history(&mut self) {
        let (cwd, session) = match crate::journal::get() {
            Some(journal) => (
                self.strip_cwd.as_ref().map(|p| p.display().to_string()),
                journal.session().to_owned(),
            ),
            None => return,
        };
        if let Some(view) = self.history_view.as_mut() {
            view.refilter(cwd.as_deref(), &session);
        }
        self.dirty = true;
    }

    /// Handle one key while the history picker is open (task 019): the
    /// picker owns the keyboard. Esc/q/Ctrl+R close (nothing is forwarded —
    /// the shell's line is untouched), Tab cycles the scope, ↑/↓/k/j move
    /// (wrapping), Backspace/chars edit the query, Enter inserts the
    /// selection **editable** (kill-line + the line's bytes), Alt+Enter
    /// inserts **and runs** (a trailing CR). Returns `true` when bytes were
    /// written to the PTY (informational; the echo is event-driven, task 063).
    fn handle_history_key(&mut self, key: KeyEvent) -> bool {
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

    /// Insert the picked history line at the shell prompt (task 019):
    /// readline's kill-line wipes the current line, the line's bytes are
    /// written (editable — no CR — or with a CR to run it), and the line
    /// mirror re-syncs to the inserted line (the task 018 ghost-acceptance
    /// pattern). The picker closes either way.
    fn history_insert(&mut self, line: &str, run: bool) {
        let bytes = crate::history::insert_bytes(line, run);
        if self.pty.writer().write(&bytes).is_ok() {
            self.watcher.sync(line);
        }
        self.history_view = None;
        self.dirty = true;
    }

    /// Open the session picker (`:resume`, task 020): the saved
    /// conversations, newest (file mtime) first. Refused while a turn runs
    /// (the builtin guard convention — the conversation state is then
    /// mid-flight on the agent thread), with a notice for the degenerate
    /// cases (no config dir, no saved sessions).
    fn open_resume(&mut self) {
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-resume-is-unavailable").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let Some(dir) = crate::ai::persistence::sessions_dir() else {
            self.notice = Some((
                crate::i18n::t("app-no-config-directory-no-saved-sessions").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let all = crate::ai::persistence::list_sessions(&dir);
        if all.is_empty() {
            self.notice = Some((
                crate::i18n::t("app-no-saved-sessions-yet").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.resume_view = Some(ResumeView {
            all,
            entries: Vec::new(),
            query: String::new(),
            selected: 0,
        });
        self.refilter_resume();
    }

    /// Re-apply the open picker's query filter, clamping the selection.
    fn refilter_resume(&mut self) {
        if let Some(view) = self.resume_view.as_mut() {
            view.entries = filter_resume_entries(&view.all, &view.query);
            view.selected = view.selected.min(view.entries.len().saturating_sub(1));
        }
        self.dirty = true;
    }

    /// Handle one key while the session picker is open (task 020): the
    /// picker owns the keyboard. Esc/q close, ↑/↓/k/j move (wrapping),
    /// Backspace/chars edit the query, Enter resumes the selection. Nothing
    /// is ever forwarded to the shell.
    fn handle_resume_key(&mut self, key: KeyEvent) {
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

    /// Resume the picked session (task 020): the CURRENT conversation is
    /// rotated to disk *first* (it is never lost), then a fresh
    /// [`AiSession`] is rebuilt from the record — the SAME session id (the
    /// journal interleave and the sidecar's per-session state stay
    /// continuous), the record's read-only flag restored (the app-level
    /// `:ro` state follows the resumed conversation), and the record's cwd
    /// re-synced to the sidecar (best-effort — a failed sync is surfaced,
    /// and the next turn re-syncs it anyway). A dim banner is committed to
    /// the scrollback. Resuming the session already in memory is a no-op.
    ///
    /// The DC-021 sticky context needs no special handling: the next turn
    /// injects the shell log as usual.
    fn resume_selected(&mut self, entry_index: usize) {
        let Some(view) = self.resume_view.as_ref() else {
            return;
        };
        let Some(&row) = view.entries.get(entry_index) else {
            return;
        };
        let Some(item) = view.all.get(row) else {
            return;
        };
        let record = item.record.clone();
        let time = item
            .mtime
            .map(|t| t.format("%H:%M").to_string())
            .unwrap_or_else(|| "—".to_owned());
        // The same session already in memory: a no-op.
        if self
            .ai
            .as_ref()
            .is_some_and(|session| session.state.session_id == record.id)
        {
            self.resume_view = None;
            self.notice = Some((
                crate::i18n::t("app-already-in-this-conversation").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // Rotate the current conversation to disk before it is replaced.
        self.persist_conversation();
        // The honest tool list (the same one a fresh turn gets): the
        // default registry for the current config plus `spawn_subagent` and
        // `basher` (task 084).
        let registry = build_default_registry(&self.config, self.sidecar_info.as_ref());
        let mut tools = registry.list();
        tools.push((
            "spawn_subagent".to_owned(),
            crate::tools::subagent::DESCRIPTION.to_owned(),
        ));
        tools.push((
            "basher".to_owned(),
            crate::tools::basher::DESCRIPTION.to_owned(),
        ));
        let prompt = system_prompt(&self.config, &tools);
        let state = crate::ai::persistence::state_from_record(
            &record,
            &prompt,
            self.config.llm.context_size,
        );
        self.read_only = record.read_only;
        // Trust rules are session-scoped (DC-028): a restored conversation
        // starts with an empty allow-list.
        // AFK (task 025, DC-030): a restored conversation never starts in
        // AFK (the flag is live, not persisted); its recorded episodes are
        // kept for the audit.
        // AUTO (task 109, DC-096): a restored conversation never starts in
        // AUTO either — the live policy goes back to the configured default,
        // so a previous session's `:go` cannot follow the user into this one.
        self.reset_approval_policy();
        self.ai = Some(AiSession {
            state,
            read_only: record.read_only,
            policy: ApprovalPolicy::from(self.config.agent.approval_policy),
            started_at: record.started_at.clone(),
            trust: TrustRules::new(),
            afk: false,
            afk_windows: record.afk_windows.clone(),
        });
        self.context_usage = self.context_usage_of();
        // Best-effort sidecar cwd re-sync: only when the record carried a
        // cwd AND a sidecar instance is known. When the sidecar is not
        // running the next turn re-syncs the cwd on its own, so the gap is
        // silent.
        if let (Some(cwd), Some(info)) = (record.cwd.as_deref(), self.sidecar_info.as_ref()) {
            if let Err(err) = OpenTerminalClient::new(
                format!("http://127.0.0.1:{}", info.port),
                info.api_key.clone(),
            )
            .set_session_cwd(&record.id, std::path::Path::new(cwd))
            {
                self.notice = Some((
                    crate::i18n::ta(
                        "app-could-not-restore-the-session-cwd-err",
                        &[("err", format!("{err}"))],
                    ),
                    Instant::now(),
                ));
            }
        }
        // Task 058: resuming from the panel must not write a banner into the
        // full-screen app's PTY (the commit helper sends a newline). Replace
        // the panel history with the resumed conversation and leave the app
        // untouched; the normal shell path keeps the banner.
        if self.app_owns_screen {
            self.panel_history.clear();
            self.panel_screen_lines = 0;
            self.notice = Some((
                crate::i18n::t("app-resumed-a-saved-conversation-panel-history-reset").to_owned(),
                Instant::now(),
            ));
        } else {
            self.commit_banner(&resume_banner(&time, record.messages.len()));
        }
        self.resume_view = None;
        self.dirty = true;
    }

    /// Commit a one-line dim banner into the scrollback (task 020): the
    /// transcript-commit mechanism in miniature — erase below the cursor,
    /// write the banner, and let the shell print a fresh prompt below it
    /// (keeping readline in sync).
    fn commit_banner(&mut self, text: &str) {
        let mut commit = String::new();
        commit.push_str("\r\x1b[J"); // column 0, then erase everything below
        commit.push_str("\x1b[2m"); // dim
        commit.push_str(text);
        commit.push_str("\x1b[0m");
        self.state.feed(commit.as_bytes());
        // The shell executes the empty line and prints a fresh prompt below
        // the banner.
        let _ = self.pty.writer().write(b"\n");
    }

    /// Handle a key while AI mode is on (DC-021): the shell must not see it.
    /// Returns `true` when the app should quit (Ctrl+Q).
    fn handle_ai_mode_key(&mut self, key: KeyEvent) -> bool {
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

    /// Dispatch one built-in and fold its one-bit "leave" outcome into
    /// `quit_requested` (task 112): AI mode, the human lane and the palette
    /// all end here, so the unknown-name notice cannot drift between them.
    fn apply_builtin(&mut self, builtin: builtins::Builtin) {
        match builtin {
            builtins::Builtin::Unknown(name) => {
                self.notice = Some((
                    crate::i18n::ta(
                        "app-unknown-built-in-command-name-press-f1-2",
                        &[("name", format!("{name}"))],
                    ),
                    Instant::now(),
                ));
                self.dirty = true;
            }
            builtin => {
                if self.run_builtin(builtin) {
                    // The built-in asked to leave (the settings panel's quit):
                    // the event loop takes the teardown.
                    self.quit_requested = true;
                }
            }
        }
    }

    /// Run a built-in `:`-command (task 046). One dispatch serves both
    /// input paths: the shell prompt (a `:`-line intercepted by
    /// `LineWatcher`, DC-011) and AI mode (where the line would otherwise be
    /// sent to the model as chat). Returns `true` when the caller must leave
    /// the event loop to re-enter a modal (the settings panel).
    fn run_builtin(&mut self, builtin: builtins::Builtin) -> bool {
        match builtin {
            builtins::Builtin::Settings => {
                // The shared `:settings` path (also the
                // Settings segment / Alt+S).
                if self.open_settings() {
                    // The caller performs the teardown.
                    return true;
                }
            }
            builtins::Builtin::ReadOnly => {
                // The shared `:ro` path (also the RO
                // segment / Alt+R).
                self.toggle_read_only();
            }
            builtins::Builtin::Skills => {
                // Human inspection only (DC-023): a listing, never an
                // invocation. A small directory read, only when the user asks.
                // BR-017: the listing is a scrollable reply overlay, not a
                // one-line notice that vanishes.
                let loaded = crate::skills::load_current();
                self.open_info(crate::skills::render_lines(&loaded.skills));
            }
            builtins::Builtin::Journal => {
                // Journal stats (DC-024): one-line notice —
                // entries, sizes, retention. A small read
                // (file sizes + a line count), only when
                // asked.
                let line = crate::journal::stats_line()
                    .unwrap_or_else(|| crate::i18n::t("app-journal-not-initialized-3").to_owned());
                self.notice = Some((line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Undo => {
                // The undo list (DC-024): an inline overlay
                // below the shell cursor (the `:settings`
                // pattern — the Enter was already swallowed
                // and the line killed above).
                self.open_undo();
            }
            builtins::Builtin::Explain => {
                // Explain the last output (task 017): the
                // `Ctrl+X` path as a typed command.
                self.explain_last_output();
            }
            builtins::Builtin::Export { clip } => {
                // Transcript export (task 024): a Markdown
                // file in the home directory, or the
                // clipboard via OSC 52.
                self.export_session(clip);
            }
            builtins::Builtin::Resume => {
                // The session picker (task 020): an inline
                // overlay below the shell cursor (the
                // `:undo` pattern — the Enter was already
                // swallowed and the line killed above).
                self.open_resume();
            }
            builtins::Builtin::Memory { rm } => {
                // NL→command memory (task 023). A deletion is a one-line
                // notice (journaled as a tombstone in memory.jsonl); the bare
                // listing is a scrollable reply overlay (BR-017). The store is
                // two things now (task 054): the input memory (its listing
                // carries a pointer to `:notes`).
                if let Some(target) = rm {
                    let line = match self.memory.remove(&target) {
                        Some(entry) => crate::i18n::ta(
                            "app-memory-removed",
                            &[("arg1", format!("{}", entry.phrase))],
                        ),
                        None => crate::i18n::t("app-memory-no-such-entry").to_owned(),
                    };
                    self.notice = Some((line, Instant::now()));
                    self.dirty = true;
                } else {
                    self.open_info(self.memory.render_lines());
                }
            }
            builtins::Builtin::Notes { rm } => {
                // AI notes (task 054, DC-049). A small file read, only when
                // the user asks. A removal or the unavailable case is a
                // one-line notice; the bare listing is a scrollable reply
                // overlay (BR-017).
                let notes = crate::notes::load_current();
                if !notes.is_enabled() {
                    self.notice = Some((
                        crate::i18n::t("app-notes-unavailable-no-config-directory").to_owned(),
                        Instant::now(),
                    ));
                    self.dirty = true;
                } else if let Some(target) = rm {
                    let line = match notes.remove(&target) {
                        Some(note) => crate::i18n::ta(
                            "app-notes-removed",
                            &[
                                ("arg1", format!("{}", note.id)),
                                ("arg2", format!("{}", truncate_line(&note.text, 60))),
                            ],
                        ),
                        None => crate::i18n::ta(
                            "app-notes-no-note-matches-target",
                            &[("target", format!("{target}"))],
                        ),
                    };
                    self.notice = Some((line, Instant::now()));
                    self.dirty = true;
                } else {
                    self.open_info(crate::notes::render_lines(&notes.entries()));
                }
            }
            builtins::Builtin::Note { text } => {
                // Hand-seeding (`:note <text>`): the same store
                // and validation as the model's `remember`
                // tool, machine-scoped, with the shell's cwd
                // as provenance.
                let cwd = self.pty.cwd();
                let cwd = cwd.as_deref().and_then(std::path::Path::to_str);
                let notes = crate::notes::load_current();
                let line = if text.trim().is_empty() {
                    crate::i18n::t("app-notes-note-text-save-a-fact-by").to_owned()
                } else {
                    let source = crate::notes::NoteSource::human(cwd);
                    match notes.remember(&text, &[], crate::notes::MACHINE_SCOPE, &source) {
                        Ok(outcome) => crate::i18n::ta(
                            "app-notes",
                            &[
                                (
                                    "arg1",
                                    format!(
                                        "{}",
                                        if outcome.created { "saved" } else { "updated" }
                                    ),
                                ),
                                ("arg2", format!("{}", outcome.note.id)),
                                ("arg3", format!("{}", truncate_line(&outcome.note.text, 60))),
                            ],
                        ),
                        Err(err) => crate::i18n::ta("app-notes-err", &[("err", format!("{err}"))]),
                    }
                };
                self.notice = Some((line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Trust { clear } => {
                // The session's trust rules (task 021): a
                // one-line listing notice, or a clear. The
                // rules live on the turn while one is
                // running, on the sticky session otherwise.
                let line = if clear {
                    match &mut self.turn {
                        Some(turn) => {
                            turn.trust.clear();
                            crate::i18n::t("app-trust-all-rules-cleared").to_owned()
                        }
                        _ => match &mut self.ai {
                            Some(session) => {
                                session.trust.clear();
                                crate::i18n::t("app-trust-all-rules-cleared-2").to_owned()
                            }
                            None => crate::i18n::t("app-trust-no-rules").to_owned(),
                        },
                    }
                } else {
                    let rules = self
                        .turn
                        .as_ref()
                        .map(|t| t.trust.clone())
                        .or_else(|| self.ai.as_ref().map(|s| s.trust.clone()));
                    let policy = self.policy_label();
                    let auto = self.go_mode();
                    rules
                        .map(|r| r.render_report(&policy, auto))
                        .unwrap_or_else(|| TrustRules::new().render_report(&policy, auto))
                };
                self.notice = Some((line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Go { off } => {
                // AUTO (task 109, DC-096): `:go` enables it behind a
                // confirmation, `:go off` returns to the configured policy.
                if off {
                    self.disable_go();
                } else {
                    self.request_go();
                }
            }
            builtins::Builtin::Afk => {
                // AFK mode (task 025, DC-030): an
                // approval-policy overlay — read-only
                // commands auto-run, mutating ones still
                // ask.
                self.toggle_afk();
            }
            builtins::Builtin::New => {
                // A fresh conversation (task 034, DC-033):
                // the explicit reset — the current one is
                // saved, the AI state is cleared.
                self.start_new_conversation();
            }
            builtins::Builtin::Compress { focus } => {
                // `:compress [focus]` (task 046): compact the
                // conversation now, keeping only the last
                // exchange verbatim.
                self.compress_now(focus);
            }
            builtins::Builtin::Help => {
                // `:help` / `:commands` (task 046): the same list F1 opens.
                self.open_palette();
            }
            builtins::Builtin::Exit => {
                // `:exit` / `:quit` / `:q` (task 084): ask first. The built-in
                // path intercepts the Enter (the shell never sees the line),
                // and the teardown is the same one Ctrl+Q uses — via
                // `quit_requested` when the confirmation is accepted.
                self.confirm_exit(None);
            }
            builtins::Builtin::Kill { target, force } => {
                // `:kill` (task 087): the terminal service's running commands
                // — one line, never a silent no-op.
                let line = self.kill_commands(target.as_deref(), force);
                self.notice = Some((line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Copy => {
                // `:copy` (task 088, DC-075): the mouse selection, through the
                // same OSC 52 path the drag's release uses. `copy_selection`
                // sets its own notice (including "nothing is selected").
                self.copy_selection();
            }
            builtins::Builtin::Reset => {
                // `:reset` (task 108, DC-093): the `Ctrl+Alt+X` chord as a
                // typed command — the ownership escape out of a program or a
                // stuck full-screen app. It sets its own notice.
                self.reset_terminal();
            }
            builtins::Builtin::Unknown(name) => {
                self.notice = Some((
                    crate::i18n::ta(
                        "app-unknown-built-in-command-name-try-settings",
                        &[("name", format!("{name}"))],
                    ),
                    Instant::now(),
                ));
                self.dirty = true;
            }
        }
        false
    }

    /// `:kill` (task 087): the terminal service's running commands — list
    /// them, or stop one (`force` = SIGKILL) or all of them. One line for the
    /// notice; every failure is stated, never a silent no-op.
    ///
    /// The processes are scoped by the conversation's session id (the same one
    /// the tools use), so this can never touch another session's work.
    fn kill_commands(&self, target: Option<&str>, force: bool) -> String {
        let Some(info) = self.sidecar_info.as_ref() else {
            return crate::i18n::t("app-kill-the-terminal-service-is-not-running").to_owned();
        };
        let Some(session_id) = self
            .ai
            .as_ref()
            .map(|session| session.state.session_id.clone())
        else {
            return crate::i18n::t("app-kill-no-commands-nothing-has-been-run").to_owned();
        };
        let client = OpenTerminalClient::new(
            format!("http://127.0.0.1:{}", info.port),
            info.api_key.clone(),
        );
        let processes = match client.running_processes(&session_id) {
            Ok(processes) => processes,
            Err(err) => return format!("kill: {err}"),
        };
        let Some(target) = target else {
            return crate::tools::open_terminal::format_process_notice(&processes);
        };
        if target == "all" {
            if processes.is_empty() {
                return crate::i18n::t("app-kill-no-commands-are-running").to_owned();
            }
            let mut stopped = 0usize;
            let mut failed: Vec<String> = Vec::new();
            for (id, _) in &processes {
                match client.kill_process(&session_id, id, force) {
                    Ok(_) => stopped += 1,
                    Err(err) => failed.push(format!("{id}: {err}")),
                }
            }
            let mut line = crate::i18n::ta(
                "app-kill-stopped-stopped-command-s",
                &[
                    ("stopped", format!("{stopped}")),
                    ("arg1", format!("{}", if force { " (SIGKILL)" } else { "" })),
                ],
            );
            if !failed.is_empty() {
                line.push_str(&crate::i18n::ta(
                    "app-failed",
                    &[("arg1", format!("{}", failed.join("; ")))],
                ));
            }
            return line;
        }
        match crate::tools::open_terminal::resolve_process(&processes, target) {
            Ok(id) => match client.kill_process(&session_id, id, force) {
                Ok(_) => crate::i18n::ta(
                    "app-kill-stopped-id",
                    &[
                        ("id", format!("{id}")),
                        ("arg1", format!("{}", if force { " (SIGKILL)" } else { "" })),
                    ],
                ),
                Err(err) => format!("kill: {err}"),
            },
            Err(message) => format!("kill: {message}"),
        }
    }

    /// Task 111 / DC-094: stop cancels the work, not only the thinking.
    /// Sends `kill_process` (SIGTERM, or SIGKILL when `force`) for every
    /// command the turn started that is still running — **from the UI
    /// thread**, because the tool is blocked in a 15 s status poll and
    /// cannot signal itself. The flag is set too, so the tool's next poll
    /// check returns a truthful stopped result and the loop ends.
    fn cancel_running_commands(&mut self, force: bool) {
        // Snapshot everything from the turn up front (owned data only) so
        // the borrow ends before the `&mut self` work below. The session id
        // comes from the turn: `App::ai` is `None` for the whole turn (the
        // agent thread owns the session).
        let (running_count, plan, first_command, all_pids, session_id) = {
            let Some(turn) = self.turn.as_ref() else {
                return;
            };
            if turn.running.is_empty() {
                return;
            }
            let plan = match &turn.cancel {
                Some(state) => cancel_kill_plan(&turn.running, state, force),
                None => turn
                    .running
                    .iter()
                    .map(|command| (command.process_id.clone(), force))
                    .collect(),
            };
            (
                turn.running.len(),
                plan,
                turn.running[0].command.clone(),
                turn.running
                    .iter()
                    .map(|command| command.process_id.clone())
                    .collect::<Vec<String>>(),
                turn.session_id.clone(),
            )
        };
        let verb = if force { "SIGKILL" } else { "SIGTERM" };
        crate::trace::log(crate::i18n::ta(
            "app-cancel-requested-verb-running-count-command-s",
            &[
                ("verb", format!("{verb}")),
                ("running_count", format!("{running_count}")),
                ("arg1", format!("{}", plan.len())),
            ],
        ));
        // The stop flag always: the tool's poll loop checks it between polls
        // and the agent loop checks it between rounds.
        if let Some(turn) = self.turn.as_mut() {
            turn.stop.store(true, Ordering::Relaxed);
            turn.cancel.get_or_insert_with(CancelState::new);
        }
        self.dirty = true;
        // Service unreachable: the flag alone ends the turn promptly; the
        // notice names what was not signalled.
        let Some(info) = self.sidecar_info.as_ref() else {
            let pids = all_pids.join(", ");
            crate::trace::log(crate::i18n::ta(
                "app-cancel-service-unreachable-pids-not-signalled",
                &[("pids", format!("{pids}"))],
            ));
            self.notice = Some((
                crate::i18n::ta(
                    "app-stopped-cancelling-first-command-the-terminal-service",
                    &[
                        ("first_command", format!("{first_command}")),
                        ("pids", format!("{pids}")),
                    ],
                ),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        if plan.is_empty() {
            // Every pid already signalled (a double press in flight): the
            // first notice stands.
            return;
        }
        let client = OpenTerminalClient::new(
            format!("http://127.0.0.1:{}", info.port),
            info.api_key.clone(),
        );
        let mut failed: Vec<String> = Vec::new();
        for (pid, _) in &plan {
            match client.kill_process(&session_id, pid, force) {
                Ok(_) => {
                    let ms = self
                        .turn
                        .as_ref()
                        .and_then(|turn| turn.cancel.as_ref())
                        .map(|state| state.requested_at.elapsed().as_millis())
                        .unwrap_or_default();
                    crate::trace::log(crate::i18n::ta(
                        "app-cancel-verb-sent-to-pid-ms-ms",
                        &[
                            ("verb", format!("{verb}")),
                            ("pid", format!("{pid}")),
                            ("ms", format!("{ms}")),
                        ],
                    ));
                }
                Err(err) => {
                    crate::trace::log(crate::i18n::ta(
                        "app-cancel-kill-failed-for-pid-err",
                        &[("pid", format!("{pid}")), ("err", format!("{err}"))],
                    ));
                    failed.push(format!("{pid}: {err}"));
                }
            }
        }
        if let Some(turn) = self.turn.as_mut() {
            if let Some(state) = turn.cancel.as_mut() {
                for (pid, forced) in &plan {
                    if *forced {
                        state.killed.insert(pid.clone());
                    } else {
                        state.terminated.insert(pid.clone());
                    }
                }
                if force {
                    // The automatic escalation is a one-shot (above); a user
                    // second press re-enters this path and may retry.
                    state.force_attempted = true;
                }
            }
        }
        if failed.is_empty() {
            self.notice = Some((
                crate::i18n::ta(
                    "app-stopped-cancelling-first-command",
                    &[("first_command", format!("{first_command}"))],
                ),
                Instant::now(),
            ));
        } else {
            self.notice = Some((
                crate::i18n::ta(
                    "app-stopped-cancelling-first-command-kill-failed",
                    &[
                        ("first_command", format!("{first_command}")),
                        ("arg1", format!("{}", failed.join("; "))),
                    ],
                ),
                Instant::now(),
            ));
        }
        self.dirty = true;
    }

    /// Task 111 / DC-094: no orphans. When a turn ends, every command it
    /// started is finished, killed, or reported — and *which* of the three
    /// depends on why the turn ended:
    ///
    /// - **Stopped** (`stopped`): the user asked for the work to end, so
    ///   whatever is still in `turn.running` and was not already signalled
    ///   by the cancel gets a SIGTERM from the UI thread, and the outcome —
    ///   naming the pids — goes to the notice.
    /// - **Any other end**: the command outlived the turn, and DC-015 is
    ///   explicit that a budget is not a kill order — the user may still
    ///   want to read its log or feed it input — so it is *reported* (pids
    ///   in the notice, log path in the tool result) and left running.
    ///   `:kill` remains the manual escape.
    ///
    /// The tool's (stopped) result, with the output so far and the log path,
    /// is already in the transcript either way.
    fn finish_running_commands(&mut self, turn: &ActiveTurn, stopped: bool) {
        if turn.running.is_empty() {
            return;
        }
        if !stopped {
            let pids = turn
                .running
                .iter()
                .map(|command| command.process_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            crate::trace::log(crate::i18n::ta(
                "app-turn-end-command-s-still-running-pids",
                &[
                    ("arg1", format!("{}", turn.running.len())),
                    ("pids", format!("{pids}")),
                ],
            ));
            self.notice = Some((
                crate::i18n::ta(
                    "app-turn-ended-command-s-still-running-pids",
                    &[
                        ("arg1", format!("{}", turn.running.len())),
                        ("pids", format!("{pids}")),
                    ],
                ),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let already: HashSet<String> = turn
            .cancel
            .as_ref()
            .map(|state| {
                state
                    .terminated
                    .iter()
                    .chain(state.killed.iter())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let pending: Vec<(String, String)> = turn
            .running
            .iter()
            .filter(|command| !already.contains(&command.process_id))
            .map(|command| (command.process_id.clone(), command.command.clone()))
            .collect();
        if pending.is_empty() {
            // A cancel already signalled everything: its notice (and the
            // tools' stopped results) reported it.
            return;
        }
        // The session id comes from the turn: `App::ai` is `None` at turn
        // end too, until the outcome lands.
        let session_id = turn.session_id.clone();
        let Some(info) = self.sidecar_info.as_ref() else {
            let pids = pending
                .iter()
                .map(|(pid, _)| pid.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            crate::trace::log(crate::i18n::ta(
                "app-turn-end-service-unreachable-pids-left-running",
                &[("pids", format!("{pids}"))],
            ));
            self.notice = Some((
                crate::i18n::ta(
                    "app-turn-ended-pids-left-running-the-terminal",
                    &[("pids", format!("{pids}"))],
                ),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let client = OpenTerminalClient::new(
            format!("http://127.0.0.1:{}", info.port),
            info.api_key.clone(),
        );
        let mut stopped = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for (pid, _) in &pending {
            match client.kill_process(&session_id, pid, false) {
                Ok(_) => {
                    stopped += 1;
                    crate::trace::log(crate::i18n::ta(
                        "app-turn-end-sigterm-sent-to-pid",
                        &[("pid", format!("{pid}"))],
                    ));
                }
                Err(err) => {
                    crate::trace::log(crate::i18n::ta(
                        "app-turn-end-kill-failed-for-pid-err",
                        &[("pid", format!("{pid}")), ("err", format!("{err}"))],
                    ));
                    failed.push(format!("{pid}: {err}"));
                }
            }
        }
        let first = &pending[0].1;
        if failed.is_empty() {
            self.notice = Some((
                crate::i18n::ta(
                    "app-turn-ended-stopped-stopped-command-s-started",
                    &[
                        ("stopped", format!("{stopped}")),
                        ("first", format!("{first}")),
                    ],
                ),
                Instant::now(),
            ));
        } else {
            self.notice = Some((
                crate::i18n::ta(
                    "app-turn-ended-killing-first-failed",
                    &[
                        ("first", format!("{first}")),
                        ("arg1", format!("{}", failed.join("; "))),
                    ],
                ),
                Instant::now(),
            ));
        }
        self.dirty = true;
    }

    /// Submit an AI-mode line to the AI (DC-021): echo it into the grid (the
    /// shell never receives it) so the prompt row reads like the shell had
    /// echoed the input, then start the turn. The committed transcript lands
    /// directly below it, and the fresh prompt reappears under that.
    fn submit_ai_line(&mut self, line: String) {
        // BR-016: an AI-mode line joins the ↑/↓ recall like any other.
        self.record_recall(&line);
        // Task 046: a built-in `:`-command runs in AI mode too. Without this
        // the line went to the model as chat — which is how `:compress`
        // produced "a summary of the conversation" and evicted nothing.
        // Task 112: the dispatch itself is `apply_builtin`, shared with the
        // human lane, so the two paths cannot drift.
        if let Some(builtin) = builtins::parse_line(&line) {
            self.state.feed(format!("{line}\r\n").as_bytes());
            self.apply_builtin(builtin);
            return;
        }
        // `exit`/`quit`/`logout` typed in AI mode (task 084): here the words
        // mean what they mean in a shell, and sending them to the model as
        // chat (the old behaviour) answered nothing. The line is echoed like a
        // built-in — the grid keeps the user's own words — and Basher asks
        // before it tears anything down.
        if is_exit_word(&line) {
            self.state.feed(format!("{line}\r\n").as_bytes());
            self.confirm_exit(None);
            return;
        }
        // DC-060: the turn's transcript carries the prompt as its first line,
        // so the grid must not echo it too — that printed the user's words
        // twice (`{line}` and then `> {line}`) in AI mode. The shell-
        // interception path never echoes, and `commit_transcript` writes the
        // transcript over the prompt row either way.
        self.start_turn(line);
    }

    /// Record a shell line for the AI-mode context injection (DC-021),
    /// capped at [`SHELL_LOG_MAX`] (the oldest is dropped).
    fn push_shell_log(&mut self, line: String) {
        push_shell_log_entry(&mut self.shell_log, line);
    }

    /// Drop the last recorded shell line when it becomes the AI turn's input
    /// (an accepted 404 choice): it must not be injected as "shell work".
    fn unlog_shell_line(&mut self, line: &str) {
        if self.shell_log.last().is_some_and(|last| last == line) {
            self.shell_log.pop();
        }
    }

    /// The grid cursor's viewport row and that row's text (left to right),
    /// used to capture the shell's prompt while AI mode is on.
    fn grid_cursor_row(&mut self) -> (usize, String) {
        let term = self.state.term();
        let offset = term.grid().display_offset();
        let cursor_point = term.renderable_content().cursor.point;
        let row = alacritty_terminal::term::point_to_viewport(offset, cursor_point)
            .map(|viewport| viewport.line)
            .unwrap_or(0);
        let mut text = String::new();
        for indexed in term.renderable_content().display_iter {
            // Skip wide-char spacer cells: a wide glyph occupies two cells,
            // and counting the spacer would shift every following column.
            if indexed.cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if let Some(viewport) =
                alacritty_terminal::term::point_to_viewport(offset, indexed.point)
            {
                if viewport.line == row {
                    text.push(indexed.cell.c);
                }
            }
        }
        (row, text)
    }

    /// Recover the line the shell is about to run from the terminal grid
    /// (task 107, DC-092).
    ///
    /// Called **only** at a `Stale` Enter — never per keystroke — when the
    /// mirror's own copy of the line can no longer be trusted (a Tab
    /// completion, an `Up` history recall, a yank rewrote readline behind the
    /// mirror's back). The grid is the ground truth: the shell echoed the line
    /// there, so it is read back and reconciled with the mirror's best-known
    /// text. The caller routes the result; when the read fails it asks instead
    /// of forwarding.
    fn recover_prompt_line(&mut self) -> RecoveredLine {
        recover_line_from_grid(&mut self.state, &self.ai_prompt)
    }

    /// The AI-mode editor row (DC-021), composed before the draw: Basher
    /// paints the prompt row itself — the dim-red `(AI active)` prefix, the
    /// captured shell prompt, and the editor buffer with the cursor.
    /// `None` when AI mode is off or a turn / choice owns the view.
    ///
    /// Also (re)captures the shell's prompt text from the grid's cursor row:
    /// the shell receives no input in AI mode, so that row is always the
    /// clean prompt (transient partial frames self-correct on the next
    /// draw).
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
            // The row is not painted: stop forcing settle frames (the last
            // settled prompt is kept for when the row returns).
            self.prompt_capture.pause();
            return None;
        }
        let (row, text) = self.grid_cursor_row();
        // Normalize the capture: escape bytes cannot survive the grid (this
        // keeps the mirror clean no matter the source) and the cells after
        // the prompt are spaces. Non-ASCII prompt text is preserved.
        let clean = strip_ansi_text(&text);
        let column = self.state.term().renderable_content().cursor.point.column.0;
        let frozen = self
            .ai_prompt_frozen_until
            .is_some_and(|until| Instant::now() < until);
        // Stability rule (defect: the capture raced the shell's post-commit
        // prompt redraw and grabbed a partially erased row): only promote a
        // capture that ends at the grid cursor and was seen identically on
        // two consecutive draws. The extra frames are requested by the draw
        // loop while `settling()` is true.
        self.prompt_capture
            .observe(clean.trim_end(), column, frozen);
        self.ai_prompt = self.prompt_capture.settled.clone();
        // The editor starts on the shell cursor's row; the wrap is bounded
        // by the terminal bottom (the rows below the start row).
        let width = term_area.width as usize;
        let needed = ai_editor_rows(
            &self.ai_prompt,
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
            &self.ai_prompt,
            self.editor.buffer(),
            self.editor.cursor(),
            width,
            max_rows,
        );
        Some(AiRow { row, lines, cursor })
    }
}

/// The prompt-capture stability gate for the AI-mode editor row.
///
/// The shell prompt is captured from the grid's cursor row on every draw.
/// Around a turn commit the shell redraws its prompt, and on a slow link a
/// draw can land mid-redraw: the captured row then carries an erased cell
/// (`khas hayar@host:~ $`). Two rules keep that out of [`App::ai_prompt`]:
/// a capture is plausible only when the grid cursor sits at the trimmed
/// row's end (a partially redrawn row has old text beyond the cursor), and
/// only an identical capture at the same cursor column on two consecutive
/// draws is promoted. The caller also freezes the capture for a short window
/// right after a commit, when the redraw is known to be in flight.
#[derive(Debug, Default)]
struct PromptCapture {
    /// The trusted prompt text.
    settled: String,
    /// The last observed capture `(text, cursor column)`, awaiting a second
    /// identical observation.
    candidate: Option<(String, usize)>,
    /// When the current candidate was first observed (the settle deadline
    /// clock); `None` while settled or paused.
    since: Option<Instant>,
}

impl PromptCapture {
    /// Observe one draw's capture; returns `true` while another draw is
    /// needed to settle (the caller keeps redrawing).
    ///
    /// `text` is the trimmed prompt row, `column` the grid cursor's column.
    /// A frozen observation (the post-commit redraw window) and an empty
    /// capture never change the settled prompt.
    fn observe(&mut self, text: &str, column: usize, frozen: bool) -> bool {
        if frozen {
            self.pause();
            return false;
        }
        if text.is_empty() {
            return self.settling();
        }
        let capture = (text.to_owned(), column);
        let plausible = prompt_capture_plausible(text, column);
        let repeated = self.candidate.as_ref() == Some(&capture);
        let expired = self
            .since
            .is_some_and(|since| since.elapsed() >= PROMPT_SETTLE_LIMIT);
        if (repeated && plausible) || expired {
            self.settled = text.to_owned();
            self.candidate = Some(capture);
            self.since = None;
            return false;
        }
        if !repeated {
            self.since = Some(Instant::now());
        }
        self.candidate = Some(capture);
        true
    }

    /// Whether a candidate is waiting for its confirming draw.
    fn settling(&self) -> bool {
        self.since.is_some()
    }

    /// Drop an unconfirmed candidate (the row is not being painted, or the
    /// capture is frozen). The last settled prompt is kept.
    fn pause(&mut self) {
        self.candidate = None;
        self.since = None;
    }
}

/// Whether a captured prompt row lines up with the grid cursor: the cursor
/// sits at or after the prompt's **display** end.
///
/// Display width (not char count) is the comparison that matters: a wide glyph
/// is two cells, so a char count would report a prompt as ending left of the
/// cursor. And a prompt may end in any number of trailing spaces, which
/// `trim_end` removed from `text` but which still sit before the cursor — so
/// the test is `column >= width`, not an exact match. A partial redraw with
/// old text *beyond* the cursor still fails (the cursor is left of the trimmed
/// end), which is the case this guard exists for.
fn prompt_capture_plausible(text: &str, column: usize) -> bool {
    let width: usize = text.chars().map(crate::input::editor::char_width).sum();
    column >= width
}

/// The composed AI-mode editor (DC-021, task 011): the screen row the
/// editor starts on, one styled row per visual line (the buffer word-wrapped
/// across as many rows as fit), and the caret's (row offset, column) within
/// the layout.
struct AiRow {
    row: usize,
    lines: Vec<Vec<Span<'static>>>,
    /// The caret's row within `lines` and its column (0-based screen
    /// column within that row).
    cursor: (usize, usize),
}

/// The number of extra screen rows a composed editor occupies beyond its
/// first row (0 for a single-row editor). The overlay's anchor shifts down
/// by this much so a multi-row editor never underlaps the transcript.
impl AiRow {
    fn extra_rows(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }
}

/// A line read back off the terminal grid at a stale Enter (task 107,
/// DC-092).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecoveredLine {
    /// The recovered line: the grid rows from the prompt anchor to the cursor,
    /// prompt prefix stripped, wrapped rows joined. Empty when nothing could
    /// be recovered.
    text: String,
    /// Whether a prompt anchor was found at all.
    anchor_found: bool,
    /// Whether the anchor came from the settled `ai_prompt` text (`true`) or
    /// from the shell-prompt-character fallback (`false`).
    settled_anchor: bool,
}

/// Read the line the shell is about to run off the terminal grid (task 107,
/// DC-092).
///
/// The grid is the ground truth at a `Stale` Enter: the shell echoed the typed
/// line there, so the rows from the prompt anchor down to the cursor — joined
/// in wrap order, prompt prefix stripped, taken up to the cursor — are the
/// line bash is about to execute. The anchor is the settled `ai_prompt` when
/// it is known (the AI-mode capture, `settled_prompt`), otherwise the nearest
/// row at or above the cursor that carries a shell-prompt marker (`$`, `%`,
/// `>`, `#`).
///
/// Nothing here is authoritative when the anchor cannot be found: the caller
/// must ask rather than forward (`anchor_found == false`, or an empty `text`).
fn recover_line_from_grid(state: &mut TerminalState, settled_prompt: &str) -> RecoveredLine {
    let term = state.term();
    let offset = term.grid().display_offset();
    // `input_needs_wrap` is readline's wrap-pending bit: with it set the
    // cursor sits *on* the last printed cell of the row (the next char wraps),
    // so that cell is part of the line.
    let wrap_pending = term.grid().cursor.input_needs_wrap;
    let content = term.renderable_content();
    let cursor_point = content.cursor.point;
    let cursor_row = alacritty_terminal::term::point_to_viewport(offset, cursor_point)
        .map(|viewport| viewport.line)
        .unwrap_or(0);
    let cursor_col = cursor_point.column.0;
    // Build every viewport row as `(cell column, char)` pairs, skipping
    // wide-char spacer cells (a spacer would shift the column mapping).
    let mut rows: Vec<Vec<(usize, char)>> = Vec::new();
    for indexed in content.display_iter {
        if indexed.cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        if let Some(viewport) = alacritty_terminal::term::point_to_viewport(offset, indexed.point) {
            while rows.len() <= viewport.line {
                rows.push(Vec::new());
            }
            rows[viewport.line].push((indexed.point.column.0, indexed.cell.c));
        }
    }
    if rows.is_empty() {
        return RecoveredLine {
            text: String::new(),
            anchor_found: false,
            settled_anchor: false,
        };
    }
    let cursor_row = cursor_row.min(rows.len() - 1);
    let row_text = |row: &[(usize, char)]| -> String { row.iter().map(|(_, c)| *c).collect() };
    // Primary anchor: the settled prompt text, at the start of some row.
    let settled = settled_prompt.trim_end();
    let mut anchor: Option<(usize, usize, bool)> = None;
    if !settled.is_empty() {
        for r in (0..=cursor_row).rev() {
            let row = row_text(&rows[r]);
            let trimmed = row.trim_start();
            let indent = row.chars().count() - trimmed.chars().count();
            if trimmed.starts_with(settled) {
                anchor = Some((r, indent + settled.chars().count(), true));
                break;
            }
        }
    }
    // Fallback anchor: the nearest row at or above the cursor with a shell
    // prompt marker.
    if anchor.is_none() {
        for r in (0..=cursor_row).rev() {
            if let Some(prefix) = prompt_prefix_len(&row_text(&rows[r])) {
                anchor = Some((r, prefix, false));
                break;
            }
        }
    }
    let Some((anchor_row, prefix_chars, settled_anchor)) = anchor else {
        return RecoveredLine {
            text: String::new(),
            anchor_found: false,
            settled_anchor: false,
        };
    };
    // Join the rows from the anchor to the cursor, stopping at the cursor's
    // own cell on the last row.
    let mut joined: Vec<char> = Vec::new();
    for r in anchor_row..=cursor_row {
        for (col, c) in &rows[r] {
            if r == cursor_row && (*col > cursor_col || (*col == cursor_col && !wrap_pending)) {
                break;
            }
            joined.push(*c);
        }
    }
    let text: String = joined.into_iter().skip(prefix_chars).collect();
    RecoveredLine {
        text: text.trim().to_owned(),
        anchor_found: true,
        settled_anchor,
    }
}

/// The char index just past the shell prompt's marker in `row`, when `row`
/// carries a prompt (task 107): the first `$`, `%`, `>` or `#` that ends the
/// trimmed row or is followed by a space. `None` when there is no such marker
/// (the row is not a prompt row).
fn prompt_prefix_len(row: &str) -> Option<usize> {
    let chars: Vec<char> = row.chars().collect();
    let trimmed_len = row.trim_end().chars().count();
    for (i, c) in chars.iter().enumerate() {
        if !matches!(c, '$' | '%' | '>' | '#') {
            continue;
        }
        let at_end = i + 1 == trimmed_len;
        let followed_by_space = chars.get(i + 1).is_some_and(|next| *next == ' ');
        if at_end || followed_by_space {
            return Some(i + 1);
        }
    }
    None
}

/// Replay the splash's type-ahead into the shell (task 107, DC-092).
///
/// Every collected key event and paste is fed to the line mirror so it is in
/// sync with what the shell's readline now holds, and its bytes are returned to
/// be written to the PTY — **except a submitting Enter** (an Enter on a
/// non-empty mirrored line), which is withheld: the line then stays live at the
/// prompt and the user's next Enter reaches the normal routing path. Nothing a
/// user types during the splash is ever executed unrouted.
fn replay_splash_input(
    watcher: &mut builtins::LineWatcher,
    input: &[splash::SplashInput],
) -> Vec<u8> {
    let mut bytes = Vec::new();
    for item in input {
        match item {
            splash::SplashInput::Key(key) => {
                if key.kind == KeyEventKind::Press
                    && key.code == KeyCode::Enter
                    && !watcher.line().trim().is_empty()
                {
                    // Withheld: the line stays live at the prompt.
                    continue;
                }
                let _ = watcher.observe(key);
                if let InputAction::Raw(raw) = input::from_key(*key) {
                    bytes.extend_from_slice(&raw);
                }
            }
            splash::SplashInput::Paste(text) => {
                watcher.observe_paste(text);
                if let InputAction::Raw(raw) = input::from_paste(text) {
                    bytes.extend_from_slice(&raw);
                }
            }
        }
    }
    bytes
}

/// Push a line onto the shell log, keeping at most [`SHELL_LOG_MAX`]
/// entries (the oldest is dropped).
fn push_shell_log_entry(log: &mut Vec<String>, line: String) {
    log.push(line);
    if log.len() > SHELL_LOG_MAX {
        log.remove(0);
    }
}

/// The dim-red style shared by the AI-mode prefix (editor row) and the HUD
/// badge.
fn ai_prefix_style() -> Style {
    Style::default()
        .fg(theme::ansi(1))
        .add_modifier(Modifier::DIM)
}

/// The reverse-video style of the AI-mode cursor cell.
fn ai_cursor_style() -> Style {
    Style::default().add_modifier(Modifier::REVERSED)
}

/// The dim `(AI active)` marker that opens the editor's first row.
fn ai_prefix() -> String {
    crate::i18n::t("app-ai-active")
}

/// The editor's wrap geometry for a prompt at `width` (DC-021): the prompt as
/// the first row paints it (ANSI stripped, trailing spaces trimmed, one space
/// after it) and the buffer's capacity on the first row and on every
/// continuation row.
struct AiEditorLayout {
    prompt_show: String,
    first_width: usize,
    cont_width: usize,
}

/// The geometry [`compose_ai_rows`] wraps into, or `None` when the width
/// cannot fit the prefix itself (the composer degrades to a single cursor
/// cell: the user must always see where they are typing).
///
/// One function for the composer and [`ai_editor_rows`], so the row count the
/// grid makes room for is computed with the very widths the editor paints.
#[must_use]
fn ai_editor_layout(prompt: &str, width: usize) -> Option<AiEditorLayout> {
    let prefix_len = ai_prefix().chars().count();
    // Normalize the mirrored prompt: uniform style, no escape bytes, no
    // trailing spaces.
    let cleaned = strip_ansi_text(prompt);
    let prompt = cleaned.trim_end();
    let prompt_len = prompt.chars().count();
    let prompt_show = if prompt_len == 0 {
        // No prompt captured yet: the prefix's own trailing space is the
        // only one.
        String::new()
    } else if prefix_len + prompt_len + 1 > width {
        // A prompt wider than the row degrades to `…` (the buffer wraps
        // below, so only the prompt itself is squeezed).
        "…".to_owned()
    } else {
        format!("{prompt} ")
    };
    if width <= prefix_len + 1 {
        return None;
    }
    // The buffer's per-row capacity: the first row loses the prefix and the
    // prompt, the continuation rows only the prefix (alignment column).
    let first_width = width
        .saturating_sub(prefix_len)
        .saturating_sub(prompt_show.chars().count())
        .max(1);
    let cont_width = width.saturating_sub(prefix_len).max(1);
    Some(AiEditorLayout {
        prompt_show,
        first_width,
        cont_width,
    })
}

/// The rows the AI editor's buffer occupies in the **full** wrap (DC-099):
/// how many rows the grid must provide below the shell prompt row before the
/// composer's window would start hiding the first lines.
#[must_use]
fn ai_editor_rows(prompt: &str, buffer: &str, cursor: usize, width: usize) -> usize {
    let Some(layout) = ai_editor_layout(prompt, width) else {
        return 1;
    };
    // `usize::MAX` = no window: only the row count is wanted here.
    crate::input::editor::wrap_buffer(
        buffer,
        cursor,
        layout.first_width,
        layout.cont_width,
        usize::MAX,
    )
    .total_rows
    .max(1)
}

/// How many rows to scroll the grid up so an editor needing `needed` rows fits
/// below the shell cursor at `row` in a grid `height` rows tall (DC-099).
///
/// Zero when the rows already fit. The scroll is capped at `row - 1` so the
/// prompt keeps one row of context above it — the same bound as the streaming
/// transcript (task 043).
#[must_use]
fn editor_scroll_deficit(needed: usize, row: usize, height: u16) -> usize {
    let available = usize::from(height).saturating_sub(row).max(1);
    needed.saturating_sub(available).min(row.saturating_sub(1))
}

/// Compose the AI-mode editor (DC-021, task 011): the dim-red `(AI active)`
/// prefix and the captured shell prompt on the first row, and the editor
/// buffer word-wrapped across as many rows as fit (`max_rows`, bounded by
/// the terminal bottom). The cursor cell is in reverse video; a trailing
/// caret (cursor at the buffer's end) adds a reverse space after the last
/// char.
///
/// The first row starts with the prefix + prompt + one space; the wrapped
/// continuation rows are aligned under the editor's start column (the prefix
/// width — never column 0).
///
/// The prompt is normalized before display: ANSI/SGR/OSC escape bytes are
/// stripped (the rows render in one uniform default foreground — never the
/// PS1's own styling) and trailing spaces are trimmed, with exactly one
/// space re-added between the prompt and the input.
///
/// Degenerate widths: when the prefix itself does not fit, the editor degrades
/// to a single row carrying only the cursor cell (the user must always see
/// where they are typing).
#[must_use]
fn compose_ai_rows(
    prompt: &str,
    buffer: &str,
    cursor: usize,
    width: usize,
    max_rows: usize,
) -> (Vec<Vec<Span<'static>>>, (usize, usize)) {
    let buf: Vec<char> = buffer.chars().collect();
    let cursor = cursor.min(buf.len());
    // The trailing cursor cell (a reverse space) exists only when the
    // cursor is at the end of the buffer.
    let trailing = cursor == buf.len();

    // Degenerate widths: never lose the cursor cell.
    let Some(layout) = ai_editor_layout(prompt, width) else {
        return (vec![vec![Span::styled(" ", ai_cursor_style())]], (0, 0));
    };
    let AiEditorLayout {
        prompt_show,
        first_width,
        cont_width,
    } = layout;
    let prompt_show_len = prompt_show.chars().count();
    let prefix_len = ai_prefix().chars().count();

    let wrapped =
        crate::input::editor::wrap_buffer(buffer, cursor, first_width, cont_width, max_rows.max(1));

    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    for (i, &(start, end)) in wrapped.rows.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = if i == 0 && wrapped.window_start == 0 {
            let mut s = Vec::new();
            s.push(Span::styled(ai_prefix(), ai_prefix_style()));
            if !prompt_show.is_empty() {
                s.push(Span::raw(prompt_show.clone()));
            }
            s
        } else {
            // Continuation rows align under the editor's start column.
            vec![Span::raw(" ".repeat(prefix_len))]
        };
        for (j, ch) in buf[start..end].iter().enumerate() {
            let is_caret = !trailing && i == wrapped.cursor_row && j == cursor - start;
            let style = if is_caret {
                ai_cursor_style()
            } else {
                Style::default()
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        if trailing && i == wrapped.cursor_row {
            spans.push(Span::styled(" ", ai_cursor_style()));
        }
        lines.push(spans);
    }
    // An empty buffer is one (prefix + prompt) row with the trailing caret.
    if lines.is_empty() {
        let mut spans = vec![Span::styled(ai_prefix(), ai_prefix_style())];
        if !prompt_show.is_empty() {
            spans.push(Span::raw(prompt_show));
        }
        spans.push(Span::styled(" ", ai_cursor_style()));
        lines.push(spans);
    }

    // The caret's screen column: the buffer content starts after the prefix
    // (and, on the true first row, after the prompt).
    let first_content_row = wrapped.window_start == 0 && wrapped.cursor_row == 0;
    let base = if first_content_row {
        prefix_len + prompt_show_len
    } else {
        prefix_len
    };
    let cursor_col = base + wrapped.cursor_col;

    (lines, (wrapped.cursor_row, cursor_col))
}

/// Paint the AI-mode editor over the grid's cursor row and the rows below it
/// (DC-021, task 011: a word-wrapped multi-row editor), clearing the rest of
/// each painted row (leftover shell text).
fn paint_ai_row(f: &mut ratatui::Frame, row: &AiRow, term_area: Rect) {
    paint_ai_row_buf(f.buffer_mut(), row, term_area);
}

/// The buffer-level core of [`paint_ai_row`] (separated so the out-of-range
/// clamp is unit-testable without a live terminal, task 010). Rows past the
/// area's bottom are simply not painted (a grid/state desync must never
/// panic the main thread).
fn paint_ai_row_buf(buf: &mut Buffer, row: &AiRow, term_area: Rect) {
    for (i, spans) in row.lines.iter().enumerate() {
        let y = term_area.y + row.row as u16 + i as u16;
        if y >= term_area.y + term_area.height {
            break;
        }
        let mut x = 0u16;
        for span in spans {
            for ch in span.content.chars() {
                if x >= term_area.width {
                    break;
                }
                buf[(term_area.x + x, y)].set_char(ch).set_style(span.style);
                x += 1;
            }
        }
        while x < term_area.width {
            buf[(term_area.x + x, y)]
                .set_char(' ')
                .set_style(Style::default().bg(theme::bg()));
            x += 1;
        }
    }
}

/// The ghost-text suggestion to paint (task 018): the dim text starts at the
/// shell cursor's cell, or — while a translation is in flight — a single
/// spinner glyph sits at the row's end.
struct GhostView {
    /// The cursor's viewport row (the shell prompt row).
    row: usize,
    /// The cursor's viewport column (the text starts after it).
    col: usize,
    /// The dim suggestion text (empty while a spinner is shown).
    text: String,
    /// The in-flight spinner glyph (row end); `None` when a suggestion text
    /// is shown.
    spinner: Option<String>,
}

/// Paint the ghost-text suggestion (task 018): the dim text starts at the
/// shell cursor's cell and is clipped at the row's edge (no wrap); while a
/// suggestion is in flight a single spinner glyph sits at the row's end.
/// Display-only — the PTY never receives ghost bytes.
fn paint_ghost_buf(buf: &mut Buffer, view: &GhostView, term_area: Rect) {
    let y = term_area.y + view.row as u16;
    if y >= term_area.y + term_area.height {
        return;
    }
    let style = Style::default()
        .fg(theme::ansi(8))
        .add_modifier(Modifier::DIM);
    if let Some(glyph) = &view.spinner {
        let x = term_area.x + term_area.width.saturating_sub(1);
        buf[(x, y)]
            .set_char(glyph.chars().next().unwrap_or(' '))
            .set_style(style);
        return;
    }
    for (x, ch) in (view.col as u16..).zip(view.text.chars()) {
        if x >= term_area.width {
            break;
        }
        buf[(term_area.x + x, y)].set_char(ch).set_style(style);
    }
}

/// The style of the panel's user prompt line (`> …`): the topbar accent in
/// bold, so the conversation's turns are easy to scan.
fn panel_prompt_style() -> Style {
    Style::default()
        .fg(theme::ansi(6))
        .add_modifier(Modifier::BOLD)
}

/// Append one finished panel turn to the transcript (task 058): the user's
/// prompt, the head (reasoning marker, tool steps, notices), the answer as
/// Markdown (the inline path's renderer), the error line, and a blank spacer.
/// A text selection inside a Basher-drawn transcript (task 090, DC-077).
///
/// Coordinates are *body* lines and a character column within them — the lines
/// a composer produced, not screen cells — so the selection survives the
/// panel's scrolling and its streaming window, and the copied text is exactly
/// what those lines contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineSelection {
    /// Where the drag started.
    anchor: (usize, usize),
    /// Where the pointer is now.
    head: (usize, usize),
}

impl LineSelection {
    /// A fresh one-cell selection.
    fn new(line: usize, column: usize) -> Self {
        Self {
            anchor: (line, column),
            head: (line, column),
        }
    }

    /// Move the moving end of the drag.
    fn drag_to(&mut self, line: usize, column: usize) {
        self.head = (line, column);
    }

    /// The selection in reading order, both ends inclusive.
    fn range(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The selected characters of `line` as `[from, to)`, or `None` when the
    /// line is not part of the selection. `len` is the line's character count.
    fn columns_on(&self, line: usize, len: usize) -> Option<(usize, usize)> {
        let (start, end) = self.range();
        if line < start.0 || line > end.0 {
            return None;
        }
        let from = if line == start.0 { start.1 } else { 0 };
        let to = if line == end.0 {
            end.1.saturating_add(1)
        } else {
            len
        };
        let from = from.min(len);
        let to = to.min(len);
        (from < to).then_some((from, to))
    }
}

/// Every character of a transcript line (its spans, in order).
fn line_chars<'a>(line: &'a Line<'a>) -> impl Iterator<Item = char> + 'a {
    line.spans.iter().flat_map(|span| span.content.chars())
}

/// The character range a display-cell range `[from, to)` covers (defect I,
/// DC-091): a character is covered when its cells overlap the range, so a drag
/// over a wide character selects the whole character and a click inside one
/// selects it rather than nothing.
#[must_use]
fn cell_range_to_chars(line: &Line<'_>, from: usize, to: usize) -> (usize, usize) {
    let mut acc = 0usize;
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    for (index, ch) in line_chars(line).enumerate() {
        let start = acc;
        let end = acc + cell_width(ch);
        acc = end;
        if end <= from || start >= to {
            continue;
        }
        if first.is_none() {
            first = Some(index);
        }
        last = index + 1;
    }
    match first {
        Some(f) => (f, last),
        None => (0, 0),
    }
}

/// The text a line selection covers (task 090, DC-077), or `None` when it is
/// empty (or only whitespace). Trailing blanks are trimmed — they are the
/// renderer's padding, not something the user selected. The selection's
/// columns are display cells (defect I, DC-091), so a drag over CJK/emoji
/// maps to the right characters.
#[must_use]
fn line_selection_text(lines: &[Line<'_>], selection: LineSelection) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some((from, to)) = selection.columns_on(index, line_display_width(line)) else {
            continue;
        };
        let (from_char, to_char) = cell_range_to_chars(line, from, to);
        let piece: String = line_chars(line)
            .skip(from_char)
            .take(to_char.saturating_sub(from_char))
            .collect();
        parts.push(piece.trim_end().to_owned());
    }
    let text = parts.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// `line` with the display-cell range `[from, to)` in reverse video (task
/// 090): the range is mapped to characters (defect I) and the spans are split
/// at those boundaries, so the highlight covers exactly the selected
/// characters whatever spans the renderer produced.
#[must_use]
fn selected_line(line: &Line<'static>, from: usize, to: usize) -> Line<'static> {
    let (from, to) = cell_range_to_chars(line, from, to);
    if from >= to {
        return line.clone();
    }
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 2);
    let mut index = 0usize;
    for span in &line.spans {
        let content: &str = span.content.as_ref();
        let chars = content.chars().count();
        let span_start = index;
        let span_end = index + chars;
        index = span_end;
        if span_end <= from || span_start >= to {
            spans.push(span.clone());
            continue;
        }
        let local = |column: usize| column.saturating_sub(span_start).min(chars);
        let (local_from, local_to) = (local(from), local(to));
        let slice = |a: usize, b: usize| -> String {
            content.chars().skip(a).take(b.saturating_sub(a)).collect()
        };
        if local_from > 0 {
            spans.push(Span::styled(slice(0, local_from), span.style));
        }
        spans.push(Span::styled(
            slice(local_from, local_to),
            span.style.add_modifier(Modifier::REVERSED),
        ));
        if local_to < chars {
            spans.push(Span::styled(slice(local_to, chars), span.style));
        }
    }
    let mut selected = Line::from(spans);
    selected.style = line.style;
    selected
}

/// The visible window of the panel's body (task 090): `(start, count)` into the
/// body lines for a viewport of `body_height` rows and a scroll offset
/// (`scroll`, 0 = the newest lines). One function so the composer, the mouse
/// and the selection agree on which body line a screen row holds.
///
/// `base` is the body length when the offset was anchored (`None` = follow the
/// newest lines): while the user is scrolled back the window counts from that
/// stable bottom, so output arriving below never drags the viewport (defect G).
#[must_use]
fn panel_body_window(
    lines_len: usize,
    body_height: usize,
    scroll: usize,
    base: Option<usize>,
) -> (usize, usize) {
    if body_height == 0 || lines_len == 0 {
        return (lines_len, 0);
    }
    let max_start = lines_len.saturating_sub(body_height);
    let count = body_height.min(lines_len);
    let Some(base) = base else {
        return (max_start, count);
    };
    if scroll == 0 {
        return (max_start, count);
    }
    let anchor = base.saturating_sub(body_height).saturating_sub(scroll);
    (anchor.min(max_start), count)
}

/// The body `(line, column)` a pointer position inside the panel points at
/// (task 090), or `None` when it is outside the body rows. The frame's
/// border and the header row keep the body clear of the panel's top edge:
/// one column in from the left, two rows down from the top.
#[must_use]
fn panel_body_point(
    area: Rect,
    mouse: &MouseEvent,
    window: (usize, usize),
) -> Option<(usize, usize)> {
    let (start, count) = window;
    let body_x = area.x.saturating_add(1);
    let body_y = area.y.saturating_add(2);
    if mouse.row < body_y || mouse.column < body_x {
        return None;
    }
    let row = usize::from(mouse.row - body_y);
    if row >= count {
        return None;
    }
    Some((start + row, usize::from(mouse.column - body_x)))
}

/// One committed panel turn (task 058, DC-045): the shared head composer, the
/// answer, and the error/stopped tail — all fitted to `width`.
fn push_panel_turn(lines: &mut Vec<Line<'static>>, turn: &PanelTurn, width: usize) {
    // A committed panel turn: no spinner frame (the turn is over).
    let head = TurnHead::static_head(&turn.input, turn.reasoning, &turn.activity, &turn.notes);
    lines.extend(compose_turn_head(width, &head).0);
    if turn.truncated {
        // The 4 000-character cap dropped the head of this answer: say so
        // instead of letting the tail read as the whole answer (defect F).
        lines.extend(truncated_line(width));
    }
    push_panel_answer(lines, &turn.answer, width);
    if let Some(tail) = tail_line(turn.error.as_deref()) {
        lines.extend(wrap_head_line(head_line_to_line(&tail), HEAD_INDENT, width));
    } else if turn.stopped {
        // Task 086 (DC-073): a stopped panel turn says so, like the inline one.
        lines.extend(wrap_head_line(
            Line::styled(
                crate::i18n::t("app-stopped-2").to_owned(),
                style_for(TKind::Notice),
            ),
            HEAD_INDENT,
            width,
        ));
    }
    lines.push(Line::default());
}

/// The visible truncation marker line (defect F), dim like a notice.
#[must_use]
fn truncated_line(width: usize) -> Vec<Line<'static>> {
    wrap_head_line(
        Line::styled(truncated_marker(), auto_tag_style()),
        HEAD_INDENT,
        width,
    )
}

/// The render-relevant slice of a *live* turn, fed to
/// [`push_live_panel_turn`] — a plain struct so the live-turn layout (the
/// compaction note's placement above all, defect B) is unit-testable without
/// an `App` (which needs a terminal and a PTY).
struct LivePanelTurn<'a> {
    head: TurnHead<'a>,
    /// The streamed answer's bounded window, with the block context its cut
    /// removed (task 125) — the panel and the inline overlay share it, so the
    /// panel cannot keep the defect.
    answer: crate::ai::markdown::OverlayWindow,
    /// Whether that bound clipped the answer (defect F).
    answer_truncated: bool,
    error: Option<&'a str>,
    stopped: bool,
    /// The compaction that ran before this turn started.
    compaction: Option<&'a CompactionNote>,
    /// The pending approval command, when a gate is up.
    approval: Option<&'a str>,
    describe: &'a DescribeState,
    /// Whether that gate is deferred (task 108, DC-093): a program or a
    /// full-screen app owns the tty, so the prompt is queued and must not
    /// advertise its answer keys.
    deferred: bool,
}

impl<'a> LivePanelTurn<'a> {
    /// The panel's view of a running turn: the answer is cut to its last 80
    /// lines (`PANEL_TURN_MAX_CHARS`-style cost bound) and the reasoning to
    /// the last 60 raw lines, exactly as the pre-composer code did. The cut
    /// carries the block/inline context it removed (task 125).
    fn from_active(
        turn: &'a ActiveTurn,
        deferred: bool,
        lane: &'a str,
        queued: &'a [String],
    ) -> Self {
        let answer = turn.answer_context.overlay_window(&turn.answer, 80);
        let answer_truncated = answer.clipped;
        let reasoning_stream = if turn.reasoning_expanded {
            last_raw_lines(&turn.reasoning_text, 60)
        } else {
            ""
        };
        Self {
            head: TurnHead {
                prompt: &turn.prompt,
                reasoning: turn.reasoning,
                activity: &turn.activity,
                notes: &turn.notes,
                frame: Some(turn.spinner_frame),
                spinner_pending: turn_spinner_pending(turn),
                reasoning_stream,
                running: &turn.running,
                lane,
                queued,
                go: turn.go,
            },
            answer,
            answer_truncated,
            error: error_of(turn.reason.as_ref()),
            stopped: matches!(turn.reason, Some(FinishReason::Stopped)),
            compaction: turn.compaction.as_ref(),
            approval: turn
                .approval_pending
                .as_ref()
                .map(|(_, command)| command.as_str()),
            describe: &turn.describe,
            deferred,
        }
    }
}

/// The compaction note's rows at `width` (task 022): the one-line marker plus
/// the wrapped summary when expanded. A separate function so the *placement*
/// rule (defect B) is visible: the note goes at the top of its own turn's
/// body, never above all history.
#[must_use]
fn compaction_note_lines(note: &CompactionNote, width: usize) -> Vec<Line<'static>> {
    let mut out = wrap_head_line(
        Line::styled(note.line(), auto_tag_style()),
        HEAD_INDENT,
        width,
    );
    if note.expanded {
        for piece in wrapped_reasoning_lines(&note.summary, width) {
            out.push(Line::styled(piece, auto_tag_style()));
        }
    }
    out
}

/// Append a live turn's body to the panel's lines (task 058) and return the
/// row of its `> Reasoning…` marker within the *whole* body (DC-060). The
/// compaction note is inserted at the top of **this turn's** body — after the
/// committed history, before the head — matching `commit_transcript`'s
/// `body.insert(0, …)` placement rather than splicing above all history
/// (defect B). The marker arithmetic (`head_start + pos + note_count`) is
/// preserved: the note still shifts the head down by exactly `note_count`.
fn push_live_panel_turn(
    lines: &mut Vec<Line<'static>>,
    turn: &LivePanelTurn<'_>,
    width: usize,
) -> Option<usize> {
    let head_start = lines.len();
    let (head_lines, head_marker) = compose_turn_head(width, &turn.head);
    lines.extend(head_lines);
    let note_count = turn
        .compaction
        .map_or(0, |note| compaction_note_lines(note, width).len());
    if let Some(note) = turn.compaction {
        lines.splice(head_start..head_start, compaction_note_lines(note, width));
    }
    let marker = head_marker.map(|pos| head_start + pos + note_count);
    if turn.answer_truncated {
        lines.extend(truncated_line(width));
    }
    push_panel_window(lines, &turn.answer, width);
    if let Some(tail) = tail_line(turn.error) {
        lines.extend(wrap_head_line(head_line_to_line(&tail), HEAD_INDENT, width));
    } else if turn.stopped {
        lines.extend(wrap_head_line(
            Line::styled(
                crate::i18n::t("app-stopped-3").to_owned(),
                style_for(TKind::Notice),
            ),
            HEAD_INDENT,
            width,
        ));
    }
    if let Some(command) = turn.approval {
        lines.extend(compose_gate_lines(
            width,
            command,
            turn.describe,
            turn.deferred,
        ));
    }
    lines.push(Line::default());
    marker
}

/// Append an answer's Markdown, indented like the inline transcript (task
/// 011/052): the same walker, the same width agreement, so a table or a list
/// lays out identically in the panel and in the scrollback.
fn push_panel_answer(lines: &mut Vec<Line<'static>>, answer: &str, width: usize) {
    let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
    let render_width = width.saturating_sub(indent);
    // Task 125: the panel's own per-frame answer work, measured like the
    // overlay's (the panel keeps its own 80-line window).
    let answer_at = std::time::Instant::now();
    let md = crate::ai::markdown::parse_with_width(answer, render_width);
    lines.extend(crate::ai::markdown::indent_ratatui_lines(
        crate::ai::markdown::to_ratatui_lines(&md, render_width),
    ));
    crate::trace::micros("panel answer", answer_at.elapsed());
}

/// Append a *live* turn's answer window to the panel (task 125): the same
/// parse as [`push_panel_answer`], but the window carries the block context
/// its cut removed — so a fence or a table that opened above the cut keeps
/// its styling in the panel too, and the preamble's own rows are dropped.
fn push_panel_window(
    lines: &mut Vec<Line<'static>>,
    window: &crate::ai::markdown::OverlayWindow,
    width: usize,
) {
    let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
    let render_width = width.saturating_sub(indent);
    let answer_at = std::time::Instant::now();
    let md = crate::ai::markdown::parse_windowed(
        &window.text,
        render_width,
        (!window.table_maxima.is_empty()).then_some(window.table_maxima.as_slice()),
    );
    let mut answer_lines = crate::ai::markdown::to_ratatui_lines(&md, render_width);
    answer_lines.drain(..window.preamble_lines.min(answer_lines.len()));
    lines.extend(crate::ai::markdown::indent_ratatui_lines(answer_lines));
    crate::trace::micros("panel answer", answer_at.elapsed());
}

/// The panel's prompt rows (task 058, defect D): a `> ` prefix, the editor
/// buffer word-wrapped and windowed around the caret, and a reverse-video
/// caret cell. Up to `max_rows` rows (`PANEL_PROMPT_MAX_ROWS` = 3) so a long
/// prompt is readable while it is typed; the caret's row is reported so the
/// paint can place the hardware cursor. Returns the rows and the caret's
/// `(column, row)` within them.
fn panel_input_line(
    buffer: &str,
    cursor: usize,
    width: usize,
    focused: bool,
    max_rows: usize,
) -> (Vec<Line<'static>>, (u16, u16)) {
    const PROMPT: &str = "> ";
    let prefix_len = PROMPT.chars().count();
    if width <= prefix_len {
        return (
            vec![Line::from(vec![Span::styled(" ", ai_cursor_style())])],
            (0, 0),
        );
    }
    let prompt_style = if focused {
        ai_prefix_style()
    } else {
        auto_tag_style()
    };
    let buf: Vec<char> = buffer.chars().collect();
    let cursor = cursor.min(buf.len());
    let trailing = cursor == buf.len();
    let wrapped = crate::input::editor::wrap_buffer(
        buffer,
        cursor,
        width - prefix_len,
        width - prefix_len,
        max_rows,
    );
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (row_index, &(start, end)) in wrapped.rows.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        // The marker leads the first row; continuations get a hanging indent
        // so the typed text aligns under itself (defect D).
        if row_index == 0 {
            spans.push(Span::styled(PROMPT.to_owned(), prompt_style));
        } else {
            spans.push(Span::raw(" ".repeat(prefix_len)));
        }
        for (j, ch) in buf[start..end].iter().enumerate() {
            let is_caret = !trailing && row_index == wrapped.cursor_row && j == cursor - start;
            spans.push(Span::styled(
                ch.to_string(),
                if is_caret {
                    ai_cursor_style()
                } else {
                    Style::default()
                },
            ));
        }
        if trailing && row_index == wrapped.cursor_row {
            spans.push(Span::styled(" ", ai_cursor_style()));
        }
        rows.push(Line::from(spans));
    }
    if rows.is_empty() {
        // An empty buffer: one row, the marker and the caret cell.
        rows.push(Line::from(vec![
            Span::styled(PROMPT.to_owned(), prompt_style),
            Span::styled(" ", ai_cursor_style()),
        ]));
    }
    let caret_row = wrapped.cursor_row.min(rows.len().saturating_sub(1));
    let column = (prefix_len + wrapped.cursor_col) as u16;
    (rows, (column, caret_row as u16))
}

/// Paint the side panel (task 058): a Basher-owned surface in the chrome
/// background (DC-046), a header row, the transcript, and the prompt rows.
/// The panel wears the pickers' frame — a `bar_bg` fill behind an all-sides
/// border — so the app pane's content can never bleed through its gaps; the
/// header, body and prompt lay out in the block's inner rect, and while the
/// panel has focus the hardware cursor sits on its caret.
///
/// The rows are partitioned explicitly inside that rect — header (row one),
/// body, prompt (the bottom rows) — so a degenerate height can never paint a
/// body row over the prompt row or the prompt over the header (defect H):
/// the prompt takes at most `total - 1` rows and the body gets exactly what
/// is left.
fn paint_panel(f: &mut ratatui::Frame, area: Rect, view: PanelView, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let surface = Style::default().bg(theme::bar_bg()).fg(theme::fg());
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::ansi(8)).bg(theme::bar_bg()))
        .style(surface);
    let inner = block.inner(area);
    f.buffer_mut().set_style(area, surface);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let total = usize::from(inner.height);
    let prompt_rows = view.input.len().min(total.saturating_sub(1));
    let body_rows = view.body.len().min(total.saturating_sub(1 + prompt_rows));
    f.render_widget(
        Paragraph::new(view.header).style(surface),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if body_rows > 0 {
        let body: Vec<Line<'static>> = view.body.into_iter().take(body_rows).collect();
        f.render_widget(
            Paragraph::new(body).style(surface),
            Rect::new(
                inner.x,
                inner.y.saturating_add(1),
                inner.width,
                body_rows as u16,
            ),
        );
    }
    if prompt_rows > 0 {
        let input: Vec<Line<'static>> = view.input.into_iter().take(prompt_rows).collect();
        f.render_widget(
            Paragraph::new(input).style(surface),
            Rect::new(
                inner.x,
                inner
                    .y
                    .saturating_add(inner.height.saturating_sub(prompt_rows as u16)),
                inner.width,
                prompt_rows as u16,
            ),
        );
    }
    if focused {
        let x = inner
            .x
            .saturating_add(view.cursor.0)
            .min(inner.x + inner.width.saturating_sub(1));
        let y = inner
            .y
            .saturating_add(view.cursor.1)
            .min(inner.y + inner.height.saturating_sub(1));
        f.set_cursor_position(ratatui::layout::Position { x, y });
    }
}

/// The context ring's `(used, total)` for a conversation: the last assembled
/// view's token count against the conversation's context size. `None` when no
/// context size is configured (0 = unset) — the strip then renders no gauge
/// at all (the ring lives only in the strip, owner decision).
fn context_usage(session: &AiSession) -> Option<(usize, usize)> {
    let total = session.state.context_size as usize;
    (total > 0).then_some((session.state.last_view_tokens, total))
}

impl App {
    /// The context ring's `(used, total)` for the current sticky
    /// conversation. `None` when there is no conversation or no context size
    /// is configured.
    fn context_usage_of(&self) -> Option<(usize, usize)> {
        self.ai.as_ref().and_then(context_usage)
    }

    /// Start the "explain the last output" turn (task 017): the rolling
    /// capture (what the user saw — 127 lines excluded), the cwd, and the
    /// last known exit code (127, when the seam knows it) ride along in the
    /// input itself. `Ctrl+X` and `:explain` share this path.
    fn explain_last_output(&mut self) {
        if self.turn.is_some() {
            // A running turn owns the keyboard (the routing gate already
            // excludes this; the guard keeps the method safe standalone and
            // now speaks — the lane can reach `:explain` mid-turn, task 112).
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-4").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // Task 057: the rolling capture is a byte stream and cannot represent
        // a cursor-addressed full-screen app. Ctrl+X is unreachable in app
        // mode, but the command palette (the interim `Ctrl+Alt+B` menu) can
        // still select `:explain`; refuse here so no turn can attach the
        // misleading capture. Task 058 will replace this with a grid snapshot.
        if self.app_owns_screen {
            self.notice = Some((
                crate::i18n::t("app-explain-is-unavailable-while-a-full-screen").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured-3").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.capture.is_empty() {
            self.notice = Some((
                crate::i18n::t("app-nothing-to-explain-run-a-command-first").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let lines = self.capture.take_all();
        let input = format_explain_input(&lines, self.pty.cwd().as_deref(), self.last_exit);
        self.start_turn(input);
    }

    /// Start an agent turn for `input`, moving the sticky conversation into
    /// the agent thread (it is sent back through the outcome channel when
    /// the turn ends). The sidecar is ensured on the agent thread so a
    /// first-time download never freezes the UI.
    fn start_turn(&mut self, input: String) {
        self.start_turn_inner(input, None);
    }

    /// Start a turn from the side panel (task 058, DC-048): the answer's
    /// transcript belongs to the panel, so [`App::end_turn`] stores it in the
    /// panel history instead of injecting it into the app's PTY. `prompt` is
    /// the user's message as typed (what the panel displays).
    fn start_panel_turn(&mut self, input: String, prompt: String) {
        self.start_turn_inner(input, Some(prompt));
    }

    fn start_turn_inner(&mut self, input: String, panel_prompt: Option<String>) {
        if self.turn.is_some() {
            return;
        }
        // The assistant is answering this line (task 093, DC-080): the next
        // command-shaped line with a couple of spaces will ask instead of
        // running. Every turn source lands here (the router, the panel, the
        // 127 seam, an accepted ask).
        self.last_was_ai = true;
        // Task 085 (DC-072): a full-screen app owns the screen, so only the
        // side panel's own submit may start a turn here — an inline turn would
        // have nowhere to paint but the app's grid. Every other source is
        // already gated (the keyboard goes to the app, the 127 seam refuses,
        // explain refuses); this is the backstop.
        if self.app_owns_screen && panel_prompt.is_none() {
            self.notice = Some((
                crate::i18n::ta(
                    "app-a-full-screen-app-owns-the-screen",
                    &[("arg1", format!("{}", input::Chord::Panel.label()))],
                )
                .to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // A turn owns the keyboard (task 018): no suggestions while it runs.
        self.ghost.abort();
        self.ghost_input_at = None;
        self.ghost_pending_at = None;
        self.ghost_remembered = false;
        self.ghost_stale = false;
        // The shell prompt's current working directory, captured on the UI
        // thread: it feeds the context injection below and the sidecar
        // session cwd re-sync on the agent thread.
        let pty_cwd = self.pty.cwd();
        // DC-021: inject the shell lines run since the previous turn (plus
        // the current directory) into the input; an empty log leaves the
        // input byte-identical. A panel turn skips the injection (task 058):
        // its context is the app's screen, and "the shell commands you ran"
        // would be noise about the shell hidden behind the app.
        // DC-060: the prompt as the user typed it, kept for the transcript
        // (before the context injection rewrites the input), so the user's
        // own words stay visible for the whole turn and in the committed
        // scrollback.
        let prompt = panel_prompt.clone().unwrap_or_else(|| input.clone());
        let input = if panel_prompt.is_some() {
            input
        } else {
            inject_shell_context(&input, &self.shell_log, pty_cwd.as_deref())
        };
        self.shell_log.clear();
        if self.ai.is_none() {
            let now = chrono::Utc::now();
            let session_id = format!("conv-{}", now.timestamp_millis());
            // Honest tool list (task 026): the prompt describes exactly the
            // tools the agent thread will register for the turn — the
            // default registry for the current config plus `spawn_subagent`
            // (which the thread always appends).
            let registry = build_default_registry(&self.config, self.sidecar_info.as_ref());
            let mut tools = registry.list();
            tools.push((
                "spawn_subagent".to_owned(),
                crate::tools::subagent::DESCRIPTION.to_owned(),
            ));
            // The `basher` tool is registered on the agent thread (it needs
            // that thread's event sender, task 084): named here so the honest
            // tool list matches what the turn will actually have.
            tools.push((
                "basher".to_owned(),
                crate::tools::basher::DESCRIPTION.to_owned(),
            ));
            let prompt = system_prompt(&self.config, &tools);
            // The context size is captured at creation (it travels with the
            // state across turns); 0 = unset → no compression, no ring.
            let state = ConversationState::new(session_id, prompt)
                .with_context_size(self.config.llm.effective_context_size());
            // AUTO (task 109, DC-096): a fresh conversation starts from the
            // configured policy — `:new` is a session boundary, so a runtime
            // `:go` does not survive it.
            self.reset_approval_policy();
            self.ai = Some(AiSession {
                state,
                read_only: self.read_only,
                policy: ApprovalPolicy::from(self.config.agent.approval_policy),
                started_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                trust: TrustRules::new(),
                // AFK (task 025, DC-030): a fresh conversation inherits the
                // app-level flag; the episode is recorded from now (the
                // window opens when the first turn starts).
                afk: self.afk,
                afk_windows: vec![],
            });
        }
        // The ring keeps showing the conversation's last known usage while
        // the turn runs (the state itself lives on the agent thread).
        self.context_usage = self.context_usage_of();
        let Some(session) = self.ai.take() else {
            return;
        };
        // Task 111 / DC-094: the session id travels with the turn — the
        // agent thread owns `App::ai` for the whole turn, so a mid-turn
        // cancel reads the id from the turn, not from `App::ai`.
        let session_id = session.state.session_id.clone();
        if self.sidecar.is_none() {
            self.sidecar = Sidecar::new();
        }
        if self.searxng.is_none() {
            self.searxng = SearxngSidecar::new();
        }
        if self.llama.is_none() {
            self.llama = LlamaSidecar::new();
        }
        let sidecar = self.sidecar.clone();
        let searxng = self.searxng.clone();
        let llama = self.llama.clone();
        let config = self.config.clone();
        let flavor = self.gpu.flavor;
        let read_only = session.read_only;
        let policy = session.policy;
        // The live policy handle (task 109, DC-096): the agent reads it
        // before every command, so `:go` and `:go off` land mid-turn. The
        // session's `policy` field is only the value the turn *started* with.
        let policy_handle = Arc::clone(&self.policy);
        let started_at = session.started_at;
        // The trust rules stay on the UI side (task 021): the auto-approval
        // decision happens here, not on the agent thread.
        let trust = session.trust;
        // AFK (task 025, DC-030): the flag and the episode list travel with
        // the turn; the turn's end always exits AFK (the flag and the open
        // window are closed in `end_turn`).
        let afk = session.afk;
        let mut afk_windows = session.afk_windows;
        if afk && !afk_windows.iter().any(|w| w.exited.is_none()) {
            afk_windows.push(crate::ai::session::AfkWindow {
                entered: started_at.clone(),
                exited: None,
            });
        }

        // The approval channel: the sender stays with the UI (it sends the
        // user's decision), the receiver goes into the gates on the agent
        // thread. When the sender is dropped (turn end / quit) the gates
        // default to Deny.
        let (gate_sender, gate_receiver) = channel();
        let shared_receiver = Arc::new(std::sync::Mutex::new(gate_receiver));
        // The conversation state (and the sidecar info) come back on this
        // channel when the turn ends.
        let (outcome_sender, outcome_receiver) = channel();
        // The sidecar info is computed on the agent thread (the first-run
        // download must not freeze the UI); hand it to the UI the moment it
        // exists, not at turn end — a mid-turn cancel builds the service
        // client from it (task 111, DC-094).
        let (sidecar_info_sender, sidecar_info_receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        // The human lane's lease (task 110, DC-095): the same flag the UI
        // sets and clears travels to the agent thread's `run_command`.
        let human_busy = self.human_busy.clone();

        let thread = AgentThread::spawn(move |tx| {
            // The agent thread never touches the terminal/stdout: every
            // byte of UI output is an event.
            let notify = |event: AgentEvent| {
                let _ = tx.send(event);
            };
            // The conversation state is always sent back (even on the early
            // error paths below) so a failed turn never loses the context.
            let mut state = session.state;
            let mut config = config;

            // A managed local model (DC-053) replaces the configured endpoint:
            // ensure the sidecar before any client is built, then inject its
            // dynamic loopback URL and model id into the same config the rest
            // of the turn uses.
            if config.llm.mode == LlmMode::Native {
                let Some(candidate) = config.llm.local_model.as_deref().and_then(llamacpp::model)
                else {
                    let _ = outcome_sender.send(TurnOutcome {
                        state,
                        sidecar_info: None,
                    });
                    notify(AgentEvent::finished(FinishReason::Error(
                        crate::i18n::t("app-local-model-mode-is-on-but-no-2").to_owned(),
                    )));
                    return Ok(());
                };
                let ctx = config.llm.effective_context_size();
                let notice_llama = !matches!(
                    &llama,
                    Some(manager) if manager.healthy_instance(candidate, ctx, flavor).is_some()
                );
                if notice_llama {
                    notify(AgentEvent::notice(crate::i18n::t(
                        "app-starting-the-local-model",
                    )));
                }
                match llama {
                    Some(manager) => match manager.ensure_running(candidate, ctx, flavor) {
                        Ok(info) => {
                            config.llm.base_url = info.base_url();
                            config.llm.model = info.model;
                            config.llm.api_key.clear();
                            // The server's own answer, not our request: `--fit`
                            // may have capped the context to fit the device
                            // memory, and the turn accounts against the truth
                            // (DC-062).
                            config.llm.context_size = info.ctx_size;
                        }
                        Err(err) => {
                            let _ = outcome_sender.send(TurnOutcome {
                                state,
                                sidecar_info: None,
                            });
                            notify(AgentEvent::finished(FinishReason::Error(crate::i18n::ta(
                                "app-the-local-model-failed-to-start-err",
                                &[("err", format!("{err}"))],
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
                            crate::i18n::t("app-no-home-directory-the-local-model-cannot")
                                .to_owned(),
                        )));
                        return Ok(());
                    }
                }
            }

            // Best-effort pre-check: skip the "starting…" notice when the
            // saved instance is already healthy (the onboarding install
            // makes that the common case; a turn then starts instantly). A
            // wrong guess merely shows the notice.
            let notice_start = config.tools.open_terminal.enabled
                && !matches!(&sidecar, Some(s) if s.healthy_instance().is_some());
            if notice_start {
                notify(AgentEvent::notice(crate::i18n::t(
                    "app-starting-the-terminal-service",
                )));
            }
            // The same courtesy for the managed web-search service.
            let notice_searxng = config.tools.searxng.enabled
                && config.tools.searxng.managed
                && !matches!(&searxng, Some(s) if s.healthy_instance().is_some());
            if notice_searxng {
                notify(AgentEvent::notice(crate::i18n::t(
                    "app-starting-web-search",
                )));
            }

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
                            notify(AgentEvent::finished(FinishReason::Error(crate::i18n::ta(
                                "app-the-terminal-service-failed-to-start-err",
                                &[("err", format!("{err}"))],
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
                            crate::i18n::t("app-no-home-directory-the-terminal-service-cannot")
                                .to_owned(),
                        )));
                        return Ok(());
                    }
                }
            } else {
                None
            };

            // The UI needs the service's address mid-turn (a cancel sends the
            // `kill_process` from the UI thread, task 111): hand it over as
            // soon as it exists, not at turn end.
            if let Some(info) = &info {
                let _ = sidecar_info_sender.send(info.clone());
            }

            // The managed web-search instance (DC-037): ensure it is up and
            // point `web_search` at its live port.
            let searxng_info = if config.tools.searxng.enabled && config.tools.searxng.managed {
                match searxng {
                    Some(searxng) => match searxng.ensure_running() {
                        Ok(info) => Some(info),
                        Err(err) => {
                            notify(AgentEvent::notice(crate::i18n::ta(
                                "app-web-search-is-unavailable-err",
                                &[("err", format!("{err}"))],
                            )));
                            None
                        }
                    },
                    None => {
                        notify(AgentEvent::notice(
                            crate::i18n::t("app-no-home-directory-web-search-cannot-be").to_owned(),
                        ));
                        None
                    }
                }
            } else {
                None
            };
            // The registry reads `base_url`: for a managed instance that is
            // the live port (dynamic), for a connected one the configured
            // URL. With neither, the tool is simply absent.
            if let Some(url) =
                crate::sidecar::searxng::resolved_base_url(&config, searxng_info.as_ref())
            {
                config.tools.searxng.base_url = Some(url);
            }

            // Harmonize locations (fixed bug): the sidecar keeps a per-session
            // cwd that its tools resolve relative paths against, and it is NOT
            // updated by `cd` inside `execute` — nor does it survive a sidecar
            // restart. Every turn re-syncs it to the prompt's captured cwd so
            // "here" always means where the user's shell is. Best-effort: a
            // failure only shows a notice, the turn proceeds.
            if let (Some(info), Some(cwd)) = (info.as_ref(), pty_cwd.as_deref()) {
                let sidecar_client = OpenTerminalClient::new(
                    format!("http://127.0.0.1:{}", info.port),
                    info.api_key.clone(),
                );
                if let Err(err) = sidecar_client.set_session_cwd(&state.session_id, cwd) {
                    notify(AgentEvent::notice(crate::i18n::ta(
                        "app-could-not-sync-the-agent-s-working",
                        &[("err", format!("{err}"))],
                    )));
                }
            }

            // The model key never leaves this thread except inside the
            // client.
            let api_key = if config.llm.api_key.trim().is_empty() {
                None
            } else {
                Some(config.llm.api_key.clone())
            };

            let main_client = LlmClient::new(config.llm.base_url.clone(), api_key.clone())
                .with_model(config.llm.model.clone());
            // Auto-compaction (task 022, DC-029): between turns only. When
            // the conversation's usage has crossed the auto threshold (and
            // strictly exceeds the last compaction's), the oldest turns are
            // folded into an LLM summary before the run starts. A failure
            // never blocks the turn: it shows a notice, and the trigger
            // retries on the next crossing (the hysteresis marker is only
            // set on success).
            if crate::agent::compaction::is_due(&state) {
                match crate::agent::compaction::compact_state(
                    &main_client,
                    &mut state,
                    crate::agent::compaction::DEFAULT_KEEP_TURNS,
                    None,
                ) {
                    Ok(report) => {
                        // The full history of the replaced span stays on
                        // disk (task 022): the sidecar accumulates what
                        // the live record no longer carries.
                        if let Some(dir) = crate::ai::persistence::sessions_dir() {
                            if let Err(err) = crate::ai::persistence::append_full_history(
                                &dir,
                                &state.session_id,
                                &report.replaced,
                            ) {
                                eprintln!("warning: failed to append the full history: {err}");
                            }
                        }
                        notify(AgentEvent::Compacted {
                            before: report.before,
                            after: report.after,
                            summary: report.summary,
                        });
                    }
                    Err(err) => notify(AgentEvent::notice(crate::i18n::ta(
                        "app-compaction-failed-err-the-turn-proceeds-without",
                        &[("err", format!("{err}"))],
                    ))),
                }
            }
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
            // Basher's own surface (task 084): the `basher` tool asks the app
            // to quit, open the settings, or open the command list. It is
            // registered here — not in `build_default_registry` — because it
            // needs this thread's event sender, and because a sub-agent has no
            // business quitting the app. The UI-side prompt list names it, so
            // the tool list stays honest.
            registry.register(Box::new(crate::tools::basher::BasherTool::new(tx.clone())));
            // Skills (DC-023, task 012): user-editable recipes, re-read
            // every turn so a new file is picked up without a restart.
            // Invalid files degrade to a notice, never a crash. This runs
            // on the agent thread (a small directory read + TOML parse),
            // never on the keystroke path.
            let loaded_skills = crate::skills::load_current();
            for warning in &loaded_skills.warnings {
                notify(AgentEvent::notice(warning.clone()));
            }
            if !loaded_skills.skills.is_empty() {
                registry.register(Box::new(crate::tools::load_skill::LoadSkillTool::new(
                    loaded_skills.skills.clone(),
                )));
            }
            // The subagent runner shares the UI's approval channel through
            // the same `Arc<Mutex<Receiver>>` (approval asks are strictly
            // sequential across parent and subagent).
            let mut gate = ChannelGate::from_shared(shared_receiver.clone());
            // Honest prompt for the subagent (task 026): it lists the
            // subagent's own tools — the default registry, without
            // `spawn_subagent` (subagents cannot spawn further).
            let subagent_tools = build_default_registry(&config, info.as_ref()).list();
            registry.register(Box::new(SpawnSubagentTool::new(Box::new(LoopRunner::new(
                config.clone(),
                system_prompt(&config, &subagent_tools),
                policy,
                Box::new(ChannelGate::from_shared(shared_receiver)),
                make_transport,
                make_subagent_registry,
            )))));

            // The honest per-turn prompt (task 026 + 012): exactly the
            // tools registered for this turn (including `load_skill` when
            // skills exist), plus the compact skill index. AI notes (task
            // 054, DC-049): the store is re-read every turn (a note saved in
            // the previous turn must be visible in this one) and its bounded
            // index is added — filtered to what is visible from this turn's
            // cwd (machine notes plus this exact directory). An empty store
            // leaves the prompt byte-identical, and an unreadable or partly
            // invalid file degrades to a notice: a broken note file never
            // fails a turn.
            let loaded_notes = crate::notes::load_current();
            for warning in loaded_notes.warnings() {
                notify(AgentEvent::notice(warning));
            }
            state.system_prompt = system_prompt_with_skills_and_notes(
                &config,
                &registry.list(),
                &loaded_skills.skills,
                &loaded_notes.entries(),
                pty_cwd.as_deref(),
            );

            // The journal (DC-024) resolves `run_command` paths against the
            // turn-start PTY cwd — the same value the sidecar session cwd
            // was just synced to above.
            // AFK (task 025, DC-030): while it is on, the agent gates every
            // non-read-only command, not just the destructive set — the
            // read-only ones never reach the gate (they auto-run).
            let mut agent = Agent::new(config, policy, read_only)
                .with_afk(afk)
                // The live approval policy (task 109, DC-096): the shared
                // handle, so `:go` / `:go off` apply to this running turn.
                .with_policy_handle(policy_handle)
                .with_cwd(pty_cwd.clone())
                // The human lane's lease (task 110, DC-095): a `run_command`
                // waits while the user's own command holds the working tree.
                .with_human_lease(Some(human_busy.clone()));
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
            prompt,
            thread,
            stop,
            state_rx: outcome_receiver,
            answer: String::new(),
            answer_context: crate::ai::markdown::BlockContext::new(),
            reasoning: true,
            reasoning_text: String::new(),
            reasoning_expanded: false,
            spinner_frame: 0,
            activity: Vec::new(),
            notes: Vec::new(),
            approval_pending: None,
            reason: None,
            read_only,
            policy,
            started_at,
            trust,
            auto_approved: Vec::new(),
            describe_gen: 0,
            describe: DescribeState::Idle,
            compaction: None,
            afk,
            afk_windows,
            // AUTO (task 109, DC-096): captured at turn start so the head's
            // marker and the end-of-turn announcement agree with what the
            // turn actually ran under.
            go: self.go_mode(),
            auto_ran: 0,
            running_commands: std::collections::HashMap::new(),
            pending_app_action: None,
            running: Vec::new(),
            cancel: None,
            sidecar_info_rx: Some(sidecar_info_receiver),
            session_id,
            denied: false,
        });
        // The prompt accent (task 103, DC-090): the strip's turn segment gets
        // a beat, marking the hand-off to the assistant. The approval/ask
        // gate (DC-080) never gets one — a gate stays instant and legible.
        if self.animations.wants(crate::anim::EffectId::Prompt) {
            let state = self.strip_state();
            let strip_row = self.size.1.saturating_sub(1);
            for item in hud::strip::segments(self.size.0 as usize, &state) {
                if item.label.starts_with("assistant:") {
                    self.animations.start(
                        crate::anim::EffectId::Prompt,
                        crate::anim::Goal::Prompt {
                            row: Rect::new(
                                item.start,
                                strip_row,
                                item.end.saturating_sub(item.start),
                                1,
                            ),
                        },
                        Instant::now(),
                    );
                    break;
                }
            }
        }
        self.gate_sender = Some(gate_sender);
        self.dirty = true;
    }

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
    fn handle_turn_key(&mut self, key: KeyEvent) {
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

    /// Whether the human lane holds anything (task 110, DC-095): the text
    /// being typed or a queued prompt. An inactive lane is invisible and
    /// byte-neutral — the pre-lane behaviour, exactly.
    #[must_use]
    fn lane_active(&self) -> bool {
        self.human.is_active()
    }

    /// The lane's editor keys (task 110, DC-095): the panel editor's set,
    /// because the two are the same kind of surface — a Basher-owned
    /// single-line buffer that writes nothing to the PTY until it is
    /// submitted.
    fn edit_lane(&mut self, key: KeyEvent) {
        let Some(edit) = lane_edit(&key) else {
            return;
        };
        match edit {
            LaneEdit::Home => self.human.editor.home(),
            LaneEdit::End => self.human.editor.end(),
            LaneEdit::Insert(ch) => self.human.editor.insert(ch),
            LaneEdit::Backspace => self.human.editor.backspace(),
            LaneEdit::Delete => self.human.editor.delete(),
            LaneEdit::Left => self.human.editor.left(),
            LaneEdit::Right => self.human.editor.right(),
        }
        self.dirty = true;
    }

    /// `Enter` in the human lane (task 110, DC-095): route the line exactly
    /// as the shell prompt does, then run it — a built-in `:`-command runs
    /// Basher's own dispatch (task 112), a shell command runs now, and an
    /// assistant line is queued (one turn at a time is a property of the
    /// conversation and the overlay, not a resource limit).
    ///
    /// `Route::Ask` runs in the shell: the ask gate's own default is the
    /// shell (`⏎/n = shell`), and raising a second modal under a running turn
    /// would fight the approval prompt for the same keys.
    fn submit_lane_line(&mut self) {
        let Some(line) = self.human.editor.take_line() else {
            // An empty lane at the prompt: Enter runs the next queued prompt
            // (the offer line's promise). During a turn there is nothing to
            // run, so the key is a no-op.
            if self.turn.is_none() {
                self.run_next_queued();
            }
            return;
        };
        // BR-016: a lane line joins the ↑/↓ recall like any other.
        self.record_recall(&line);
        let ai_on = AiAvailability::from_config(&self.config).is_enabled();
        let destination = lane_submit(
            &line,
            &|word| self.known_commands.contains(word),
            input::intent::Context {
                ai_enabled: ai_on,
                after_ai: self.last_was_ai,
            },
        );
        let class = match &destination {
            LaneSubmit::Builtin(_) => "built-in",
            LaneSubmit::Ai => "assistant",
            LaneSubmit::Shell { ask: false } => "shell",
            LaneSubmit::Shell { ask: true } => "ask→shell",
        };
        // Trace the length and the class, never the text (requirement 10).
        crate::trace::log(format!(
            "human lane: submitted a {class} line ({} chars, turn running {})",
            line.chars().count(),
            self.turn.is_some()
        ));
        match destination {
            // A `:`-command belongs to Basher, wherever it was typed (task
            // 112): the lane is not a shell line and must never become one.
            LaneSubmit::Builtin(builtin) => self.apply_builtin(builtin),
            LaneSubmit::Ai => {
                if self.turn.is_some() {
                    self.queue_line(line);
                } else {
                    // No turn running: the lane is a prompt, and an assistant
                    // line is today's straight-to-the-assistant path.
                    self.start_turn(line);
                }
            }
            LaneSubmit::Shell { .. } => {
                self.run_human_now(&line);
            }
        }
        self.dirty = true;
    }

    /// Queue an assistant line typed in the lane (task 110, DC-095): FIFO,
    /// capped at [`QUEUE_MAX`], with a notice when it is full — the lane
    /// never drops the user's text silently.
    fn queue_line(&mut self, line: String) {
        if !self.human.push(line) {
            self.notice = Some((
                crate::i18n::ta(
                    "app-the-prompt-queue-is-full-queue-max",
                    &[("QUEUE_MAX", format!("{QUEUE_MAX}"))],
                ),
                Instant::now(),
            ));
            return;
        }
        crate::trace::log(format!(
            "human lane: queued a prompt ({} waiting)",
            self.human.queue.len()
        ));
    }

    /// Run a line the user typed as a shell command, *now* (task 110,
    /// DC-095): the lane never put bytes in the shell, so the kill-line is a
    /// no-op that guarantees an empty line; then the line and its Enter go to
    /// the shell, exactly as if they had been typed at the prompt.
    ///
    /// The journal, the shell log and the routing bookkeeping are the *same*
    /// call the shell prompt makes ([`App::note_human_command`]), so the two
    /// entry points cannot drift. The line is traced by length and class only.
    fn run_human_now(&mut self, line: &str) {
        let _ = self.pty.writer().write(KILL_LINE);
        let _ = self.pty.writer().write(line.as_bytes());
        let _ = self.pty.writer().write(b"\n");
        // The shell's line is empty again (it just read the Enter): the mirror
        // must agree, or the next `:`-command would leak to bash.
        self.watcher.rearm_at_prompt();
        self.note_human_command(line);
        self.take_lease();
        self.dirty = true;
    }

    /// Record a user-typed line for the ↑/↓ recall (BR-016): shell commands,
    /// `:`-builtins and prose turns all land in the same list, so all three come
    /// back on ↑. Consecutive duplicates collapse, and the browse position
    /// resets so the next ↑ starts from the newest.
    fn record_recall(&mut self, line: &str) {
        recall_push(&mut self.recall, line.trim());
        self.recall_cursor = None;
    }

    /// Seed the recall list from the journal's human records, once (BR-016):
    /// lazily, so launch pays nothing, and the shell commands from earlier
    /// sessions still come back on ↑ the way readline's own history does.
    fn ensure_recall_loaded(&mut self) {
        if self.recall_loaded {
            return;
        }
        self.recall_loaded = true;
        let Some(journal) = crate::journal::get() else {
            return;
        };
        let dir = journal.journal_dir().to_path_buf();
        // Newest first → reverse to oldest first; human lines only (an
        // AI-authored command was not typed by the user).
        let mut lines: Vec<String> = crate::history::load(&dir, None)
            .into_iter()
            .filter(|entry| !entry.author.is_agent())
            .map(|entry| entry.line)
            .collect();
        lines.reverse();
        for line in lines {
            recall_push(&mut self.recall, &line);
        }
    }

    /// An ↑/↓ key at the shell prompt: walk Basher's own recall list (BR-016).
    /// Returns `true` when the key was consumed (the shell never sees it).
    /// Every other key ends a browse, exactly as readline resets its position on
    /// an edit; ↑/↓ over the lane or a running turn are left alone.
    fn recall_key(&mut self, key: &KeyEvent) -> bool {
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

    /// The bookkeeping a human shell line gets, wherever it was submitted
    /// from (task 110, DC-095): the sticky-conversation flags, the shell log
    /// the next turn's context is built from, the prompt accent, and the
    /// journal + snapshot (DC-024) — the line is journaled as `human`.
    fn note_human_command(&mut self, line: &str) {
        // The assistant is not answering this line, so the next
        // command-shaped line with a couple of spaces is a command again
        // (DC-080).
        self.last_was_ai = false;
        // A new command runs: the previous exit code (if the seam knew one)
        // is stale (task 017).
        self.last_exit = None;
        self.push_shell_log(line.to_owned());
        // The prompt accent (task 103, DC-090): a one-beat tint of the prompt
        // row, only where the prompt is Basher's to tint.
        if !self.app_owns_screen && self.animations.wants(crate::anim::EffectId::Prompt) {
            let (row, _) = self.grid_cursor_row();
            let grid = grid_rect(self.size.0, self.size.1);
            self.animations.start(
                crate::anim::EffectId::Prompt,
                crate::anim::Goal::Prompt {
                    row: Rect::new(
                        0,
                        grid.y.saturating_add(row as u16),
                        self.app_pane().width,
                        1,
                    ),
                },
                Instant::now(),
            );
        }
        // Journal + snapshots (DC-024): the pre-command snapshot is taken
        // *synchronously* (bounded: files over 1 MiB are skipped) — the only
        // moment the pre-change state is observable — and the record append
        // happens on a background thread. Any journal error degrades silently.
        crate::journal::spawn_fingerprint_previous();
        let cwd = self.pty.cwd();
        let snap = crate::journal::take_snapshot(line, cwd.clone());
        crate::journal::record_human(line, cwd, snap);
    }

    /// Take the human command's lease (task 110, DC-095): the agent's next
    /// `run_command` waits for it, so the two lanes cannot race the same
    /// working tree.
    fn take_lease(&mut self) {
        self.human_busy.store(true, Ordering::Relaxed);
        self.human_lease = Some(HumanLease {
            since: Instant::now(),
            seen_job: false,
        });
        crate::trace::log(
            "human lane: the lease is held — the agent's next command waits".to_owned(),
        );
    }

    /// Release the lease (task 110, DC-095). The exact signal is the shell
    /// taking the tty back ([`App::sync_foreground`]): the prompt the shell
    /// prints when its foreground job ends.
    fn clear_lease(&mut self, reason: &str) {
        if self.human_busy.swap(false, Ordering::Relaxed) {
            crate::trace::log(format!("human lane: the lease is released ({reason})"));
            self.dirty = true;
        }
        self.human_lease = None;
    }

    /// Whether the human lane owns this key at the *shell prompt* (task 110,
    /// DC-095): the lane is active, no panel or full-screen app owns the
    /// screen, AI mode is off (its own editor owns the prompt row), and the
    /// key is one of the lane's — Enter, Esc, or an editing key. `:` is lane
    /// text too (task 112): the submit path runs the built-in, so
    /// `:settings` and the command list stay reachable while a queue waits,
    /// and a line is never split between bash and the lane.
    #[must_use]
    fn prompt_lane_owns(&self, key: &KeyEvent) -> bool {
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
    fn handle_prompt_lane_key(&mut self, key: KeyEvent) {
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
                crate::i18n::ta(
                    "app-dropped-dropped-queued-prompt-s",
                    &[("dropped", format!("{dropped}"))],
                ),
                Instant::now(),
            ));
            self.dirty = true;
        }
    }

    /// Run the next queued assistant prompt (task 110, DC-095): the offer's
    /// `Enter` at the prompt, and the automatic drain after a clean commit.
    fn run_next_queued(&mut self) {
        if self.turn.is_some() {
            return;
        }
        let Some(line) = self.human.pop() else {
            return;
        };
        crate::trace::log(format!(
            "human lane: draining a queued prompt ({} chars, {} left)",
            line.chars().count(),
            self.human.queue.len()
        ));
        if self.panel_open && !self.panel_app {
            // The panel is the turn's surface (DC-076): its prompt is the
            // one the transcript belongs to.
            self.start_panel_turn(line.clone(), line);
        } else {
            self.start_turn(line);
        }
        self.dirty = true;
    }

    /// Drain one queued prompt after a turn ends (task 110, DC-095).
    ///
    /// A clean end hands the next prompt over immediately — that is what the
    /// queue is for. A stop, a denial or an error does **not**: the queue is
    /// kept and offered (`N queued — Enter runs the next, Esc drops`), so the
    /// user decides whether the next prompt is still worth a turn. A
    /// full-screen app also keeps it (an inline turn cannot paint over it,
    /// DC-072).
    fn drain_human_queue(&mut self, failed: bool) {
        if !should_drain_queue(
            failed,
            self.human.queue.len(),
            self.quit_requested,
            self.turn.is_some(),
        ) {
            return;
        }
        if self.app_owns_screen {
            return;
        }
        self.run_next_queued();
    }

    /// Send the user's decision down the gate channel and close the prompt,
    /// cancelling any in-flight describe call (its generation advances).
    fn resolve_approval(&mut self, decision: ApprovalDecision) {
        // The next incident's evidence (task 108, DC-093): which decision, and
        // whether the gate was answerable or deferred when it was made.
        crate::trace::log(format!(
            "approval: {decision:?} (deferred was {})",
            self.approval_deferred
        ));
        if let Some(sender) = &self.gate_sender {
            let _ = sender.send(decision);
        }
        if let Some(turn) = &mut self.turn {
            turn.approval_pending = None;
            turn.describe = DescribeState::Idle;
            turn.describe_gen += 1;
            // A denial is a decision the user made about this turn's work
            // (task 110, DC-095): the queued prompts are kept and offered
            // rather than drained — the next prompt is the user's call.
            if decision == ApprovalDecision::Deny {
                turn.denied = true;
            }
        }
        self.sync_gate();
        self.dirty = true;
    }

    /// The `d` key (task 021): a small model call on a background thread
    /// (the ghost pattern — generation counter, result channel pumped in
    /// [`drain_turn_events`]) answering "what will this command do?". The
    /// approval prompt stays up; the description renders inline above it.
    fn request_description(&mut self, command: &str) {
        if !self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
        {
            return;
        }
        let (base_url, key, model) = self.llm_target();
        let messages = describe_messages(command, &self.config.ui.language);
        let tx = self.describe_tx.clone();
        let Some(turn) = &mut self.turn else {
            return;
        };
        let gen = turn.describe_gen + 1;
        turn.describe_gen = gen;
        turn.describe = DescribeState::Pending;
        std::thread::spawn(move || {
            let result = LlmClient::new(base_url, key)
                .with_model(model)
                .chat(&messages, DESCRIBE_MAX_TOKENS, 0.0)
                .map(|text| sanitize_description(&text));
            let _ = tx.send((gen, result));
        });
        self.dirty = true;
    }

    /// Whether the compaction steering prompt may be opened (task 022):
    /// a conversation exists and no turn is running. (Pure, so the guard
    /// is unit-testable.)
    #[must_use]
    fn can_compact(ai_exists: bool, turn_running: bool) -> bool {
        ai_exists && !turn_running
    }

    /// Ctrl+K (task 022): open the compaction steering prompt
    /// `compact ▸ …`. A running turn owns the keyboard (a no-op); with no
    /// conversation there is nothing to compact (a notice).
    fn open_compaction(&mut self) {
        // A running turn owns the keyboard: a no-op.
        if self.turn.is_some() {
            return;
        }
        if !Self::can_compact(self.ai.is_some(), self.turn.is_some()) {
            self.notice = Some((
                crate::i18n::t("app-no-conversation-to-compact-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.compact_open = true;
        self.compact_editor.clear();
        self.dirty = true;
    }

    /// The keys of the compaction steering prompt (task 022): Enter
    /// submits (an empty steering text means the default summary), Esc
    /// cancels, the editor keys edit the line. Returns `true` when the key
    /// was consumed (the shell never sees it while the prompt is open).
    fn handle_compact_key(&mut self, key: KeyEvent) -> bool {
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

    fn cancel_compaction(&mut self) {
        self.compact_open = false;
        self.compact_editor.clear();
        self.dirty = true;
    }

    /// Enter at the steering prompt (task 022): compute the plan on the
    /// UI thread, issue the summary call on a background thread (the
    /// describe/ghost pattern — generation counter, result channel pumped
    /// in [`App::pump_compaction`]), and close the prompt. The steering
    /// text biases the summary instruction; empty = the default summary.
    fn submit_compaction(&mut self) {
        let steering = self.compact_editor.buffer().trim().to_owned();
        self.compact_open = false;
        let steering = if steering.is_empty() {
            None
        } else {
            Some(steering)
        };
        self.submit_compaction_with(crate::agent::compaction::DEFAULT_KEEP_TURNS, steering);
    }

    /// `:compress [focus]` (task 046): compact the conversation on demand.
    /// Unlike Ctrl+K this keeps only the last exchange verbatim — the
    /// strongest "replace the context with a summary" form, which is what
    /// `:compress` is for. The full transcript stays in the session's
    /// sidecar, so nothing is lost.
    fn compress_now(&mut self, focus: Option<String>) {
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-wait-for-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.ai.is_none() {
            self.notice = Some((
                crate::i18n::t("app-no-conversation-to-compress-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // A context size is what the engine divides by; without it there is
        // nothing to measure (and the summary call would still cost a call).
        if crate::agent::compaction::auto_threshold(self.config.llm.context_size).is_none() {
            self.notice = Some((
                crate::i18n::t("app-compaction-needs-a-context-size-set-one").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.submit_compaction_with(COMPRESS_KEEP_TURNS, focus);
    }

    /// The compaction engine's submit path (task 022, shared by Ctrl+K and
    /// `:compress`): plan on the UI thread, summarize on a worker.
    fn submit_compaction_with(&mut self, keep_turns: usize, steering: Option<String>) {
        let Some(session) = self.ai.as_ref() else {
            return;
        };
        let Some(plan) = crate::agent::compaction::plan(&session.state, keep_turns) else {
            self.notice = Some((
                crate::i18n::t("app-nothing-to-compact-yet-the-conversation-is").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let (base_url, key, model) = self.llm_target();
        let tx = self.compact_tx.clone();
        let gen = self.compact_gen + 1;
        self.compact_gen = gen;
        // The plan is kept on the UI side (applied when the result
        // arrives); the thread gets its own copy for the summary call.
        self.compact_plan = Some(plan.clone());
        std::thread::spawn(move || {
            let result = crate::agent::compaction::summarize(
                &LlmClient::new(base_url, key).with_model(model),
                &plan,
                steering.as_deref(),
            );
            let _ = tx.send((gen, result));
        });
        self.dirty = true;
    }

    /// Pump the manual summary call's result (task 022): apply it to the
    /// sticky state, keep the full history on disk, refresh the meter, and
    /// raise the collapsible note. A failure is a notice (the state is
    /// untouched, so the auto trigger keeps its hysteresis and retries).
    fn pump_compaction(&mut self) {
        while let Ok((gen, result)) = self.compact_rx.try_recv() {
            if gen != self.compact_gen {
                continue;
            }
            let Some(plan) = self.compact_plan.take() else {
                continue;
            };
            match result {
                Ok(summary) => {
                    if let Some(session) = &mut self.ai {
                        let (before, after) =
                            crate::agent::compaction::apply(&mut session.state, &plan, &summary);
                        if let Some(dir) = crate::ai::persistence::sessions_dir() {
                            if let Err(err) = crate::ai::persistence::append_full_history(
                                &dir,
                                &session.state.session_id,
                                &plan.replaced,
                            ) {
                                eprintln!("warning: failed to append the full history: {err}");
                            }
                        }
                        // The meter reflects the compacted state at once
                        // (a turn's first assemble would recompute it
                        // anyway).
                        session.state.last_view_tokens =
                            crate::agent::assemble(&mut session.state).tokens;
                        self.persist_conversation();
                        self.context_usage = self.context_usage_of();
                        self.compact_note = Some(CompactionNote {
                            before,
                            after,
                            summary,
                            expanded: false,
                        });
                    }
                }
                Err(err) => {
                    self.notice = Some((
                        crate::i18n::ta("app-compaction-failed-err", &[("err", format!("{err}"))]),
                        Instant::now(),
                    ));
                }
            }
            self.dirty = true;
        }
    }

    /// The keys of the compacted-context note (task 022): Tab toggles the
    /// full summary (the reasoning-collapse interaction), Esc/Enter
    /// dismiss the line. Other keys fall through to the normal routing —
    /// the note is display-only. Returns `true` when the key was consumed.
    fn handle_compact_note_key(&mut self, key: &KeyEvent) -> bool {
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

    /// Drain all queued agent events (non-blocking) and apply them to the
    /// turn; ends the turn when the `Finished` event arrives — or when the
    /// agent thread dies without sending one (task 010: a wedged turn would
    /// keep the panel owning the keyboard forever).
    fn drain_turn_events(&mut self) {
        let (finished, dirty) = {
            let Some(turn) = &mut self.turn else {
                return;
            };
            drain_events(
                turn,
                self.gate_sender.as_ref(),
                &self.describe_rx,
                &self.memory,
            )
        };
        if dirty {
            self.dirty = true;
        }
        // Task 086 (DC-073): an approval owns the screen. If one arrived while
        // the command list was open, close it — the `y/N` gate and the command
        // it asks about must never be hidden behind a modal (and the palette
        // would also take the decision keys for its filter).
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
            && self.palette.is_some()
        {
            self.palette = None;
        }
        if finished.is_some() {
            self.end_turn(finished);
        }
    }

    /// End the running turn: commit the transcript into the grid (so it stays
    /// in the scrollback, DC-019), drop the approval channel, and reclaim the
    /// conversation state (dropping the conversation on failure).
    fn end_turn(&mut self, reason: Option<FinishReason>) {
        if let Some(turn) = self.turn.as_ref() {
            crate::trace::log(format!(
                "turn end: {} answer chars, {} steps, {:?}",
                turn.answer.chars().count(),
                turn.activity.len(),
                reason
            ));
        }
        // (Task 010) `reason` may be a synthesized `Error` from a dead agent
        // thread (see [`death_reason`]); `end_turn` handles it like any other
        // failure: the outcome channel times out, the join reaps the thread
        // (its panic surfaces as an `AppError`, ignored here), and the
        // conversation is dropped.
        let Some(mut turn) = self.turn.take() else {
            return;
        };
        // Drop the sender first: any in-flight gate now defaults to Deny.
        self.gate_sender = None;

        // Commit the transcript before reclaiming: the injected text becomes
        // real grid content, and the overlay is cleared with the turn. The
        // reason is threaded through explicitly because `drain_turn_events`
        // has already taken it out of the turn.
        //
        // Where the finished turn's transcript goes (DC-048, DC-073, DC-076):
        // the panel when it is the turn's surface — open, and not a
        // full-screen app's split — otherwise the inline scrollback. A turn is
        // never injected into an app's PTY (DC-019/DC-072).
        let panel_surface = self.panel_open && !self.panel_app;
        if self.app_owns_screen || panel_surface {
            self.record_panel_turn(&turn, reason.as_ref());
        }
        if !self.app_owns_screen && !panel_surface {
            if self.panel_open {
                // The app's split is still up although the app has gone (it
                // exited mid-turn, DC-048): close it, give the shell its full
                // width back, and only then commit inline.
                if let Err(err) = self.collapse_panel() {
                    eprintln!("warning: could not restore the full-width shell: {err}");
                }
            }
            self.commit_transcript(&turn, reason.as_ref());
        }

        // Task 111 / DC-094: no orphans. A stopped turn signals whatever it
        // still has running from the UI thread; any other end reports what
        // outlived it and leaves it (a budget is not a kill order, DC-015).
        // Task 087 only pointed at `:kill`.
        self.finish_running_commands(&turn, matches!(reason, Some(FinishReason::Stopped)));

        let (state, sidecar_info) = match turn.state_rx.recv_timeout(TURN_OUTCOME_TIMEOUT) {
            Ok(outcome) => (Some(outcome.state), outcome.sidecar_info),
            Err(_) => (None, None),
        };
        // AFK (task 025, DC-030): a turn's end — natural, Esc, or error —
        // always exits AFK. The open episode window is closed (its exit
        // timestamp recorded) and the app-level flag is reset, so the
        // banner comes down and the next turn starts with the default
        // policy.
        if turn.afk {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            for window in turn.afk_windows.iter_mut().rev() {
                if window.exited.is_none() {
                    window.exited = Some(now);
                    break;
                }
            }
            self.afk = false;
        }
        // AUTO (task 109, DC-096, requirement 4): a turn that ends says so —
        // "ran N commands on its own — AUTO still on" — so a forgotten mode
        // cannot survive unnoticed. Session-scoped: unlike AFK, the turn's
        // end does *not* clear it (that is `:go off`, `:new`, `:resume`).
        if self.go_mode() {
            let n = turn.auto_ran;
            let line = if n > 0 {
                crate::i18n::ta(
                    "app-ran-n-command-on-its-own-auto",
                    &[
                        ("n", format!("{n}")),
                        ("arg1", format!("{}", if n == 1 { "" } else { "s" })),
                    ],
                )
            } else {
                crate::i18n::t("app-auto-is-still-on-nothing-ran-on").to_owned()
            };
            self.notice = Some((line, Instant::now()));
        }
        self.ai = state.map(|state| AiSession {
            state,
            read_only: turn.read_only,
            policy: turn.policy,
            started_at: turn.started_at,
            trust: turn.trust,
            afk: false,
            afk_windows: turn.afk_windows,
        });
        self.context_usage = self.context_usage_of();
        self.sidecar_info = sidecar_info.or_else(|| self.sidecar_info.clone());

        // The thread has already emitted `Finished` and sent the outcome;
        // the join is a fast cleanup (a tool still finishing may add a few
        // seconds at most).
        let _ = turn.thread.join();

        // Persist the conversation (phase I): best-effort, never fatal.
        self.persist_conversation();

        // The assistant's `basher` request (task 084): applied now that the
        // turn is over and the overlay is gone — never mid-turn. A quit still
        // goes through the user's confirmation; the settings pane and the
        // command list take the screen here, where the app already owns it.
        if let Some(action) = turn.pending_app_action {
            match action {
                AppAction::Quit => {
                    // Task 085 (DC-072): a full-screen app owns the screen, so
                    // the gate may not be painted over it (and its keys must
                    // stay the app's). Park the request; the confirmation
                    // appears the moment the app exits.
                    if self.app_owns_screen {
                        self.deferred_action = Some(AppAction::Quit);
                        self.notice = Some((
                            crate::i18n::t("app-the-assistant-asked-to-quit-confirm-when")
                                .to_owned(),
                            Instant::now(),
                        ));
                    } else {
                        self.confirm_exit(Some(&crate::i18n::t("app-the-assistant-2")));
                    }
                }
                AppAction::Settings => {
                    // The settings pane is a blocking modal: over a full-screen
                    // app the request is refused, not queued (an unexplained
                    // modal later would be worse than a notice now).
                    if self.app_owns_screen {
                        self.notice = Some((
                            crate::i18n::t("app-the-assistant-asked-to-open-settings-exit")
                                .to_owned(),
                            Instant::now(),
                        ));
                    } else if self.open_settings() {
                        // The settings pane itself asked to quit Basher (its
                        // own Quit): the same flag every other quit source
                        // uses.
                        self.quit_requested = true;
                    }
                }
                // The command list is Basher's own information surface and
                // opens over an app by design (task 046/056).
                AppAction::Commands => self.open_palette(),
            }
        }

        // A failed turn leaves a persistent `> error: …` line in the
        // committed transcript (replacing the old one-line notice flash).
        //
        // The queue (task 110, DC-095): a clean end hands the next queued
        // prompt over now, in order. A stop, a denial or an error keeps the
        // queue and offers it instead, so the user decides whether the next
        // prompt is still worth a turn.
        let failed = matches!(reason, Some(FinishReason::Stopped))
            || error_of(reason.as_ref()).is_some()
            || turn.denied;
        self.drain_human_queue(failed);
        self.dirty = true;
    }

    /// Commit a finished turn's transcript into the VT so it stays in the
    /// scrollback (DC-019). The text is injected at the shell's cursor (the
    /// end of bash's fresh prompt row, printed right after the suppressed 127
    /// line), then one newline is sent to the shell so bash prints a fresh
    /// prompt below the transcript — keeping readline in sync.
    fn commit_transcript(&mut self, turn: &ActiveTurn, reason: Option<&FinishReason>) {
        let error = error_of(reason);

        // The committed transcript: the plain head (the user's prompt, the
        // reasoning marker, tool steps, notices — DC-060), the model's answer
        // rendered as markdown (ANSI/SGR bytes the grid themes automatically),
        // and — on a failed turn — the final error line.
        let width = usize::from(
            self.config
                .ui
                .content_width(self.terminal.size().map(|s| s.width).unwrap_or(80)),
        );
        // No spinner frame: the turn is over, so the committed head is
        // deterministic (a step stopped mid-flight stays `> …`, never a
        // stray frame — task 105). The shared composer wraps the head with
        // its hanging indent (DC-091), so the scrollback copy agrees with the
        // overlay and the panel row for row (DC-045/DC-019).
        let head = TurnHead::static_head(&turn.prompt, turn.reasoning, &turn.activity, &turn.notes);
        let mut body: Vec<String> = compose_turn_head(width, &head)
            .0
            .iter()
            .map(line_text)
            .collect();
        // The compaction that ran before this turn (task 022): committed at
        // the top of the transcript, wrapped like a head line so it agrees
        // with the panel's placement (defect B).
        if let Some(note) = &turn.compaction {
            let note_lines: Vec<String> = compaction_note_lines(note, width)
                .iter()
                .map(line_text)
                .collect();
            body.splice(0..0, note_lines);
        }
        // Task 011: the answer block is indented (the head's tool-step and
        // reasoning markers are not — the indent marks the model's text). The
        // wrap happens at the reduced width first, so every indented line
        // (continuations included) still fits the row — the same agreement
        // the overlay keeps.
        let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
        let render_width = width.saturating_sub(indent);
        // The table layout needs the width it will be rendered at (task 052):
        // a table wider than the terminal must be shrunk, not wrapped.
        let answer_md = crate::ai::markdown::parse_with_width(&turn.answer, render_width);
        // Task 052: the wrapping (with hanging indents for list items, code
        // lines and quotes) happens inside the renderer, so the scrollback copy
        // matches the live overlay row for row.
        let answer_wrapped: Vec<String> =
            crate::ai::markdown::to_ansi_lines_wrapped(&answer_md, render_width);
        body.extend(crate::ai::markdown::indent_ansi_lines(answer_wrapped));
        if let Some(tail) = tail_line(error).or_else(|| stopped_line(reason)) {
            body.push(tail.text);
        }
        // Word-wrap every committed line at the *current* terminal width
        // before injection (generalizing the task-011 reasoning wrap): the
        // VT's own hard wrap breaks mid-word at the column edge, which the
        // owner saw as `your home dire / ctory).` at ~44 columns. Only the
        // injected transcript is wrapped — shell output keeps its own
        // natural hard wrap. The final pass is a no-op for the answer lines
        // (already fitted above).
        let body: Vec<String> = body
            .into_iter()
            .flat_map(|line| wrap_ansi_line(&line, width))
            .collect();

        // Skip the shell's blank line(s) and the extra prompt printed while
        // the turn ran: move the cursor up past them, erase down, and write
        // the transcript directly below the user's command (DC-019 polish).
        let cursor_row = self.cursor_viewport_row();
        let up = self.rows_to_erase_above(cursor_row);
        let mut commit = String::new();
        if up > 0 {
            commit.push_str(&format!("\x1b[{up}A"));
        }
        commit.push_str("\r\x1b[J"); // column 0, then erase everything below
        commit.push_str(&body.join("\r\n"));
        self.state.feed(commit.as_bytes());

        // bash executes the empty line and prints a fresh prompt below the
        // transcript (validated: it writes sequentially at the real cursor).
        //
        // The lane owns the text (task 110, DC-095): while a turn runs every
        // key goes to the lane and never to readline, so the shell's line is
        // empty here and `\r\x1b[J` + `\n` are exactly as safe as they were
        // before the lane existed. The mirror is Basher's model of that line;
        // when it holds text the erase could destroy a live line, so the
        // newline is skipped (defence in depth) and a debug build says so.
        let mirror = self.watcher.line().to_owned();
        if mirror.is_empty() {
            let _ = self.pty.writer().write(b"\n");
        } else {
            crate::trace::log(format!(
                "commit: the mirror line is not empty ({} chars) — the trailing newline is skipped",
                mirror.chars().count()
            ));
            debug_assert!(
                mirror.is_empty(),
                "the mirror line is not empty at commit: {mirror:?}"
            );
        }

        // The shell is now at a fresh, empty line. Re-arm the builtin mirror
        // unconditionally: keys pressed while the turn or a choice owned the
        // keyboard (Esc, arrows, Ctrl+C, ...) disarm it, and a disarmed
        // mirror would leak the next `:settings` to bash (the post-turn
        // `bash: :settings: command not found` defect).
        self.watcher.rearm_at_prompt();

        // The shell redraws its prompt right now: freeze the AI-mode prompt
        // capture for a short window so a mid-redraw row (a partially erased
        // `khas hayar@host:~ $`) can never become the painted prompt. The
        // pre-turn prompt stays correct (the shell received no input).
        self.ai_prompt_frozen_until = Some(Instant::now() + PROMPT_FREEZE);
        self.prompt_capture.pause();
    }

    /// The shell cursor's screen row (viewport-relative), or 0 when it cannot
    /// be mapped.
    fn cursor_viewport_row(&mut self) -> usize {
        let term = self.state.term();
        let offset = term.grid().display_offset();
        let cursor_point = term.renderable_content().cursor.point;
        alacritty_terminal::term::point_to_viewport(offset, cursor_point)
            .map(|viewport| viewport.line)
            .unwrap_or(0)
    }

    /// Whether a viewport row is blank (every cell is a space).
    fn is_blank_viewport_row(&mut self, viewport_row: usize) -> bool {
        let term = self.state.term();
        let offset = term.grid().display_offset();
        for indexed in term.renderable_content().display_iter {
            if let Some(viewport) =
                alacritty_terminal::term::point_to_viewport(offset, indexed.point)
            {
                if viewport.line == viewport_row && indexed.cell.c != ' ' {
                    return false;
                }
            }
        }
        true
    }

    /// How many rows to move the cursor up before committing: the blank rows
    /// directly above the prompt. The shell's stray `command not found`
    /// newline and the prompt row are erased together; the user's command (the
    /// first non-blank row above) is never touched.
    fn rows_to_erase_above(&mut self, cursor_row: usize) -> usize {
        let mut up = 0;
        let mut row = cursor_row;
        while row > 0 && self.is_blank_viewport_row(row - 1) {
            up += 1;
            row -= 1;
        }
        up
    }

    /// Persist the current sticky conversation to the sessions directory
    /// (phase I). Best-effort: a missing config dir or a failed write only
    /// logs a warning and never crashes.
    fn persist_conversation(&self) {
        let Some(session) = &self.ai else {
            return;
        };
        let cwd = self.pty.cwd().map(|p| p.to_string_lossy().into_owned());
        let record = crate::ai::persistence::record_from_state(
            &session.state,
            &session.started_at,
            &self.config.llm.model,
            session.read_only,
            cwd.as_deref(),
            &session.afk_windows,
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

    /// The live approval policy (task 109, DC-096).
    #[must_use]
    fn approval_policy(&self) -> ApprovalPolicy {
        ApprovalPolicy::from_u8(self.policy.load(Ordering::Relaxed))
    }

    /// Whether AUTO is on right now — the single predicate the strip, the
    /// prompt marker and the turn-end announcement all read.
    #[must_use]
    fn go_mode(&self) -> bool {
        self.approval_policy() == ApprovalPolicy::AutoApprove
    }

    /// Store a policy into the live handle (task 109, DC-096). An atomic
    /// store: a running turn's `Agent` picks it up before its next command,
    /// with no lock anywhere.
    fn set_approval_policy(&mut self, policy: ApprovalPolicy) {
        self.policy.store(policy.as_u8(), Ordering::Relaxed);
        self.dirty = true;
    }

    /// Re-seed the live policy from the config (task 109, DC-096): what a
    /// fresh conversation (`:new`) and a restored one (`:resume`) start from,
    /// so neither inherits a previous session's AUTO.
    fn reset_approval_policy(&mut self) {
        let policy = ApprovalPolicy::from(self.config.agent.approval_policy);
        self.policy.store(policy.as_u8(), Ordering::Relaxed);
    }

    /// `:go` (task 109, DC-096, requirement 3): enable AUTO for the session,
    /// behind a confirmation.
    ///
    /// - AI disabled → a notice (there is no agent to run anything).
    /// - AUTO already on → a notice naming `:go off`; nothing changes.
    /// - A confirmation already open → this repeat `:go` is the confirmation.
    /// - Otherwise → open the gate and explain what it means.
    fn request_go(&mut self) {
        // A turn owns the overlay (task 112): the confirmation would be
        // invisible behind the live transcript while its keys still reached
        // the gate. `:go off` stays live — it removes a mode, never adds one.
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-5").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured-go-needs-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.go_mode() {
            self.notice = Some((
                crate::i18n::t("app-auto-is-already-on-go-off-turns").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        match go_request(self.go_mode(), self.go_choice.is_some()) {
            GoRequest::Confirm => self.enable_go(),
            GoRequest::Ask => {
                self.go_choice = Some(GoChoice {
                    prompt: go_choice_line(),
                });
                self.dirty = true;
            }
            // Handled above (the early return keeps the two in step).
            GoRequest::AlreadyOn => {}
        }
    }

    /// `:go off` (task 109, DC-096): back to the config's policy. Also closes
    /// a pending confirmation — the user changed their mind.
    fn disable_go(&mut self) {
        self.go_choice = None;
        if !self.go_mode() {
            self.notice = Some((
                crate::i18n::t("app-auto-is-already-off").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let policy = ApprovalPolicy::from(self.config.agent.approval_policy);
        self.set_approval_policy(policy);
        self.notice = Some((
            crate::i18n::ta(
                "app-auto-off-back-to-commands-ask-again",
                &[("arg1", format!("{}", self.policy_label()))],
            ),
            Instant::now(),
        ));
    }

    /// Flip AUTO on (the confirmation's accept path) and announce it.
    fn enable_go(&mut self) {
        self.go_choice = None;
        self.set_approval_policy(ApprovalPolicy::AutoApprove);
        self.notice = Some((
            crate::i18n::t("app-auto-on-the-assistant-runs-its-commands").to_owned(),
            Instant::now(),
        ));
    }

    /// The human-readable name of the live policy, for the `:go off` notice
    /// and the `:trust` report. Plain English like every other notice and
    /// strip banner in the app (the catalogue covers the settings panel and
    /// the palette).
    #[must_use]
    fn policy_label(&self) -> String {
        match self.approval_policy() {
            ApprovalPolicy::ConfirmRiskyOnly => crate::i18n::t("app-confirm-risky").to_owned(),
            ApprovalPolicy::ConfirmAll => crate::i18n::t("app-confirm-all").to_owned(),
            ApprovalPolicy::AutoApprove => "auto".to_owned(),
        }
    }

    /// Resolve the open `:go` confirmation with a key press (task 109,
    /// DC-096): `y` accepts, `n`/`N`/`Esc` cancels with a notice. Returns
    /// whether the key was the gate's — a `false` means the caller must let
    /// the key through, which is what lets a repeat `:go` confirm.
    fn handle_go_choice_key(&mut self, key: KeyEvent) -> bool {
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

    /// Toggle AFK mode (task 025, DC-030) via `:afk`.    ///
    /// AFK is an approval-policy overlay: while it is on, read-only commands
    /// auto-run and every other command is gated (the trust prefixes still
    /// auto-approve; the hard-deny set always asks). It never changes the
    /// conversation's semantics (DC-021), never overrides read-only mode
    /// (DC-017), and never touches the AI-off shell path.
    ///
    /// Semantics:
    /// - AI disabled → a notice, the flag is untouched.
    /// - A running turn owns the flag: `:afk` mid-turn is refused — the
    ///   turn's end (natural, Esc, or error) always exits AFK, so Esc is
    ///   the early-exit path.
    /// - Toggling opens (or closes) an AFK window on the sticky session;
    ///   with no conversation the flag is armed and inert until the first
    ///   turn starts (the window then opens at turn start).
    fn toggle_afk(&mut self) {
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured-afk-needs-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-afk-rides-the-running-turn-press-esc").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        self.afk = !self.afk;
        if let Some(session) = &mut self.ai {
            session.afk = self.afk;
            if self.afk {
                session.afk_windows.push(crate::ai::session::AfkWindow {
                    entered: now,
                    exited: None,
                });
            } else if let Some(open) = session
                .afk_windows
                .iter_mut()
                .rev()
                .find(|window| window.exited.is_none())
            {
                open.exited = Some(now);
            }
        }
        self.notice = Some((
            if self.afk {
                crate::i18n::t("app-afk-on-read-only-commands-auto-run").to_owned()
            } else {
                crate::i18n::t("app-afk-off").to_owned()
            },
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Start a fresh conversation (task 034, DC-033) via `:new`: the
    /// explicit reset that replaces the real-command expiry DC-016 had.
    ///
    /// Semantics:
    /// - AI disabled → a notice, nothing to reset.
    /// - A running turn owns the keyboard: `:new` mid-turn is refused —
    ///   Esc stops the turn, then `:new` works.
    /// - With a conversation: it is persisted first (so `:resume` can find
    ///   it), then the sticky session, its context gauge, the pending line,
    ///   and the shell log are cleared — the next turn starts fresh.
    /// - Without one: a notice that there is nothing to clear.
    fn start_new_conversation(&mut self) {
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                crate::i18n::t("app-ai-is-not-configured-new-needs-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.turn.is_some() {
            self.notice = Some((
                crate::i18n::t("app-a-turn-is-running-press-esc-to").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.ai.is_none() {
            self.notice = Some((
                crate::i18n::t("app-no-conversation-to-clear-the-next-turn").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.persist_conversation();
        self.ai = None;
        self.context_usage = None;
        self.pending = PendingLine::new();
        self.shell_log.clear();
        self.notice = Some((
            crate::i18n::t("app-new-conversation-started-the-old-one-is").to_owned(),
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Render the current session as a Markdown transcript (task 024) and
    /// write it to `~/basher-session-<timestamp>.md` (`clip == false`) or
    /// to the clipboard via an OSC 52 escape on the app's own stdout
    /// (`clip == true`). The live conversation is exported when one is
    /// active, otherwise the most recent persisted record; the journal
    /// lines of this launch are interleaved chronologically (with it). The
    /// export never carries privacy-redacted contents (DC-024). The result
    /// is reported as a notice.
    fn export_session(&mut self, clip: bool) {
        let source = match &self.ai {
            Some(session) => Some(crate::export::ExportSource::from_state(
                &session.state,
                &session.started_at,
                &self.config.llm.model,
                session.read_only,
            )),
            None => crate::ai::persistence::sessions_dir()
                .and_then(|dir| crate::ai::persistence::load_latest(&dir))
                .map(|record| crate::export::ExportSource::from_record(&record)),
        };
        let Some(source) = source else {
            self.notice = Some((
                crate::i18n::t("app-no-session-to-export-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };

        // The journal of this launch: the human shell lines that interleave
        // with the transcript (empty when journaling is off — the export is
        // then the AI turns only).
        let journal = crate::journal::get()
            .map(|j| j.read_records_for(j.session()))
            .unwrap_or_default();

        let markdown = crate::export::transcript_markdown(&source, &journal);

        if clip {
            self.notice = Some((
                match write_clipboard(&markdown) {
                    Ok(()) => crate::i18n::ta(
                        "app-exported-line-s-to-the-clipboard",
                        &[("arg1", format!("{}", markdown.lines().count()))],
                    ),
                    Err(err) => err,
                },
                Instant::now(),
            ));
        } else {
            let Some(path) = crate::export::export_path(chrono::Local::now()) else {
                self.notice = Some((
                    crate::i18n::t("app-export-failed-no-home-directory").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
                return;
            };
            self.notice = Some((
                match crate::export::write_file(&path, &markdown) {
                    Ok(()) => crate::i18n::ta(
                        "app-exported-to",
                        &[("arg1", format!("{}", path.display()))],
                    ),
                    Err(err) => {
                        crate::i18n::ta("app-export-failed-err", &[("err", format!("{err}"))])
                    }
                },
                Instant::now(),
            ));
        }
        self.dirty = true;
    }

    /// Draw the terminal grid (below the HUD) plus the HUD row, and position
    /// the hardware cursor at the shell's cursor. While a turn is running, the
    /// AI transcript is drawn inline — plain lines directly below the shell's
    /// cursor (DC-019) — in the same view.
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

    fn draw(&mut self) -> Result<(), AppError> {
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

        // The `> Reasoning…` markers' absolute screen rows (DC-060): stored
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

    /// Open the scrollable reply overlay (BR-017) with a `:`-command's listing.
    /// Replaces the one-line notice for `:notes`/`:memory`/`:skills`: the reply
    /// stays until Esc and can be scrolled, so a long listing is readable.
    fn open_info(&mut self, lines: Vec<String>) {
        self.info_view = Some(InfoView {
            text: lines.join("\n"),
            scroll: 0,
        });
        self.dirty = true;
    }

    /// The reply overlay's keys (BR-017): Esc/q close, ↑/↓ (or k/j) scroll a
    /// line, PageUp/PageDown a page, Home/End jump to the ends. It owns the
    /// keyboard like the other pickers; nothing reaches the shell.
    fn handle_info_key(&mut self, key: KeyEvent) {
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

    /// Open the command palette (task 046). A no-op while another modal
    /// picker owns the overlay (they would fight for the same rows).
    fn open_palette(&mut self) {
        if self.history_view.is_some()
            || self.undo_view.is_some()
            || self.resume_view.is_some()
            || self.info_view.is_some()
        {
            return;
        }
        // Task 086 (DC-073): an open approval owns the screen — the palette
        // paints over the transcript's last rows, where the `y/N` gate and its
        // command are drawn, and a hidden gate must never be possible. A turn
        // *without* an approval is fine: the palette opens above it, the turn
        // keeps running, and the strip keeps saying so.
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
        {
            self.notice = Some((
                crate::i18n::t("app-answer-the-approval-first-y-n-d-2").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.palette = Some(crate::input::palette::Palette::new());
        // Task 089 (DC-076): the palette opens *over* a running turn, so the
        // turn must not vanish from the screen with it. The turn moves to the
        // side panel — opened here, but not focused (the palette owns the
        // keyboard) — and stays there until it finishes (or the user closes
        // the panel, which pops it back inline). A parked panel is not an
        // app's split, so `end_turn` keeps the conversation in it.
        if self.turn.is_some() && !self.panel_open {
            match self.open_panel() {
                Ok(()) => {
                    self.panel_focus = PaneFocus::App;
                    self.notice = Some((
                        crate::i18n::ta(
                            "app-the-turn-moved-to-the-side-panel",
                            &[("arg1", format!("{}", input::Chord::Panel.label()))],
                        ),
                        Instant::now(),
                    ));
                }
                Err(err) => {
                    eprintln!("warning: could not park the turn in the side panel: {err}");
                }
            }
        }
        self.dirty = true;
    }

    /// The palette's keys: type to filter, ↑/↓ (or Tab) to move, Enter runs
    /// the selected command, Esc closes.
    fn handle_palette_key(&mut self, key: KeyEvent) {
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

    /// Run the palette's selected row: a typed command goes through the same
    /// dispatch the prompt uses. A key binding only closes the palette — the
    /// user presses the key themselves; the palette must never fake input.
    fn run_palette_selection(&mut self) {
        let command = self
            .palette
            .as_ref()
            .and_then(|p| p.selected())
            .and_then(|e| e.command);
        self.palette = None;
        self.dirty = true;
        if let Some(builtin) = builtins::parse_line(command.unwrap_or_default()) {
            self.apply_builtin(builtin);
        }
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
    fn capture_overlay(&mut self) -> Option<(Vec<Line<'static>>, Rect)> {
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
                    .flat_map(|line| wrap_head_line(head_line_to_line(&line), HEAD_INDENT, width))
                    .collect();
            // The offer (task 110, DC-095): a stop, a denial or an error keeps
            // the queue in the user's hands, and this line says which keys.
            if !queued.is_empty() {
                lines.extend(wrap_head_line(
                    Line::styled(queue_offer_line(queued.len()), auto_tag_style()),
                    HEAD_INDENT,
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
            render_width,
            (!window.table_maxima.is_empty()).then_some(window.table_maxima.as_slice()),
        );
        let mut answer_lines = crate::ai::markdown::to_ratatui_lines(&answer_md, render_width);
        // The preamble is context, never answer: its rows are dropped, so the
        // visible tail stays row-for-row the committed one (DC-045).
        answer_lines.drain(..window.preamble_lines.min(answer_lines.len()));
        lines.extend(crate::ai::markdown::indent_ratatui_lines(answer_lines));
        crate::trace::micros("overlay answer", answer_at.elapsed());
        if let Some(tail) = tail_line(error).or_else(|| stopped_line(turn.reason.as_ref())) {
            lines.extend(wrap_head_line(head_line_to_line(&tail), HEAD_INDENT, width));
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
        debug_assert_fit(width, "overlay", &lines);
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

    /// Render the "shell exited" screen and wait for a key to quit.
    fn show_shell_exited(&mut self) -> Result<(), AppError> {
        let drawn = self.terminal.draw(|f| {
            f.buffer_mut().reset();
            // Dark background so the message is readable on any parent
            // terminal profile (the old version could paint white-on-white).
            let area = f.area();
            f.buffer_mut()
                .set_style(area, Style::default().bg(theme::bg()));
            let msg = Line::styled(
                crate::i18n::t("app-shell-exited-press-any-key-to-quit"),
                Style::default().fg(Color::Yellow).bg(theme::bg()).bold(),
            );
            let block = Block::default()
                .borders(Borders::ALL)
                .style(Style::default().bg(theme::bg()));
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(
                ratatui::widgets::Paragraph::new(msg).alignment(Alignment::Center),
                inner,
            );
        });
        if let Err(err) = drawn {
            // The driving terminal can vanish while the box is up: there is
            // nobody to show it to (and nothing left to draw into).
            if liveness::lost() {
                return Ok(());
            }
            return Err(AppError::Io(err));
        }

        // Wait for a key to quit — but only while someone can still press
        // one. A driverless Basher must not wait here (and crossterm's poll
        // never returns once the tty is gone: see [`liveness`]).
        while !liveness::lost() {
            match liveness::wait(SHELL_EXITED_POLL, None) {
                Ok(InputWait::Event(_)) | Ok(InputWait::Lost) | Err(_) => break,
                Ok(InputWait::Timeout) | Ok(InputWait::Wake) => {}
            }
        }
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
        if let Some(mut turn) = self.turn.take() {
            // Ask the loop to stop; the agent thread ends on its own (the
            // flag is checked between rounds and before each tool).
            turn.stop.store(true, Ordering::Relaxed);
            let _ = turn.thread.join();
            if let Ok(outcome) = turn.state_rx.try_recv() {
                // AFK (task 025, DC-030): quitting mid-turn exits AFK the
                // same way a turn's end does (the open window is closed).
                if turn.afk {
                    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                    for window in turn.afk_windows.iter_mut().rev() {
                        if window.exited.is_none() {
                            window.exited = Some(now);
                            break;
                        }
                    }
                    self.afk = false;
                }
                self.ai = Some(AiSession {
                    state: outcome.state,
                    read_only: turn.read_only,
                    policy: turn.policy,
                    started_at: turn.started_at,
                    trust: turn.trust,
                    afk: false,
                    afk_windows: turn.afk_windows,
                });
                self.persist_conversation();
            }
        }
        self.gate_sender = None;
        if let Some(sidecar) = &self.sidecar {
            sidecar.terminate();
        }
        // The managed web-search instance dies with Basher (DC-037): the
        // owner's rule is that both services are Basher's, not the user's.
        if let Some(searxng) = &self.searxng {
            searxng.terminate();
        }
        // The managed local model dies with Basher (DC-053).
        if let Some(llama) = &self.llama {
            llama.terminate();
        }
        if let Err(err) = self.pty.kill() {
            eprintln!("warning: failed to kill PTY child: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::widgets::Widget;

    fn mouse_event(kind: MouseEventKind, row: u16, mods: KeyModifiers) -> MouseEvent {
        MouseEvent {
            kind,
            column: 10,
            row,
            modifiers: mods,
        }
    }

    /// The full htop/nano/vim mouse setup: click + drag + motion + SGR.
    fn tracking() -> TermMode {
        TermMode::MOUSE_REPORT_CLICK
            | TermMode::MOUSE_DRAG
            | TermMode::MOUSE_MOTION
            | TermMode::SGR_MOUSE
    }

    /// Task 111 (DC-094): a running command for the cancel-table tests.
    fn running_command(process_id: &str, command: &str) -> RunningCommand {
        RunningCommand {
            call_id: format!("call-{process_id}"),
            process_id: process_id.to_owned(),
            command: command.to_owned(),
            started_at: Instant::now(),
        }
    }

    /// The Esc table (DC-094), as a decision function: a running command
    /// makes the stop key a cancel; a cancel in flight escalates to
    /// `SIGKILL`; with nothing running the key is the plain stop (a late
    /// cancel is a no-op).
    #[test]
    fn the_stop_key_verb_is_the_esc_table() {
        assert_eq!(stop_key_verb(false, false), StopVerb::Stop);
        assert_eq!(stop_key_verb(false, true), StopVerb::Stop);
        assert_eq!(
            stop_key_verb(true, false),
            StopVerb::Cancel { force: false }
        );
        assert_eq!(stop_key_verb(true, true), StopVerb::Cancel { force: true });
    }

    /// The kill plan is pid-matched and idempotent: a command that already
    /// finished is not in `running`, so it is never killed; a second press
    /// escalates the SIGTERM'd pids to `SIGKILL`; and a pid never receives
    /// the same signal twice.
    #[test]
    fn the_kill_plan_never_kills_twice_and_skips_finished_pids() {
        let running = vec![
            running_command("p-1", "sleep 45"),
            running_command("p-2", "make"),
        ];
        let mut state = CancelState::new();
        // First press: SIGTERM for every running pid.
        assert_eq!(
            cancel_kill_plan(&running, &state, false),
            vec![("p-1".to_owned(), false), ("p-2".to_owned(), false)]
        );
        state.terminated.insert("p-1".to_owned());
        state.terminated.insert("p-2".to_owned());
        // Second press (same pass): the plan is empty — no double SIGTERM.
        assert_eq!(
            cancel_kill_plan(&running, &state, false),
            Vec::<(String, bool)>::new()
        );
        // Escalation pass: every pid gets `SIGKILL`…
        assert_eq!(
            cancel_kill_plan(&running, &state, true),
            vec![("p-1".to_owned(), true), ("p-2".to_owned(), true)]
        );
        // …and a pid that was killed is never killed again.
        state.killed.insert("p-1".to_owned());
        assert_eq!(
            cancel_kill_plan(&running, &state, true),
            vec![("p-2".to_owned(), true)]
        );
        // A late cancel: `p-2` finished, so it left `running` — no kill.
        let late = vec![running_command("p-1", "sleep 45")];
        assert_eq!(
            cancel_kill_plan(&late, &state, false),
            Vec::<(String, bool)>::new()
        );
    }

    /// The head shows a running command's pid and elapsed time
    /// (`> ran: sleep 45 (pid p-1, 12s)`), paired by the `run_command`
    /// call id.
    #[test]
    fn the_head_shows_the_running_command_pid_and_elapsed() {
        let mut command = running_command("p-1", "sleep 45");
        command.started_at = Instant::now() - std::time::Duration::from_secs(12);
        let activity = vec![ActivityEntry {
            call_id: "call-p-1".to_owned(),
            display: "ran: sleep 45".to_owned(),
            ok: None,
            auto: false,
            afk_auto: false,
        }];
        let lines = head_lines(
            "do it",
            false,
            &activity,
            &[],
            None,
            std::slice::from_ref(&command),
        );
        let step = lines
            .iter()
            .find(|line| line.text.contains("ran: sleep 45"));
        assert!(step.is_some(), "{lines:?}");
        assert!(
            step.is_some_and(|line| line.text.contains("(pid p-1, 12s)")),
            "{lines:?}"
        );
    }

    /// A finished step whose command has left `running` (the `ToolFinished`
    /// pairing removes it) carries no pid tag.
    #[test]
    fn the_head_shows_no_pid_tag_for_a_finished_step() {
        let activity = vec![ActivityEntry {
            call_id: "call-p-1".to_owned(),
            display: "ran: sleep 45".to_owned(),
            ok: Some(true),
            auto: false,
            afk_auto: false,
        }];
        // A *different* command is running: the finished step's id no
        // longer pairs with anything.
        let other = running_command("p-2", "make");
        let lines = head_lines(
            "do it",
            false,
            &activity,
            &[],
            None,
            std::slice::from_ref(&other),
        );
        let step = lines
            .iter()
            .find(|line| line.text.contains("ran: sleep 45"));
        assert!(
            step.is_some_and(|line| !line.text.contains("(pid ")),
            "{lines:?}"
        );
    }

    #[test]
    fn the_mouse_routes_without_app_tracking() {
        // Today's behavior: the wheel scrolls the viewport, the topbar row
        // is basher's, everything else in the grid is dropped.
        let off = TermMode::NONE;
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(MouseEventKind::ScrollUp, 5, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Viewport
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    5,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Ignore
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(MouseEventKind::Moved, 5, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Ignore
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(MouseEventKind::ScrollUp, 5, KeyModifiers::SHIFT),
                24,
            ),
            MouseRoute::Viewport
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    0,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Topbar
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(MouseEventKind::Moved, 0, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Topbar
        );
        // An encoding bit alone is not tracking: 1006 without 1000/1002/1003
        // must not forward anything.
        assert_eq!(
            route_mouse(
                TermMode::SGR_MOUSE,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    5,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Ignore
        );
    }

    #[test]
    fn the_mouse_routes_with_app_tracking() {
        // Over a tracking app: grid events are forwarded, Shift+wheel is
        // the viewport escape hatch, the topbar row stays basher's.
        let on = tracking();
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollUp, 5, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Forward
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollDown, 5, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Forward
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollUp, 5, KeyModifiers::SHIFT),
                24,
            ),
            MouseRoute::Viewport
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    5,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Forward
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::Moved, 5, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Forward
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    0,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Topbar
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::Moved, 0, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Topbar
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollUp, 0, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Forward
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollUp, 0, KeyModifiers::SHIFT),
                24,
            ),
            MouseRoute::Viewport
        );
    }

    /// DC-060: while a turn runs, only the wheel reaches the app's PTY.
    #[test]
    fn only_the_wheel_forwards_while_a_turn_runs() {
        for kind in [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
            assert!(forwards_to_a_running_turn(kind), "{kind:?}");
        }
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::Drag(MouseButton::Left),
        ] {
            assert!(!forwards_to_a_running_turn(kind), "{kind:?}");
        }
    }

    #[test]
    fn any_tracking_bit_forwards_grid_events() {
        for mode in [
            TermMode::MOUSE_REPORT_CLICK,
            TermMode::MOUSE_DRAG,
            TermMode::MOUSE_MOTION,
        ] {
            assert_eq!(
                route_mouse(
                    mode,
                    &mouse_event(
                        MouseEventKind::Down(MouseButton::Left),
                        5,
                        KeyModifiers::NONE
                    ),
                    24,
                ),
                MouseRoute::Forward,
                "{mode:?}"
            );
        }
    }

    #[test]
    fn the_strip_row_never_forwards() {
        // The bottom row (height - 1) is the read-only status strip (task
        // 016): clicks and hovers are dropped, the wheel keeps scrolling the
        // viewport — even over a mouse-tracking app.
        let on = tracking();
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    23,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Ignore
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::Moved, 23, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Ignore
        );
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(MouseEventKind::ScrollUp, 23, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Viewport
        );
        // Without tracking, the same rows behave as before.
        let off = TermMode::NONE;
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    23,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Ignore
        );
        assert_eq!(
            route_mouse(
                off,
                &mouse_event(MouseEventKind::ScrollDown, 23, KeyModifiers::NONE),
                24,
            ),
            MouseRoute::Viewport
        );
        // The grid row just above the strip is still the app's.
        assert_eq!(
            route_mouse(
                on,
                &mouse_event(
                    MouseEventKind::Down(MouseButton::Left),
                    22,
                    KeyModifiers::NONE
                ),
                24,
            ),
            MouseRoute::Forward
        );
    }

    #[test]
    fn grid_point_maps_only_inside_the_pane() {
        // Task 088 (DC-075): the pointer is translated relative to the pane
        // (the chrome rows and the panel's origin are subtracted by the
        // caller); anything outside is not a grid cell at all.
        let area = Rect::new(0, 3, 10, 5);
        let at = |column: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(grid_point(area, &at(0, 3)), Some((0, 0)), "top-left cell");
        assert_eq!(
            grid_point(area, &at(9, 7)),
            Some((4, 9)),
            "bottom-right cell"
        );
        assert_eq!(
            grid_point(area, &at(10, 7)),
            None,
            "one past the right edge"
        );
        assert_eq!(grid_point(area, &at(0, 2)), None, "the row above");
        assert_eq!(grid_point(area, &at(0, 8)), None, "the row below");
    }

    #[test]
    fn only_the_left_buttons_three_events_are_a_selection_gesture() {
        assert!(is_selection_gesture(MouseEventKind::Down(
            MouseButton::Left
        )));
        assert!(is_selection_gesture(MouseEventKind::Drag(
            MouseButton::Left
        )));
        assert!(is_selection_gesture(MouseEventKind::Up(MouseButton::Left)));
        assert!(!is_selection_gesture(MouseEventKind::Down(
            MouseButton::Right
        )));
        assert!(!is_selection_gesture(MouseEventKind::Moved));
        assert!(!is_selection_gesture(MouseEventKind::ScrollUp));
        assert!(!is_selection_gesture(MouseEventKind::ScrollDown));
    }

    fn ai_row_text(spans: &[Span<'static>]) -> String {
        spans
            .iter()
            .map(|span| span.content.as_ref().to_owned())
            .collect()
    }

    /// The style of the row cell at column `col` (the spans are laid out
    /// left to right).
    fn ai_row_style_at(spans: &[Span<'static>], col: usize) -> Option<Style> {
        let mut x = 0usize;
        for span in spans {
            let len = span.content.chars().count();
            if col >= x && col < x + len {
                return Some(span.style);
            }
            x += len;
        }
        None
    }

    #[test]
    fn the_ai_row_shows_prefix_prompt_and_buffer() {
        let (lines, cursor) = compose_ai_rows("PROMPT> ", "hi", 2, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) PROMPT> hi ");
        // The cursor is at the end: the trailing (reverse) space cell.
        assert_eq!(cursor, (0, 12 + 8 + 2));
        assert!(ai_row_style_at(&lines[0], cursor.1)
            .expect("cursor cell")
            .add_modifier
            .contains(Modifier::REVERSED));
    }

    #[test]
    fn the_ai_row_cursor_char_is_reversed() {
        let (lines, cursor) = compose_ai_rows("P> ", "abc", 1, 80, 10);
        assert_eq!(cursor, (0, 12 + 3 + 1));
        let style = ai_row_style_at(&lines[0], cursor.1).expect("cursor cell");
        assert!(style.add_modifier.contains(Modifier::REVERSED));
        // The neighboring cells are not reversed.
        assert!(!ai_row_style_at(&lines[0], cursor.1 - 1)
            .expect("cell")
            .add_modifier
            .contains(Modifier::REVERSED));
    }

    #[test]
    fn the_ai_row_prefix_is_dim_red() {
        let (lines, _) = compose_ai_rows("P> ", "", 0, 80, 10);
        let style = ai_row_style_at(&lines[0], 0).expect("prefix cell");
        assert_eq!(style.fg, Some(theme::ansi(1)));
        assert!(style.add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn the_ai_row_keeps_exactly_one_space_after_the_prompt() {
        // A prompt without a trailing space gets exactly one space before the
        // input (the last cell is the reverse cursor cell at the buffer end)…
        let (lines, _) = compose_ai_rows("P>", "hi", 2, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) P> hi ");
        // …and a prompt with trailing spaces is collapsed to the same row.
        let (lines, _) = compose_ai_rows("P>   ", "hi", 2, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) P> hi ");
        // The space sits between the prompt and the buffer, not at the cursor.
        let (lines, cursor) = compose_ai_rows("P>", "hi", 1, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) P> hi");
        assert_eq!(cursor, (0, 12 + 3 + 1));
    }

    #[test]
    fn the_ai_row_has_no_extra_space_after_an_empty_prompt() {
        let (lines, _) = compose_ai_rows("", "hi", 0, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) hi");
    }

    #[test]
    fn the_ai_row_strips_ansi_and_osc_from_the_prompt() {
        // SGR styling and OSC sequences must not leak into the visible row —
        // the prompt renders in one uniform default foreground.
        let (lines, _) = compose_ai_rows("a\x1b[1;32mb\x1b]0;title\x07c", "x", 1, 80, 10);
        assert_eq!(ai_row_text(&lines[0]), "(AI active) abc x ");
    }

    #[test]
    fn the_ai_row_never_loses_the_cursor_cell() {
        let buffer: String = (0..20).map(|i| char::from(b'a' + i as u8)).collect();
        for cursor in 0..=20 {
            let (lines, caret) = compose_ai_rows("P> ", &buffer, cursor, 24, 10);
            // Every row (first and wrapped) fits the width…
            for line in &lines {
                let text = ai_row_text(line);
                assert!(
                    text.chars().count() <= 24,
                    "cursor {cursor}: row wider than the area: {text}"
                );
            }
            // …and the caret is on its own row, inside the width.
            let (row, col) = caret;
            assert!(col < 24, "cursor {cursor}: column {col} outside the row");
            let text = ai_row_text(&lines[row]);
            let style = ai_row_style_at(&lines[row], col)
                .unwrap_or_else(|| panic!("cursor {cursor}: no cell at column {col} in {text:?}"));
            assert!(
                style.add_modifier.contains(Modifier::REVERSED),
                "cursor {cursor}: the cursor cell is not visible in {text:?}"
            );
        }
    }

    #[test]
    fn the_ai_row_windows_the_buffer_around_the_cursor() {
        let buffer: String = (0..20).map(|i| char::from(b'a' + i as u8)).collect();
        // max_rows = 1: only the caret's row is visible, aligned under the
        // editor's start column (the prompt lives on the true first row).
        let (lines, caret) = compose_ai_rows("P> ", &buffer, 15, 24, 1);
        assert_eq!(lines.len(), 1);
        let text = ai_row_text(&lines[0]);
        // The full layout is [0..9), [9..20) (first row 9 cells: 24 - 12
        // prefix - 3 "P> "); the caret (char 15) sits in the second run, so
        // the single visible row is 12 spaces + "jklmnopqrst".
        assert_eq!(text, " ".repeat(12) + "jklmnopqrst");
        assert_eq!(caret, (0, 12 + 6));
    }

    #[test]
    fn the_ai_row_survives_degenerate_widths() {
        let (lines, caret) = compose_ai_rows("P> ", "abc", 1, 0, 10);
        // A zero-width area: the single (unpainted) row carries the caret.
        assert_eq!(lines.len(), 1);
        assert_eq!(ai_row_text(&lines[0]), " ");
        assert_eq!(caret, (0, 0));
        let (lines, caret) = compose_ai_rows("P> ", "abc", 1, 13, 10);
        // Only room for the prefix plus the cursor cell.
        assert_eq!(ai_row_text(&lines[0]).chars().count(), 1);
        assert_eq!(caret, (0, 0));
        assert!(ai_row_style_at(&lines[0], 0)
            .expect("cursor cell")
            .add_modifier
            .contains(Modifier::REVERSED));
    }

    #[test]
    fn the_shell_log_caps_at_100_dropping_the_oldest() {
        let mut log = Vec::new();
        for i in 0..105 {
            push_shell_log_entry(&mut log, format!("cmd{i}"));
        }
        assert_eq!(log.len(), SHELL_LOG_MAX);
        assert_eq!(log.first(), Some(&"cmd5".to_owned()));
        assert_eq!(log.last(), Some(&"cmd104".to_owned()));
    }

    fn tool_started(call_id: &str, display: &str) -> AgentEvent {
        AgentEvent::ToolStarted {
            call_id: call_id.to_owned(),
            name: "run_command".to_owned(),
            display: display.to_owned(),
        }
    }

    fn tool_finished(call_id: &str, ok: bool) -> AgentEvent {
        AgentEvent::ToolFinished {
            call_id: call_id.to_owned(),
            name: "run_command".to_owned(),
            ok,
            output: String::new(),
            duration_ms: 400,
        }
    }

    #[test]
    fn terminal_area_clamps_degenerate_sizes() {
        // The function's rule: the chrome owns four rows — the HUD, a gap,
        // the status strip and a gap (task 053 added the two separating rows)
        // — so `rows = height.saturating_sub(4)`; `cols` is the full width.
        // Both axes are then floored at `MIN_GRID_DIM` (2), and nothing is
        // clamped at the top end. Cases are (width, height) -> (expected
        // cols, expected rows).
        let cases = [
            ((0, 0), (2, 2)),         // degenerate pty winsize: fully floored
            ((1, 1), (2, 2)),         // both subtractions underflow, then floored
            ((1, 80), (2, 76)),       // width floored; rows = 80 - 4
            ((3, 24), (3, 20)),       // sane small; rows = 24 - 4
            ((80, 24), (80, 20)),     // typical terminal; rows = 24 - 4
            ((500, 200), (500, 196)), // large: no upper clamp
        ];
        for ((width, height), expected) in cases {
            let (cols, rows) = terminal_area(width, height);
            assert_eq!((cols, rows), expected, "terminal_area({width}, {height})");
            assert!(cols >= MIN_GRID_DIM, "cols {cols} below minimum");
            assert!(rows >= MIN_GRID_DIM, "rows {rows} below minimum");
        }
    }

    #[test]
    fn terminal_area_never_returns_a_sub_minimum_grid() {
        // Exhaustive over the small sizes a degenerate launcher can report: the
        // grid must never see fewer than 2 columns or rows (alacritty panics on
        // a zero-column grid).
        for width in 0..=8u16 {
            for height in 0..=8u16 {
                let (cols, rows) = terminal_area(width, height);
                assert!(
                    cols >= MIN_GRID_DIM && rows >= MIN_GRID_DIM,
                    "terminal_area({width}, {height}) = ({cols}, {rows})"
                );
            }
        }
    }

    /// The split geometry (task 058): width 44/79/80/100/200, the panel clamp
    /// [32, 60], the app pane's 40-column floor, one gap column, and the
    /// refusal below 80.
    #[test]
    fn the_panel_split_geometry_is_clamped_and_gapped() {
        let area = |w: u16| Rect::new(0, 2, w, 20);

        // Below 80 columns there is no valid split: the whole area is the
        // app's (mobile case 44 must keep working, with no panel).
        for width in [0u16, 32, 44, 79] {
            assert_eq!(
                panel_width(width),
                None,
                "no panel is allowed at {width} columns"
            );
            let (main, side) = split_areas(area(width));
            assert_eq!(main, area(width), "the app keeps the full area at {width}");
            assert!(side.is_none());
        }

        // 80 is the first width that fits: the panel floors at 32, the app
        // keeps 47, and exactly one column separates them.
        let (main, side) = split_areas(area(80));
        let side = side.expect("the split exists at 80 columns");
        assert_eq!(panel_width(80), Some(32));
        assert_eq!(side.x, main.width + PANEL_GAP_COLS);
        assert_eq!(side.width, 32);
        assert_eq!(main.width, 47);
        assert_eq!(main.width + PANEL_GAP_COLS + side.width, 80);
        assert!(main.width >= MAIN_MIN_COLS);

        // The width is ~38%, clamped to [32, 60]; the app keeps the rest.
        let cases = [(100u16, 38u16), (160, 60), (200, 60)];
        for (width, expected_panel) in cases {
            let (main, side) = split_areas(area(width));
            let side = side.expect("split");
            assert_eq!(side.width, expected_panel, "panel width at {width}");
            assert!((PANEL_MIN_COLS..=PANEL_MAX_COLS).contains(&side.width));
            assert_eq!(side.x, main.width + PANEL_GAP_COLS);
            assert_eq!(main.width + PANEL_GAP_COLS + side.width, width);
            assert!(main.width >= MAIN_MIN_COLS, "app pane at {width}");
            assert_eq!(side.height, 20);
            assert_eq!(side.y, 2);
            assert_eq!(main.x, 0);
        }
    }

    /// A terminal that shrinks from a valid split to a sub-80 width keeps
    /// both minima or refuses the split — it never yields a degenerate pane
    /// (task 058: the resize path closes the panel instead).
    #[test]
    fn the_split_stays_valid_across_a_resize() {
        for width in [80u16, 81, 99, 100, 137, 200] {
            let (main, side) = split_areas(Rect::new(0, 0, width, 20));
            let side = side.expect("split");
            assert!(main.width >= MAIN_MIN_COLS, "main at {width}");
            assert!(
                (PANEL_MIN_COLS..=PANEL_MAX_COLS).contains(&side.width),
                "panel at {width}: {}",
                side.width
            );
            assert_eq!(main.width + PANEL_GAP_COLS + side.width, width);
        }
        // A shrink from a wide split to a sub-80 width refuses the split
        // rather than squeezing a pane under its minimum.
        assert!(panel_width(200).is_some());
        assert!(panel_width(79).is_none());
    }

    /// The panel's prompt rows keep the caret visible (task 058) and never
    /// lose the cursor cell at degenerate widths. The box grows up to three
    /// wrapped rows (defect D) and reports the caret's row.
    #[test]
    fn the_panel_input_line_keeps_the_caret() {
        let (rows, cursor) = panel_input_line("hello", 5, 20, true, PANEL_PROMPT_MAX_ROWS);
        assert_eq!(rows.len(), 1);
        assert_eq!(line_text(&rows[0]), "> hello ");
        assert_eq!(cursor, (7, 0));
        // A caret inside the buffer is a reverse-video cell at its position.
        let (rows, cursor) = panel_input_line("hello", 2, 20, true, PANEL_PROMPT_MAX_ROWS);
        assert_eq!(cursor, (4, 0));
        let styles: Vec<Style> = rows[0].spans.iter().map(|span| span.style).collect();
        assert!(
            styles
                .iter()
                .any(|style| style.add_modifier.contains(Modifier::REVERSED)),
            "the caret must be visible: {styles:?}"
        );
        // A long prompt wraps into up to three rows, each within the width,
        // and the caret's row is reported.
        let buffer = "one two three four five six seven eight nine ten eleven";
        let (rows, cursor) =
            panel_input_line(buffer, buffer.len(), 24, true, PANEL_PROMPT_MAX_ROWS);
        assert_eq!(rows.len(), PANEL_PROMPT_MAX_ROWS, "three rows at most");
        assert!(
            rows.iter().all(|row| line_display_width(row) <= 24),
            "prompt rows must fit: {rows:?}"
        );
        assert_eq!(
            usize::from(cursor.1),
            PANEL_PROMPT_MAX_ROWS - 1,
            "the caret keeps the bottom row"
        );
        assert_eq!(rows[0].spans[0].content.as_ref(), "> ");
        assert_eq!(rows[1].spans[0].content.as_ref(), "  ", "a hanging indent");
        // Degenerate width: still a caret cell, no panic.
        let (rows, _) = panel_input_line("hello", 5, 2, true, PANEL_PROMPT_MAX_ROWS);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].spans.len(), 1);
    }

    /// A composed line list's text with the wrapping whitespace normalized —
    /// how a test asserts "nothing was elided" across rows (DC-091).
    fn flat_text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Task 106, defect A: the one shared head composer wraps the head at
    /// every panel width with a hanging indent, no line exceeds the width, and
    /// no head content is elided — the reported "long lines disappear".
    #[test]
    fn the_head_composer_wraps_at_every_panel_width() {
        let prompt = "please explain why this deployment script keeps failing when the systemd timer runs it on the production host";
        let command = "ran: git commit -m \"fix: the panel wraps long head lines with a hanging indent so nothing is ever clipped\"";
        let note = "the model asked for a longer timeout than the default";
        let steps = activity(&[(command, Some(true))]);
        let notes = vec![note.to_owned()];
        for width in [32usize, 45, 60] {
            let head = TurnHead::static_head(prompt, false, &steps, &notes);
            let (lines, marker) = compose_turn_head(width, &head);
            assert!(marker.is_none(), "no reasoning marker at {width}");
            for line in &lines {
                assert!(
                    line_display_width(line) <= width,
                    "width {width}: {:?}",
                    line_text(line)
                );
            }
            let flat = flat_text(&lines);
            assert!(
                flat.contains(&format!("> {prompt}")),
                "the prompt survives whole at {width}: {flat}"
            );
            assert!(flat.contains(command), "the command survives at {width}");
            assert!(flat.contains(note), "the note survives at {width}");
            // The marker leads row one; continuations align under the text.
            assert_eq!(lines[0].spans[0].content.as_ref(), "> ");
            assert!(
                lines.iter().skip(1).all(|line| {
                    let first = line.spans[0].content.as_ref();
                    first == "  " || first == "> " || first == "· "
                }),
                "every row starts with its marker or the hanging indent"
            );
        }
    }

    /// Task 106, defect A: the card's acceptance case — a ~300-character
    /// approval command is fully readable, character for character.
    #[test]
    fn the_approval_command_is_never_elided() {
        let command = format!(
            "git commit -m \"{}\"",
            "fix the deployment script for the panel renderer "
                .repeat(6)
                .trim()
        );
        assert!(command.chars().count() > 250, "a long command");
        for width in [32usize, 45, 60] {
            let lines = compose_gate_lines(width, &command, &DescribeState::Idle, false);
            for line in &lines {
                assert!(
                    line_display_width(line) <= width,
                    "width {width}: {:?}",
                    line_text(line)
                );
            }
            assert_eq!(
                flat_text(&lines),
                format!("allow? [y/N/d/a] {command}"),
                "the whole command and its marker, nothing dropped, at {width}"
            );
            // The reverse-video base survives the wrap (the gate stays legible).
            assert!(lines[0]
                .spans
                .iter()
                .any(|span| span.style.add_modifier.contains(Modifier::REVERSED)));
        }
        // The describe row rides above the command, also fitted.
        let describe = DescribeState::Ready("commits the staged changes".to_owned());
        let lines = compose_gate_lines(32, &command, &describe, false);
        assert!(line_text(&lines[0]).starts_with("┆ commits"));
        assert!(line_display_width(&lines[0]) <= 32);
    }

    /// Task 108 (DC-093): a deferred gate must not advertise answer keys it
    /// cannot receive — the marker changes and the reverse video goes away.
    #[test]
    fn a_deferred_gate_line_says_it_is_waiting() {
        let answerable = approval_line("rm -rf /tmp/x", false);
        assert!(line_text(&answerable).starts_with(&approval_marker()));
        assert!(answerable
            .spans
            .iter()
            .all(|span| span.style.add_modifier.contains(Modifier::REVERSED)));

        let deferred = approval_line("rm -rf /tmp/x", true);
        let text = line_text(&deferred);
        assert!(
            text.starts_with(&approval_deferred_marker()),
            "the deferred marker: {text:?}"
        );
        assert!(
            !text.contains("[y/N/d/a]"),
            "no keys are advertised: {text:?}"
        );
        assert!(
            text.ends_with("rm -rf /tmp/x"),
            "the command stays: {text:?}"
        );
        assert!(
            deferred
                .spans
                .iter()
                .all(|span| !span.style.add_modifier.contains(Modifier::REVERSED)),
            "a queued prompt is never reverse-video"
        );
    }

    /// A live answer window as the render path builds it (task 125): the text
    /// as given, no context preamble and no table maxima.
    fn window(text: &str) -> crate::ai::markdown::OverlayWindow {
        crate::ai::markdown::OverlayWindow {
            text: text.to_owned(),
            preamble_lines: 0,
            table_maxima: Vec::new(),
            clipped: false,
        }
    }

    /// Task 106, defect B: the compaction note goes at the top of the *live
    /// turn's* body — after the committed history, before the head — not above
    /// all history, and the marker arithmetic still accounts for it.
    #[test]
    fn the_compaction_note_sits_above_the_live_turn_not_above_history() {
        let note = CompactionNote {
            before: 1_000,
            after: 100,
            summary: "a summary of what happened".to_owned(),
            expanded: false,
        };
        let mut lines = vec![Line::from("history one"), Line::from("history two")];
        let turn = LivePanelTurn {
            head: TurnHead::static_head("what happened?", true, &[], &[]),
            answer: window("an answer"),
            answer_truncated: false,
            error: None,
            stopped: false,
            compaction: Some(&note),
            approval: None,
            describe: &DescribeState::Idle,
            deferred: false,
        };
        let marker = push_live_panel_turn(&mut lines, &turn, 40);
        let note_rows = compaction_note_lines(&note, 40).len();
        let text: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(text[0], "history one");
        assert_eq!(text[1], "history two");
        assert!(
            text[2].contains("compacted"),
            "the note leads the live turn: {text:?}"
        );
        assert!(
            text[2 + note_rows].starts_with("> what happened?"),
            "the prompt follows the note: {text:?}"
        );
        // The reasoning marker's row is shifted by the note's rows (the
        // preserved `head_start + pos + note_count` arithmetic).
        assert_eq!(marker, Some(2 + note_rows + 1));
        assert!(text[2 + note_rows + 1].contains("Reasoning"), "{text:?}");
    }

    /// Task 106, defect F: a clipped answer tail carries a visible marker.
    #[test]
    fn a_clipped_answer_tail_says_so() {
        let turn = LivePanelTurn {
            head: TurnHead::static_head("why", false, &[], &[]),
            answer: window("the visible tail"),
            answer_truncated: true,
            error: None,
            stopped: false,
            compaction: None,
            approval: None,
            describe: &DescribeState::Idle,
            deferred: false,
        };
        let mut lines = Vec::new();
        push_live_panel_turn(&mut lines, &turn, 40);
        let text: Vec<String> = lines.iter().map(line_text).collect();
        assert!(
            text.iter().any(|line| line.contains(&truncated_marker())),
            "a truncated tail is announced: {text:?}"
        );
        // A committed turn that lost its head to the 4 000-char cap says so too.
        let committed = PanelTurn {
            input: "why".to_owned(),
            answer: "a tail".to_owned(),
            reasoning: false,
            activity: Vec::new(),
            notes: Vec::new(),
            error: None,
            stopped: false,
            truncated: true,
        };
        let mut lines = Vec::new();
        push_panel_turn(&mut lines, &committed, 40);
        let text: Vec<String> = lines.iter().map(line_text).collect();
        assert!(
            text.iter().any(|line| line.contains(&truncated_marker())),
            "a capped history answer is announced: {text:?}"
        );
    }

    /// Task 106, defect C: the header never wraps and never clips the title —
    /// the context label is shortened (and dropped when there is no room).
    #[test]
    fn the_panel_header_keeps_the_title_and_shortens_the_label() {
        let plain = Style::default();
        for width in [1usize, 8, 12, 14, 16, 20, 30, 45, 60] {
            for lines in [0usize, 1234, 123_456] {
                for app_mode in [false, true] {
                    let header = compose_panel_header(width, app_mode, lines, false, plain, plain);
                    assert!(
                        line_display_width(&header) <= width,
                        "width {width}: {:?}",
                        line_text(&header)
                    );
                }
            }
        }
        let header = compose_panel_header(30, false, 1234, false, plain, plain);
        assert!(line_text(&header).starts_with(&crate::i18n::t("app-ai-side-panel")));
        assert!(
            !line_text(&header).contains("1234 lines"),
            "the full label does not fit 30 columns: {:?}",
            line_text(&header)
        );
        assert!(
            line_text(&header).contains("screen: 1234"),
            "a shortened label keeps the count: {:?}",
            line_text(&header)
        );
        let roomy = compose_panel_header(60, false, 1234, false, plain, plain);
        assert!(line_text(&roomy).contains("screen: 1234 lines"));
        let narrow = compose_panel_header(16, false, 1234, false, plain, plain);
        assert_eq!(line_text(&narrow), "AI · side panel", "title only");
        let app = compose_panel_header(30, true, 0, false, plain, plain);
        assert!(line_text(&app).starts_with(&crate::i18n::t("app-ai-app-mode")));
        // The `↓ new` affordance (defect G) yields cells to the label.
        let with_new = compose_panel_header(30, false, 1234, true, plain, plain);
        assert!(
            line_text(&with_new).ends_with(&crate::i18n::t("app-new")),
            "{:?}",
            line_text(&with_new)
        );
        assert!(line_display_width(&with_new) <= 30);
    }

    /// Task 106, defect H: at a degenerate panel height the paint draws only
    /// rows that exist inside the frame — never a body row over the prompt
    /// row, never a prompt over the header, and never content over a border.
    #[test]
    fn the_panel_paint_never_overlaps_at_a_degenerate_height() {
        use ratatui::backend::TestBackend;
        for height in 1u16..=5 {
            let area = Rect::new(0, 0, 32, height);
            let backend = TestBackend::new(32, height);
            let mut terminal = Terminal::new(backend).expect("terminal");
            terminal
                .draw(|f| {
                    paint_panel(
                        f,
                        area,
                        PanelView {
                            header: Line::from("H"),
                            body: (0..5).map(|i| Line::from(format!("b{i}"))).collect(),
                            input: vec![Line::from("> p")],
                            cursor: (2, 0),
                            reasoning_row: None,
                        },
                        false,
                    );
                })
                .expect("draw");
            let buf = terminal.backend().buffer();
            let row = |y: u16| -> String {
                (0..32)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            };
            // The frame's border rows are always drawn and never carry
            // content (a one-row panel shows only the top border).
            assert!(row(0).starts_with('┌'), "top border: {:?}", row(0));
            if height >= 2 {
                assert!(
                    row(height - 1).starts_with('└'),
                    "bottom border: {:?}",
                    row(height - 1)
                );
            }
            let inner_h = height.saturating_sub(2);
            if inner_h >= 1 {
                assert!(row(1).contains('H'), "the header row: {:?}", row(1));
            }
            if inner_h >= 3 {
                assert!(row(2).contains("b0"), "the body row: {:?}", row(2));
            }
            if inner_h >= 2 {
                assert!(
                    row(height - 2).starts_with("│> p"),
                    "the prompt owns the last inner row at height {height}: {:?}",
                    row(height - 2)
                );
                assert!(
                    !row(height - 2).contains('b'),
                    "no body row over the prompt at height {height}"
                );
            }
        }
    }

    /// Task 106, defect I: a selection's columns are display cells, so a drag
    /// over wide characters maps to the right characters.
    #[test]
    fn a_selection_uses_display_cells_for_wide_characters() {
        // Cells: 0-1 `日`, 2-3 `本`, 4 ` `, 5 `a`, 6 `b`.
        let lines = vec![Line::from("日本 ab")];
        assert_eq!(line_display_width(&lines[0]), 7);
        let mut inside = LineSelection::new(0, 1);
        inside.drag_to(0, 1);
        assert_eq!(
            line_selection_text(&lines, inside).as_deref(),
            Some("日"),
            "a click inside a wide character selects the whole character"
        );
        let mut both = LineSelection::new(0, 0);
        both.drag_to(0, 3);
        assert_eq!(line_selection_text(&lines, both).as_deref(), Some("日本"));
        let mut tail = LineSelection::new(0, 5);
        tail.drag_to(0, 6);
        assert_eq!(line_selection_text(&lines, tail).as_deref(), Some("ab"));
        // The highlight covers exactly those characters.
        let selected = selected_line(&lines[0], 0, 4);
        let text: String = selected
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "日本 ab");
        assert!(selected
            .spans
            .iter()
            .any(|span| span.style.add_modifier.contains(Modifier::REVERSED)));
    }

    /// The panel's transcript uses the inline path's renderer (task 058): the
    /// user's prompt leads, and the answer's Markdown (headings kept, indented
    /// body) renders through the same walker.
    #[test]
    fn the_panel_renders_a_turn_like_the_inline_path() {
        let turn = PanelTurn {
            input: "what is on screen?".to_owned(),
            answer: "# Title\n\nbody text".to_owned(),
            reasoning: false,
            activity: Vec::new(),
            notes: Vec::new(),
            error: None,
            stopped: false,
            truncated: false,
        };
        let mut lines = Vec::new();
        push_panel_turn(&mut lines, &turn, 60);
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(
            text[0].starts_with("> what is on screen?"),
            "the user's prompt leads: {:?}",
            text.first()
        );
        let joined = text.join("\n");
        assert!(joined.contains("# Title"), "heading marker kept: {joined}");
        assert!(joined.contains("body text"), "answer body: {joined}");
        // The answer is indented like the committed transcript (task 011).
        assert!(
            text.iter().any(|line| line.starts_with("  body")),
            "answer indent missing: {text:?}"
        );
    }

    /// Task 090 (DC-077): the panel's transcript selection — the model, the
    /// window it is painted through, and the text it yields.
    #[test]
    fn a_line_selection_covers_exactly_its_characters() {
        let lines = vec![
            Line::from("alpha bravo"),
            Line::from("charlie delta"),
            Line::from("echo foxtrot"),
        ];
        // A backwards drag from the middle of the second line to the start of
        // the first reads in the same order.
        let mut selection = LineSelection::new(1, 4);
        selection.drag_to(0, 2);
        assert_eq!(selection.range(), ((0, 2), (1, 4)));
        assert_eq!(
            line_selection_text(&lines, selection).as_deref(),
            Some("pha bravo\ncharl"),
            "both ends are inclusive (column 4 is the fifth character)"
        );
        // One line, one range.
        let mut single = LineSelection::new(0, 0);
        single.drag_to(0, 4);
        assert_eq!(
            line_selection_text(&lines, single).as_deref(),
            Some("alpha")
        );
        // Across all three.
        let mut all = LineSelection::new(0, 0);
        all.drag_to(2, 11);
        assert_eq!(
            line_selection_text(&lines, all).as_deref(),
            Some("alpha bravo\ncharlie delta\necho foxtrot")
        );
        // A click that never moved is one character; a selection of nothing
        // but blanks is "nothing selected", like the trailing padding it is.
        let click = LineSelection::new(2, 5);
        assert_eq!(line_selection_text(&lines, click).as_deref(), Some("f"));
        let blank = LineSelection::new(0, 5);
        assert_eq!(line_selection_text(&lines, blank), None, "a lone space");
        let out_of_range = LineSelection::new(9, 0);
        assert_eq!(line_selection_text(&lines, out_of_range), None);
    }

    /// The paint: only the selected characters invert, whatever spans the
    /// renderer made.
    #[test]
    fn a_selected_line_inverts_exactly_its_range() {
        let line = Line::from(vec![
            Span::raw("ab"),
            Span::styled("cd", Style::new().bold()),
            Span::raw("ef"),
        ]);
        let selected = selected_line(&line, 1, 4);
        let parts: Vec<(String, bool)> = selected
            .spans
            .iter()
            .map(|span| {
                (
                    span.content.to_string(),
                    span.style.add_modifier.contains(Modifier::REVERSED),
                )
            })
            .collect();
        assert_eq!(
            parts,
            vec![
                ("a".to_owned(), false),
                ("b".to_owned(), true),
                ("cd".to_owned(), true),
                ("ef".to_owned(), false),
            ],
            "the spans split at the selection's character boundaries"
        );
        // The spanning middle part keeps its own style.
        let styled = selected
            .spans
            .iter()
            .find(|span| span.content == "cd")
            .expect("the styled part survives");
        assert!(styled.style.add_modifier.contains(Modifier::BOLD));
        // An empty range is the line itself.
        assert_eq!(selected_line(&line, 3, 3).spans.len(), line.spans.len());
    }

    /// The window the composer, the mouse and the selection share (task 090):
    /// the tail by default, shifted by the scroll offset, never out of range,
    /// and anchored to a stable bottom while scrolled back (defect G).
    #[test]
    fn the_panel_body_window_is_the_tail_shifted_by_the_scroll() {
        assert_eq!(panel_body_window(10, 4, 0, None), (6, 4), "the newest four");
        assert_eq!(
            panel_body_window(10, 4, 2, Some(10)),
            (4, 4),
            "scrolled up two"
        );
        assert_eq!(
            panel_body_window(10, 4, 99, Some(10)),
            (0, 4),
            "the scroll clamps at the top"
        );
        assert_eq!(
            panel_body_window(3, 4, 0, None),
            (0, 3),
            "short bodies take all"
        );
        assert_eq!(
            panel_body_window(10, 0, 0, None),
            (10, 0),
            "no rows, no window"
        );
        assert_eq!(panel_body_window(0, 4, 0, None), (0, 0), "an empty body");
        // Anchored: output arriving below the viewport does not drag it — the
        // window counts from the bottom as it was when the scroll began.
        assert_eq!(
            panel_body_window(14, 4, 2, Some(10)),
            (4, 4),
            "new lines below do not move the anchored window"
        );
    }

    /// The pointer maps into the body through the same window (task 090).
    #[test]
    fn the_panel_pointer_maps_into_the_body() {
        let area = Rect::new(74, 2, 46, 28);
        let at = |column: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        // The body starts one column and two rows inside the panel's frame
        // (the border, then the header row) and holds `height - 3` rows.
        assert_eq!(panel_body_point(area, &at(75, 4), (0, 25)), Some((0, 0)));
        assert_eq!(panel_body_point(area, &at(80, 5), (0, 25)), Some((1, 5)));
        assert_eq!(
            panel_body_point(area, &at(80, 5), (6, 25)),
            Some((7, 5)),
            "the window's start shifts the body line"
        );
        assert_eq!(
            panel_body_point(area, &at(74, 5), (0, 25)),
            None,
            "the border"
        );
        assert_eq!(
            panel_body_point(area, &at(80, 2), (0, 25)),
            None,
            "the top border"
        );
        assert_eq!(
            panel_body_point(area, &at(80, 3), (0, 25)),
            None,
            "the header"
        );
        assert_eq!(
            panel_body_point(area, &at(80, 29), (0, 25)),
            None,
            "the bottom border"
        );
    }

    /// A failed panel turn keeps its error line last, exactly like the inline
    /// transcript.
    #[test]
    fn the_panel_renders_the_error_line_last() {
        let turn = PanelTurn {
            input: "why".to_owned(),
            answer: String::new(),
            reasoning: false,
            activity: Vec::new(),
            notes: Vec::new(),
            error: Some("boom".to_owned()),
            stopped: false,
            truncated: false,
        };
        let mut lines = Vec::new();
        push_panel_turn(&mut lines, &turn, 40);
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(
            text.iter().any(|line| line == "> error: boom"),
            "error line missing: {text:?}"
        );
    }

    /// Task 086 (DC-073): a stopped panel turn says so too (the panel is where
    /// a parked turn lands, so the marker has to survive there as well).
    #[test]
    fn the_panel_renders_a_stopped_line() {
        let turn = PanelTurn {
            input: "why".to_owned(),
            answer: "half an answer".to_owned(),
            reasoning: false,
            activity: Vec::new(),
            notes: Vec::new(),
            error: None,
            stopped: true,
            truncated: false,
        };
        let mut lines = Vec::new();
        push_panel_turn(&mut lines, &turn, 40);
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(
            text.iter()
                .any(|line| line == &crate::i18n::t("app-stopped")),
            "stopped line missing: {text:?}"
        );
    }

    #[test]
    fn reasoning_deltas_mark_the_turn_and_accumulate_the_text() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ReasoningDelta("a".into()),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ReasoningDelta("b".into()),
        );
        // The reasoning content accumulates (shown when the marker is
        // uncollapsed) but nothing else is touched.
        assert!(reasoning);
        assert_eq!(reasoning_text, "ab");
        assert!(answer.is_empty());
        assert!(activity.is_empty());
        assert!(notes.is_empty());
    }

    #[test]
    fn content_deltas_extend_the_answer_only() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ContentDelta("he".into()),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ContentDelta("llo".into()),
        );
        assert_eq!(answer, "hello");
        assert!(!reasoning);
        assert!(activity.is_empty());
        assert!(notes.is_empty());
    }

    #[test]
    fn tool_start_pushes_a_step_and_finish_completes_it() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_started("c1", "ran: ls -la"),
        );
        assert_eq!(
            activity,
            vec![ActivityEntry {
                call_id: "c1".into(),
                display: "ran: ls -la".into(),
                ok: None,
                auto: false,
                afk_auto: false,
            }]
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_finished("c1", true),
        );
        assert_eq!(activity[0].ok, Some(true));
    }

    #[test]
    fn tool_finish_matches_by_call_id() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_started("c1", "ran: ls"),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_started("c2", "reading src/main.rs"),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_finished("c2", false),
        );
        assert_eq!(activity[0].ok, None);
        assert_eq!(activity[1].ok, Some(false));
    }

    #[test]
    fn notices_are_appended_in_order() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::Notice(crate::i18n::t("app-starting-the-terminal-service").into()),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::Notice("(compressing: 3 messages)".into()),
        );
        assert_eq!(
            notes,
            vec![
                "starting the terminal service…".to_owned(),
                "(compressing: 3 messages)".to_owned(),
            ]
        );
    }

    #[test]
    fn the_activity_list_is_capped() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        for i in 0..(MAX_ACTIVITY + 10) {
            apply_event_to_turn(
                &mut answer,
                &mut context,
                &mut reasoning,
                &mut reasoning_text,
                &mut activity,
                &mut notes,
                &mut compaction,
                tool_started(&format!("c{i}"), &format!("ran: cmd{i}")),
            );
        }
        assert_eq!(activity.len(), MAX_ACTIVITY);
        // The oldest were dropped; the newest survive.
        assert_eq!(activity.last().map(|e| e.call_id.as_str()), Some("c209"));
        assert!(activity.iter().all(|e| e.call_id != "c0"));
    }

    #[test]
    fn approval_and_finished_events_do_not_touch_the_transcript() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ApprovalRequested {
                id: 1,
                command: "rm -rf /".into(),
            },
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::finished(FinishReason::Stopped),
        );
        assert!(answer.is_empty());
        assert!(!reasoning);
        assert!(activity.is_empty());
        assert!(notes.is_empty());
    }

    /// Build activity entries from `(display, ok)` pairs (test helper).
    fn activity(entries: &[(&str, Option<bool>)]) -> Vec<ActivityEntry> {
        entries
            .iter()
            .enumerate()
            .map(|(i, (display, ok))| ActivityEntry {
                call_id: format!("c{i}"),
                display: (*display).to_owned(),
                ok: *ok,
                auto: false,
                afk_auto: false,
            })
            .collect()
    }

    /// Assemble the committed transcript body exactly as `commit_transcript`
    /// does: the plain head, the markdown-rendered answer (ANSI/SGR), and the
    /// error tail.
    fn commit_body(
        reasoning: bool,
        activity: &[ActivityEntry],
        notes: &[String],
        answer: &str,
        reason: Option<&FinishReason>,
    ) -> Vec<String> {
        commit_body_at("", reasoning, activity, notes, answer, reason, 80)
    }

    /// The width-parameterized mirror of `commit_transcript`'s body assembly
    /// (wrap included), for the 44/80-column tests.
    fn commit_body_at(
        prompt: &str,
        reasoning: bool,
        activity: &[ActivityEntry],
        notes: &[String],
        answer: &str,
        reason: Option<&FinishReason>,
        width: usize,
    ) -> Vec<String> {
        let error = error_of(reason);
        // The commit path: no spinner frame (deterministic head).
        let mut body: Vec<String> = head_lines(prompt, reasoning, activity, notes, None, &[])
            .into_iter()
            .map(|line| line.text)
            .collect();
        // Task 011: the answer block is indented, wrapped at the reduced
        // width first (as in `commit_transcript`).
        let indent = crate::ai::markdown::ANSWER_INDENT.chars().count();
        let render_width = width.saturating_sub(indent);
        let md = crate::ai::markdown::parse_with_width(answer, render_width);
        let answer_wrapped: Vec<String> =
            crate::ai::markdown::to_ansi_lines_wrapped(&md, render_width);
        body.extend(crate::ai::markdown::indent_ansi_lines(answer_wrapped));
        if let Some(tail) = tail_line(error).or_else(|| stopped_line(reason)) {
            body.push(tail.text);
        }
        // The final width-driven pass (the commit does this too).
        body.into_iter()
            .flat_map(|line| wrap_ansi_line(&line, width))
            .collect()
    }

    /// Task 011: the committed answer lines carry the indent; the head's
    /// tool-step/reasoning markers and the tail do not.
    #[test]
    fn the_committed_answer_lines_are_indented_and_the_head_is_not() {
        let body = commit_body(
            true,
            &activity(&[("read f", Some(true))]),
            &[],
            "hello\n\n**world**",
            None,
        );
        // Head lines (reasoning marker + tool step) are unindented…
        assert!(
            !body[0].starts_with(' '),
            "head line must not be indented: {:?}",
            body[0]
        );
        for line in body.iter().skip(2).take_while(|l| l.starts_with(' ')) {
            assert!(line.starts_with("  "), "answer line not indented: {line:?}");
        }
        // …and the answer lines are (blank answer lines stay blank).
        let flat: Vec<&str> = body.iter().map(|s| s.as_str()).collect();
        let hello = flat.iter().find(|l| l.contains("hello"));
        let world = flat.iter().find(|l| l.contains("world"));
        assert!(hello.is_some_and(|l| l.starts_with("  hello")), "{flat:?}");
        assert!(
            world.is_some_and(|l| l.starts_with("  ") && !l.contains("**")),
            "{flat:?}"
        );
    }

    #[test]
    fn empty_turn_gives_an_empty_transcript() {
        assert_eq!(commit_body(false, &[], &[], "", None), Vec::<String>::new());
    }

    #[test]
    fn the_reasoning_marker_is_present_iff_reasoning() {
        let lines = commit_body(true, &[], &[], "", None);
        assert_eq!(lines, vec![crate::i18n::t("app-reasoning").to_owned()]);
        assert!(commit_body(false, &[], &[], "", None).is_empty());
    }

    #[test]
    fn tool_lines_carry_their_status_marks() {
        let steps = activity(&[
            ("ran: ls -la", Some(true)),
            ("reading src/main.rs", Some(false)),
            ("ran: pwd", None),
        ]);
        let lines = commit_body(true, &steps, &[], "", None);
        assert_eq!(
            lines,
            vec![
                "> Reasoning…".to_owned(),
                "> ran: ls -la ✓".to_owned(),
                "> reading src/main.rs ✗".to_owned(),
                "> ran: pwd …".to_owned(),
            ]
        );
    }

    #[test]
    fn notices_and_answer_lines_are_included() {
        let notes = vec!["(compressing: 3 messages)".to_owned()];
        let lines = commit_body(false, &[], &notes, "line one\nline two", None);
        // The answer carries the indent; the notice does not. Task 052: a
        // single newline in the source is a CommonMark *soft break*, so the
        // two source lines reflow into one rendered line instead of being
        // chopped (the model's own wrapping must not show up as hard breaks).
        assert_eq!(
            lines,
            vec![
                "· (compressing: 3 messages)".to_owned(),
                "  line one line two".to_owned(),
            ]
        );
        // A blank line still separates paragraphs, and a hard break (two
        // trailing spaces) still breaks.
        let lines = commit_body(false, &[], &[], "one\n\ntwo", None);
        assert_eq!(
            lines,
            vec!["  one".to_owned(), "".to_owned(), "  two".to_owned()]
        );
        let lines = commit_body(false, &[], &[], "one  \ntwo", None);
        assert_eq!(lines, vec!["  one".to_owned(), "  two".to_owned()]);
    }

    #[test]
    fn the_error_line_is_last_on_a_failed_turn() {
        let steps = activity(&[("ran: ls", Some(true))]);
        let notes = vec!["(compressing: 3 messages)".to_owned()];
        let lines = commit_body(
            true,
            &steps,
            &notes,
            "the answer",
            Some(&FinishReason::Error("boom".to_owned())),
        );
        // Task 011: only the answer line is indented.
        assert_eq!(
            lines,
            vec![
                "> Reasoning…".to_owned(),
                "> ran: ls ✓".to_owned(),
                "· (compressing: 3 messages)".to_owned(),
                "  the answer".to_owned(),
                "> error: boom".to_owned(),
            ]
        );
    }

    /// Task 110 (DC-095): the lane's key policy in one table. Enter is always
    /// the lane's and never answers a pending approval; the gate's own answer
    /// keys are never lane text; Tab toggles only an empty lane; every plain
    /// printable and every editing key edits the lane.
    #[test]
    fn the_lane_key_policy_is_the_card_table() {
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Enter submits the lane, approval or not — never the gate.
        assert_eq!(
            lane_key_action(&plain(KeyCode::Enter), true, true),
            LaneKey::Submit
        );
        assert_eq!(
            lane_key_action(&plain(KeyCode::Enter), false, false),
            LaneKey::Submit
        );
        // The gate's own keys, minus Enter.
        for c in ['y', 'Y', 'n', 'N', 'd', 'D', 'a', 'A'] {
            assert_eq!(
                lane_key_action(&plain(KeyCode::Char(c)), true, true),
                LaneKey::Pass,
                "`{c}` answers the approval"
            );
            assert_eq!(
                lane_key_action(&plain(KeyCode::Char(c)), false, true),
                LaneKey::Edit,
                "`{c}` is lane text with no gate up"
            );
        }
        assert_eq!(
            lane_key_action(&plain(KeyCode::Esc), true, true),
            LaneKey::Pass
        );
        assert_eq!(
            lane_key_action(&plain(KeyCode::Esc), false, false),
            LaneKey::Pass,
            "Esc is the stop key, handled after the lane"
        );
        // Tab: the reasoning toggle only while the lane is empty.
        assert_eq!(
            lane_key_action(&plain(KeyCode::Tab), false, true),
            LaneKey::Toggle
        );
        assert_eq!(
            lane_key_action(&plain(KeyCode::Tab), false, false),
            LaneKey::Pass,
            "a non-empty lane keeps Tab"
        );
        // The editor keys.
        for code in [
            KeyCode::Char('g'),
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
        ] {
            assert_eq!(
                lane_key_action(&plain(code), false, true),
                LaneKey::Edit,
                "{code:?} edits the lane"
            );
        }
        // A control chord is never lane text: it is Basher's or readline's.
        assert_eq!(
            lane_key_action(
                &KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                false,
                true
            ),
            LaneKey::Pass,
            "Ctrl+C stays the stop/cancel key"
        );
        assert_eq!(
            lane_key_action(
                &KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                false,
                false
            ),
            LaneKey::Pass
        );
    }

    /// BR-001 (0.19.0): `Ctrl+A` and `Ctrl+E` reach the lane editor — the two
    /// readline chords `is_lane_edit_key` used to reject, which left
    /// `edit_lane`'s home/end arms unreachable. The chords are lane edits,
    /// the arms move the caret, and every other `Ctrl` chord stays Basher's.
    #[test]
    fn ctrl_a_and_ctrl_e_edit_the_lane_and_move_the_caret_br_001() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        // The key classification (the actual defect).
        assert!(is_lane_edit_key(&ctrl('a')));
        assert!(is_lane_edit_key(&ctrl('e')));
        assert_eq!(
            lane_key_action(&ctrl('a'), false, false),
            LaneKey::Edit,
            "Ctrl+A reaches edit_lane while a turn runs"
        );
        assert_eq!(lane_key_action(&ctrl('e'), false, false), LaneKey::Edit);
        // The edit each chord means, and that it moves the caret.
        assert_eq!(lane_edit(&ctrl('a')), Some(LaneEdit::Home));
        assert_eq!(lane_edit(&ctrl('e')), Some(LaneEdit::End));
        let mut editor = AiEditor::new();
        editor.insert_str("git status");
        assert_eq!(editor.cursor(), 10);
        match lane_edit(&ctrl('a')) {
            Some(LaneEdit::Home) => editor.home(),
            other => panic!("Ctrl+A should be Home, got {other:?}"),
        }
        assert_eq!(editor.cursor(), 0, "Ctrl+A is home");
        match lane_edit(&ctrl('e')) {
            Some(LaneEdit::End) => editor.end(),
            other => panic!("Ctrl+E should be End, got {other:?}"),
        }
        assert_eq!(editor.cursor(), 10, "Ctrl+E is end");
        // Every other control chord is still not lane text.
        for c in ['c', 'u', 'w', 'k', 'y', 'q'] {
            assert!(!is_lane_edit_key(&ctrl(c)), "Ctrl+{c} is not lane text");
            assert_eq!(lane_edit(&ctrl(c)), None);
            assert_eq!(lane_key_action(&ctrl(c), false, false), LaneKey::Pass);
        }
        // And the shift form of a letter is still plain lane text.
        assert_eq!(
            lane_edit(&KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some(LaneEdit::Insert('A'))
        );
    }

    /// Task 112 / BR-009: the lane's submit destination. A `:`-line is the
    /// lane's own built-in dispatch and never reaches `intent::route`'s
    /// `Shell` arm (which assumes that dispatch already ran) — the regression
    /// that sent `:settings` to bash, whose `command not found` the 127 seam
    /// then handed to the assistant.
    #[test]
    fn a_lane_builtin_is_dispatched_before_the_router_br_009() {
        let none = |_: &str| false;
        let ctx = input::intent::Context {
            ai_enabled: true,
            after_ai: false,
        };
        assert_eq!(
            lane_submit(":settings", &none, ctx),
            LaneSubmit::Builtin(builtins::Builtin::Settings)
        );
        assert_eq!(
            lane_submit("  :ro  ", &none, ctx),
            LaneSubmit::Builtin(builtins::Builtin::ReadOnly),
            "the parser trims, exactly as the shell prompt's watcher does"
        );
        assert_eq!(
            lane_submit(":nope", &none, ctx),
            LaneSubmit::Builtin(builtins::Builtin::Unknown("nope".to_owned())),
            "an unknown `:`-line is still Basher's: a notice, never chat"
        );
        // Everything else keeps the shared router exactly as before.
        assert_eq!(
            lane_submit("git status", &|word| word == "git", ctx),
            LaneSubmit::Shell { ask: false }
        );
        assert_eq!(
            lane_submit("explain the widget", &none, ctx),
            LaneSubmit::Ai
        );
        // With the assistant off, a non-command line is the shell's — the
        // pre-AI behaviour — and `:`-lines are still built-ins.
        assert_eq!(
            lane_submit(
                "explain the widget",
                &none,
                input::intent::Context {
                    ai_enabled: false,
                    after_ai: false,
                }
            ),
            LaneSubmit::Shell { ask: false }
        );
    }

    /// Task 109 (DC-096), requirement 3: the `:go` confirmation flow — a
    /// first `:go` asks, a repeat `:go` (or a `y`) enables, and a request
    /// while AUTO is already on changes nothing.
    #[test]
    fn the_go_confirmation_flow_is_ask_then_confirm() {
        // First `:go`: no confirmation open, AUTO off → raise the gate.
        assert_eq!(go_request(false, false), GoRequest::Ask);
        // A repeat `:go` while the gate is open *is* the confirmation.
        assert_eq!(go_request(false, true), GoRequest::Confirm);
        // Already on: nothing to do but say so.
        assert_eq!(go_request(true, false), GoRequest::AlreadyOn);
        assert_eq!(go_request(true, true), GoRequest::AlreadyOn);

        // The gate's own keys: only `y` accepts, `n`/Esc declines.
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            go_choice_decision(&plain(KeyCode::Char('y'))),
            Some(ChoiceDecision::Accept)
        );
        assert_eq!(
            go_choice_decision(&plain(KeyCode::Char('Y'))),
            Some(ChoiceDecision::Accept)
        );
        for code in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('N')] {
            assert_eq!(
                go_choice_decision(&plain(code)),
                Some(ChoiceDecision::Decline),
                "{code:?} declines"
            );
        }
        // Every other key is *not* the gate's: it falls through to the normal
        // dispatch, so a repeat `:go` reaches the built-in and confirms, and a
        // stray Enter is the shell's own key (it never enables AUTO).
        for code in [
            KeyCode::Enter,
            KeyCode::Char('x'),
            KeyCode::Char(':'),
            KeyCode::Char('g'),
        ] {
            assert_eq!(
                go_choice_decision(&plain(code)),
                None,
                "{code:?} passes through"
            );
        }
        // The line says what AUTO means and names both escapes.
        let line = go_choice_line();
        assert!(line.contains("AUTO"), "{line}");
        assert!(line.contains("no prompt"), "{line}");
        assert!(line.contains("read-only"), "{line}");
        assert!(line.contains("[y/N]"), "{line}");
    }

    /// Task 109 (DC-096), requirement 4: the prompt marker changes while AUTO
    /// is on — the transcript's first line and the lane line both say so, and
    /// with AUTO off both are byte-for-byte what they were.
    #[test]
    fn the_prompt_marker_changes_while_auto_is_on() {
        let head = TurnHead {
            prompt: "install it",
            reasoning: false,
            activity: &[],
            notes: &[],
            frame: None,
            spinner_pending: false,
            reasoning_stream: "",
            running: &[],
            lane: "git status▌",
            queued: &[],
            go: true,
        };
        let (lines, _) = compose_turn_head(60, &head);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "> ⚡ install it");
        assert_eq!(texts[1], "> ⚡ you: git status▌");

        let head = TurnHead { go: false, ..head };
        let (lines, _) = compose_turn_head(60, &head);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "> install it");
        assert_eq!(texts[1], "> you: git status▌");
    }

    /// Task 109 (DC-096), requirement 4: under AUTO every auto-run step keeps
    /// the head's `auto` mark, and the turn counts them — the number the
    /// end-of-turn line reports.
    #[test]
    fn auto_run_steps_are_tagged_and_counted() {
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: sudo apt install foo".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "installed".into(),
                duration_ms: 1,
            },
            AgentEvent::ToolStarted {
                call_id: "c2".into(),
                name: "run_command".into(),
                display: "ran: sudo systemctl restart nginx".into(),
            },
        ]);
        turn.go = true;
        ready.recv().expect("thread ran");
        let _ = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(turn.auto_ran, 2, "two commands ran with no gate at all");
        assert!(
            turn.activity.iter().all(|step| step.auto),
            "every AUTO step keeps the head's `auto` mark: {:?}",
            turn.activity
        );
        // The head renders the mark the audit trail reads.
        let lines = head_lines("", false, &turn.activity, &[], None, &[]);
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("sudo apt install foo")
                    && line.text.contains(&auto_tag())),
            "{:?}",
            lines.iter().map(|l| &l.text).collect::<Vec<_>>()
        );

        // The same events with AUTO off: no tag, no count — the pre-109
        // rendering, exactly.
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::ToolStarted {
            call_id: "c1".into(),
            name: "run_command".into(),
            display: "ran: sudo apt install foo".into(),
        }]);
        ready.recv().expect("thread ran");
        let _ = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(turn.auto_ran, 0);
        assert!(turn.activity.iter().all(|step| !step.auto));
    }

    /// Task 110 (DC-095): the lane's cursor mark is honest — at the end, in
    /// the middle, and never on an empty lane (which draws nothing at all).
    #[test]
    fn the_lane_mark_sits_where_the_cursor_is() {
        assert_eq!(lane_display("", 0), "");
        assert_eq!(lane_display("git status", 10), "git status▌");
        assert_eq!(lane_display("git status", 0), "▌git status");
        assert_eq!(lane_display("git status", 3), "git▌ status");
        // A cursor past the end (a stale index) still marks the end.
        assert_eq!(lane_display("ab", 9), "ab▌");
    }

    /// Task 110 (DC-095): the queue is FIFO and capped. The cap is the whole
    /// point — the lane says so instead of dropping the user's text.
    #[test]
    fn the_queue_is_fifo_and_capped() {
        let mut lane = HumanLane::default();
        assert!(!lane.is_active());
        for i in 0..QUEUE_MAX {
            assert!(lane.push(format!("prompt {i}")), "line {i} fits");
        }
        assert!(!lane.push("one too many".to_owned()), "the cap refuses");
        assert_eq!(lane.queue.len(), QUEUE_MAX);
        assert!(lane.is_active());
        // FIFO: the first line in is the first line out.
        assert_eq!(lane.pop().as_deref(), Some("prompt 0"));
        assert_eq!(lane.pop().as_deref(), Some("prompt 1"));
        // A slot freed by the drain takes the next line.
        assert!(lane.push("after the drain".to_owned()));
        assert_eq!(
            lane.queue.back().map(String::as_str),
            Some("after the drain")
        );
        while lane.pop().is_some() {}
        assert!(!lane.is_active(), "an empty lane is inactive again");
    }

    /// Task 110 (DC-095): the drain rule — a clean end hands the next prompt
    /// over; a stop, a denial or an error keeps the queue and offers it.
    #[test]
    fn the_drain_rule_keeps_the_queue_after_a_failure() {
        assert!(should_drain_queue(false, 2, false, false));
        assert!(
            !should_drain_queue(true, 2, false, false),
            "a failure keeps it"
        );
        assert!(
            !should_drain_queue(false, 0, false, false),
            "nothing to drain"
        );
        assert!(
            !should_drain_queue(false, 2, false, true),
            "never pre-empt a running turn"
        );
        assert!(
            !should_drain_queue(false, 2, true, false),
            "a quitting app drains nothing"
        );
    }

    /// Task 110 (DC-095): the offer names the keys the queue answers to, and
    /// reads correctly for one line and for several.
    #[test]
    fn the_queue_offer_names_its_keys() {
        assert_eq!(
            queue_offer_line(1),
            "· 1 queued — Enter runs the next, Esc drops it"
        );
        assert_eq!(
            queue_offer_line(2),
            "· 2 queued — Enter runs the next, Esc drops them"
        );
    }

    /// Task 110 (DC-095), requirement 9: the composer renders the lane under
    /// the prompt and the queue under the lane, and both are the user's own
    /// text — wrapped, never elided.
    #[test]
    fn the_composer_paints_the_lane_under_the_prompt() {
        let head = TurnHead {
            prompt: "install the toolchain and make the build pass",
            reasoning: true,
            activity: &[],
            notes: &[],
            frame: None,
            spinner_pending: false,
            reasoning_stream: "",
            running: &[],
            lane: "git status▌",
            queued: &["now explain that".to_owned(), "and that too".to_owned()],
            go: false,
        };
        let (lines, marker) = compose_turn_head(60, &head);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "> install the toolchain and make the build pass");
        assert_eq!(texts[1], "> you: git status▌");
        assert_eq!(texts[2], "> queued: now explain that");
        assert_eq!(texts[3], "> queued: and that too");
        assert_eq!(texts[4], "> Reasoning…");
        // The marker's row follows the four extra lines.
        assert_eq!(marker, Some(4));
        // Wrapping, not eliding (requirement 9): a long line keeps every word.
        let long =
            "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima".to_owned();
        let head = TurnHead {
            prompt: "",
            reasoning: false,
            activity: &[],
            notes: &[],
            frame: None,
            spinner_pending: false,
            reasoning_stream: "",
            running: &[],
            lane: &long,
            queued: &[],
            go: false,
        };
        let (lines, _) = compose_turn_head(40, &head);
        assert!(lines.len() > 1, "the lane line wrapped");
        // The wrap inserts the hanging indent on continuation rows: compare
        // the words, which is what "never elided" is about.
        let joined = lines.iter().map(line_text).collect::<Vec<_>>().join(" ");
        let words: Vec<&str> = joined.split_whitespace().skip(2).collect();
        assert_eq!(
            words,
            long.split_whitespace().collect::<Vec<&str>>(),
            "every word of the user's own text survives the wrap"
        );
    }

    /// Task 110 (DC-095), requirement 7: the commit path never carries the
    /// lane — an empty lane commits exactly the head it always did.
    #[test]
    fn the_commit_head_is_lane_free() {
        let static_head = TurnHead::static_head("why is the build slow?", true, &[], &[]);
        let (committed, _) = compose_turn_head(60, &static_head);
        let with_empty_lane = TurnHead {
            lane: "",
            queued: &[],
            ..TurnHead::static_head("why is the build slow?", true, &[], &[])
        };
        let (other, _) = compose_turn_head(60, &with_empty_lane);
        assert_eq!(
            committed.iter().map(line_text).collect::<Vec<_>>(),
            other.iter().map(line_text).collect::<Vec<_>>(),
            "an empty lane adds nothing"
        );
        assert!(
            committed
                .iter()
                .all(|line| !line_text(line).contains("> you:")),
            "the committed transcript never carries the lane"
        );
    }

    /// DC-060: the user's prompt is the transcript's first line, in its own
    /// (accent) style, followed by the reasoning marker — so it can never be
    /// mistaken for the shell prompt. An empty prompt adds no line.
    #[test]
    fn head_lines_puts_the_prompt_first() {
        let lines = head_lines(
            "why is the build slow?",
            true,
            &activity(&[("ran: ls", Some(true))]),
            &[],
            None,
            &[],
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "> why is the build slow?");
        assert_eq!(lines[0].kind, TKind::Prompt);
        assert_eq!(lines[1].text, "> Reasoning…");
        assert_eq!(lines[1].kind, TKind::Reasoning);
        assert_eq!(lines[2].text, "> ran: ls ✓");
        // The prompt line renders in the panel's prompt style (DC-045).
        let line = head_line_to_line(&lines[0]);
        assert_eq!(line.style, panel_prompt_style());
        // An empty prompt adds no line (the old layout).
        let lines = head_lines("", true, &[], &[], None, &[]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "> Reasoning…");
    }

    /// DC-060: the committed scrollback transcript starts with the user's
    /// prompt, then the head, then the answer.
    #[test]
    fn the_committed_transcript_starts_with_the_prompt() {
        let body = commit_body_at(
            "summarize this file",
            true,
            &activity(&[("read f", Some(true))]),
            &[],
            "the answer",
            None,
            80,
        );
        assert_eq!(
            body,
            vec![
                "> summarize this file".to_owned(),
                "> Reasoning…".to_owned(),
                "> read f ✓".to_owned(),
                "  the answer".to_owned(),
            ]
        );
        // An empty prompt keeps the old shape.
        assert_eq!(
            commit_body_at("", true, &[], &[], "", None, 80),
            vec!["> Reasoning…".to_owned()]
        );
    }

    /// DC-060: the click target's screen row — the grid's top plus the
    /// anchor plus the marker's index; `None` when the marker is not on
    /// screen.
    #[test]
    fn overlay_reasoning_screen_row_maps_anchor_plus_index() {
        let overlay = Overlay::plain(
            5,
            vec![
                Line::from("> the prompt"),
                Line::from("> Reasoning…"),
                Line::from("> ran: ls ✓"),
            ],
            Some(1),
        );
        assert_eq!(overlay_reasoning_screen_row(&overlay, 2), Some(8));
        let no_marker = Overlay {
            reasoning_row: None,
            ..overlay
        };
        assert_eq!(overlay_reasoning_screen_row(&no_marker, 2), None);
    }

    /// DC-060: the panel's marker row — the panel's top plus the frame's top
    /// border, plus the header row, plus the marker's row within the visible
    /// body.
    #[test]
    fn panel_reasoning_screen_row_maps_the_body_row() {
        assert_eq!(panel_reasoning_screen_row(Some(3), 4), Some(9));
        assert_eq!(panel_reasoning_screen_row(None, 4), None);
    }

    #[test]
    fn error_of_extracts_only_error_messages() {
        assert_eq!(
            error_of(Some(&FinishReason::Error("boom".to_owned()))),
            Some("boom")
        );
        assert_eq!(error_of(Some(&FinishReason::FinalAnswer)), None);
        assert_eq!(error_of(Some(&FinishReason::MaxRounds)), None);
        assert_eq!(error_of(Some(&FinishReason::Stopped)), None);
        assert_eq!(error_of(None), None);
    }

    #[test]
    fn the_committed_error_line_is_last_for_a_failed_turn() {
        // Regression: the reason is taken out of the turn before the commit,
        // so the commit text must be built from the threaded-through reason.
        // Mirrors `commit_transcript`'s byte assembly and derivation.
        let reason = FinishReason::Error("the model returned an empty response".to_owned());
        let lines = commit_body(false, &[], &[], "partial answer", Some(&reason));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("> error: the model returned an empty response")
        );
    }

    /// Task 086 (DC-073): a stopped turn says so. Before this, a stop left no
    /// trace at all — the owner read the bare head that was committed as "the
    /// AI was aborted".
    #[test]
    fn a_stopped_turn_commits_a_dim_stopped_line() {
        let stopped = commit_body(
            false,
            &[],
            &[],
            "half an answer",
            Some(&FinishReason::Stopped),
        );
        let stopped_line = crate::i18n::t("app-stopped-2");
        assert_eq!(
            stopped.last().map(String::as_str),
            Some(stopped_line.as_str())
        );
        // Only a real stop gets the line: a finished answer, a round-limit stop
        // and no reason at all do not.
        for reason in [
            Some(&FinishReason::FinalAnswer),
            Some(&FinishReason::MaxRounds),
            None,
        ] {
            let body = commit_body(false, &[], &[], "done", reason);
            assert!(
                !body.iter().any(|line| line.contains("stopped")),
                "no stop line for {reason:?}: {body:?}"
            );
        }
    }

    #[test]
    fn stopped_line_is_only_for_a_user_stop() {
        let line = stopped_line(Some(&FinishReason::Stopped)).expect("a stop line");
        assert_eq!(line.text, crate::i18n::t("app-stopped-3"));
        assert_eq!(line.kind, TKind::Notice);
        assert!(stopped_line(Some(&FinishReason::FinalAnswer)).is_none());
        assert!(stopped_line(Some(&FinishReason::MaxRounds)).is_none());
        assert!(stopped_line(Some(&FinishReason::Error("boom".to_owned()))).is_none());
        assert!(stopped_line(None).is_none());
    }

    #[test]
    fn style_for_maps_kinds_to_theme_colors() {
        assert_eq!(style_for(TKind::ToolOk).fg, Some(theme::ansi(2)));
        assert_eq!(style_for(TKind::ToolFail).fg, Some(theme::ansi(1)));
        assert_eq!(style_for(TKind::Error).fg, Some(theme::ansi(1)));
        assert_eq!(style_for(TKind::Reasoning).fg, Some(theme::ansi(8)));
        // The live lane is loud: bold and the theme's alert red, so it never
        // blends into the transcript around it and holds contrast on every
        // palette (the annoyance fix).
        assert_eq!(style_for(TKind::Lane).fg, Some(theme::alert()));
        assert!(style_for(TKind::Lane).add_modifier.contains(Modifier::BOLD));
        assert!(style_for(TKind::Approval)
            .add_modifier
            .contains(Modifier::REVERSED));
    }

    #[test]
    fn the_reasoning_head_line_animates_through_the_spinner_frames() {
        // The frame index cycles (frames are distinct), so successive ticks
        // produce visibly different lines.
        let frames: Vec<String> = (0..SPINNER_FRAMES.len())
            .map(|i| reasoning_head_line(i).text)
            .collect();
        assert_eq!(frames.len(), SPINNER_FRAMES.len());
        assert!(
            frames
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                == SPINNER_FRAMES.len(),
            "distinct frames required"
        );
        for (line, frame) in frames.iter().zip(SPINNER_FRAMES.iter()) {
            assert_eq!(line, &format!("> Reasoning {frame}"));
        }
        // An out-of-range index wraps modulo the frame count.
        assert_eq!(
            reasoning_head_line(SPINNER_FRAMES.len()).text,
            reasoning_head_line(0).text
        );
    }

    /// Task 105: a running step's leading glyph is the spinner frame (the
    /// `…` mark stays — the glyph is the animation, the mark is the state),
    /// and the frame index drives it deterministically.
    #[test]
    fn head_lines_animates_the_running_step_with_the_spinner_frame() {
        let entry = activity(&[("ran: cargo build", None)]);
        let lines = head_lines("", false, &entry, &[], Some(3), &[]);
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].text,
            format!("{} ran: cargo build …", SPINNER_FRAMES[3]),
            "the frame replaces the leading glyph, the `…` mark stays"
        );
        assert_eq!(lines[0].kind, TKind::ToolRun);
        // An out-of-range index wraps modulo the frame count.
        let lines = head_lines("", false, &entry, &[], Some(3 + SPINNER_FRAMES.len()), &[]);
        assert_eq!(
            lines[0].text,
            format!("{} ran: cargo build …", SPINNER_FRAMES[3])
        );
    }

    /// Task 105: finished steps keep the static `>` glyph and their mark,
    /// even with a frame in play; the auto tag is untouched by the glyph.
    #[test]
    fn head_lines_keeps_finished_steps_static_with_a_frame() {
        let entry = activity(&[("ran: ls", Some(true)), ("ran: apt", Some(false))]);
        let lines = head_lines("", false, &entry, &[], Some(5), &[]);
        assert_eq!(lines[0].text, "> ran: ls ✓");
        assert_eq!(lines[1].text, "> ran: apt ✗");
    }

    /// Task 105: only the *last* running step animates — two spinners would
    /// read as two running commands; an earlier stuck `ok: None` stays
    /// visibly running with the static glyph and the `…` mark.
    #[test]
    fn head_lines_only_the_last_running_step_spins() {
        let entry = activity(&[("ran: git fetch", None), ("ran: git push", None)]);
        let lines = head_lines("", false, &entry, &[], Some(2), &[]);
        assert_eq!(lines[0].text, "> ran: git fetch …");
        assert_eq!(
            lines[1].text,
            format!("{} ran: git push …", SPINNER_FRAMES[2])
        );
    }

    /// Task 105: with no frame (the commit path, the committed panel turns)
    /// a running step renders deterministically — the scrollback never
    /// carries a stray spinner frame.
    #[test]
    fn head_lines_without_a_frame_never_spins() {
        let entry = activity(&[("ran: cargo build", None)]);
        let lines = head_lines("", false, &entry, &[], None, &[]);
        assert_eq!(lines[0].text, "> ran: cargo build …");
        assert_eq!(lines[0].kind, TKind::ToolRun);
    }

    #[test]
    fn wrapped_reasoning_lines_respect_the_width_and_breaks() {
        // Words are packed greedily up to the width; explicit newlines are
        // kept as separate paragraphs.
        let wrapped = wrapped_reasoning_lines("alpha beta gamma delta", 11);
        assert_eq!(wrapped, vec!["alpha beta", "gamma delta"]);
        // A paragraph shorter than the width stays on one line.
        assert_eq!(wrapped_reasoning_lines("short", 80), vec!["short"]);
        // Explicit breaks survive; empty paragraphs become blank lines.
        assert_eq!(
            wrapped_reasoning_lines("one\ntwo\n\nthree", 80),
            vec!["one", "two", "", "three"]
        );
        // A too-narrow width degenerates to one word per line.
        assert_eq!(
            wrapped_reasoning_lines("alpha beta", 1),
            vec!["alpha", "beta"]
        );
        // Multi-byte characters count as single display characters.
        assert_eq!(
            wrapped_reasoning_lines("åäö åäö åäö", 7),
            vec!["åäö åäö", "åäö"]
        );
    }

    #[test]
    fn recall_step_walks_back_and_forward_and_restores_the_stash() {
        // BR-016: the readline-like ↑/↓ walk, pure and unit-tested.
        let history = vec![
            "ls".to_owned(),
            "git status".to_owned(),
            ":notes".to_owned(),
        ];
        // ↑ from no browse lands on the newest.
        let (cursor, text) = recall_step(&history, None, "half typed", RecallDir::Back);
        assert_eq!(cursor, Some(2));
        assert_eq!(text.as_deref(), Some(":notes"));
        // ↑ again → the middle entry.
        let (cursor, text) = recall_step(&history, cursor, "half typed", RecallDir::Back);
        assert_eq!(cursor, Some(1));
        assert_eq!(text.as_deref(), Some("git status"));
        // ↓ → back to the newest.
        let (cursor, text) = recall_step(&history, cursor, "half typed", RecallDir::Forward);
        assert_eq!(cursor, Some(2));
        assert_eq!(text.as_deref(), Some(":notes"));
        // ↓ past the newest restores the stashed line and ends the browse.
        let (cursor, text) = recall_step(&history, cursor, "half typed", RecallDir::Forward);
        assert_eq!(cursor, None);
        assert_eq!(text.as_deref(), Some("half typed"));
        // ↑ at the oldest stays put with no change.
        let (cursor, text) = recall_step(&history, Some(0), "", RecallDir::Back);
        assert_eq!(cursor, Some(0));
        assert_eq!(text, None);
        // ↓ with nothing being browsed is a no-op.
        let (cursor, text) = recall_step(&history, None, "", RecallDir::Forward);
        assert_eq!(cursor, None);
        assert_eq!(text, None);
        // An empty history is a no-op.
        let (cursor, text) = recall_step(&[], None, "", RecallDir::Back);
        assert_eq!(cursor, None);
        assert_eq!(text, None);
    }

    #[test]
    fn recall_push_collapses_consecutive_duplicates_and_bounds() {
        let mut list = Vec::new();
        recall_push(&mut list, "ls");
        recall_push(&mut list, "ls");
        recall_push(&mut list, "pwd");
        recall_push(&mut list, "");
        assert_eq!(list, vec!["ls".to_owned(), "pwd".to_owned()]);
        // The bound drops the oldest.
        let mut list = Vec::new();
        for i in 0..(RECALL_MAX + 5) {
            recall_push(&mut list, &format!("cmd {i}"));
        }
        assert_eq!(list.len(), RECALL_MAX);
        assert_eq!(list.first().map(String::as_str), Some("cmd 5"));
    }

    /// The owner's 44-column defect: committed lines must break at word
    /// boundaries, never mid-word (`your home dire` / `ctory).`).
    #[test]
    fn wrap_ansi_line_breaks_at_words_at_both_widths() {
        let text =
            "Your home directory is /home/user and it contains your configuration files.";
        for width in [44usize, 80] {
            let lines = wrap_ansi_line(text, width);
            // Every visible row fits the width…
            for line in &lines {
                assert!(
                    display_len(line) <= width,
                    "width {width}: {:?} is {} cells",
                    line,
                    display_len(line)
                );
            }
            // …and every word survives whole, in order.
            let joined: Vec<String> = lines
                .iter()
                .map(|line| crate::ai::seam::strip_ansi(line.as_bytes()))
                .collect();
            let words: Vec<&str> = joined.iter().flat_map(|l| l.split_whitespace()).collect();
            let expected: Vec<&str> = text.split_whitespace().collect();
            assert_eq!(words, expected, "width {width}");
            // No mid-word split: `directory` is intact on one row.
            assert!(
                joined.iter().any(|l| l.contains("directory")),
                "width {width}: {joined:?}"
            );
            // And the lines actually wrap at 44 (more than one row).
            assert_eq!(lines.len() > 1, width == 44, "width {width}: {lines:?}");
        }
    }

    /// ANSI styling survives the wrap: escapes are zero-width, stay attached
    /// to their word, and a fitting line is returned byte-exact.
    #[test]
    fn wrap_ansi_line_keeps_escape_sequences() {
        let styled = "\x1b[1malpha beta gamma\x1b[0m";
        let lines = wrap_ansi_line(styled, 10);
        assert_eq!(
            lines,
            vec!["\x1b[1malpha beta".to_owned(), "gamma\x1b[0m".to_owned()]
        );
        // A fitting line is untouched (byte-exact, no re-encoding).
        assert_eq!(wrap_ansi_line(styled, 80), vec![styled.to_owned()]);
        // Multi-byte characters count as one cell.
        assert_eq!(
            wrap_ansi_line("åäö åäö åäö", 7),
            vec!["åäö åäö".to_owned(), "åäö".to_owned()]
        );
        // A single over-long word overflows alone instead of being cut.
        assert_eq!(
            wrap_ansi_line("supercalifragilistic", 5),
            vec!["supercalifragilistic".to_owned()]
        );
    }

    /// The committed transcript wraps at the *current* width: the same answer
    /// text produces word-aligned rows at 44 and 80 columns, with the answer
    /// block's indent kept on continuation rows.
    #[test]
    fn the_committed_transcript_wraps_at_both_widths() {
        let answer =
            "Your home directory is /home/user and it contains your configuration files.";
        for width in [44usize, 80] {
            let body = commit_body_at("", false, &[], &[], answer, None, width);
            for line in &body {
                assert!(
                    display_len(line) <= width,
                    "width {width}: {:?} is {} cells",
                    line,
                    display_len(line)
                );
            }
            let answer_rows: Vec<&String> = body.iter().filter(|l| l.starts_with("  ")).collect();
            assert!(!answer_rows.is_empty(), "width {width}: {body:?}");
            for row in &answer_rows {
                assert!(row.starts_with("  "), "width {width}: {row:?}");
            }
            let words: Vec<&str> = answer_rows
                .iter()
                .flat_map(|l| l.split_whitespace())
                .collect();
            assert_eq!(words, answer.split_whitespace().collect::<Vec<_>>());
        }
    }

    #[test]
    fn last_raw_lines_keeps_the_tail_and_only_the_tail() {
        let text = "a\nb\nc\nd\ne";
        assert_eq!(last_raw_lines(text, 2), "d\ne");
        assert_eq!(last_raw_lines(text, 3), "c\nd\ne");
        // More lines requested than present: the whole text.
        assert_eq!(last_raw_lines(text, 10), text);
        assert_eq!(last_raw_lines("", 3), "");
        // Exactly `n` lines: the whole text (no cut).
        assert_eq!(last_raw_lines("x\ny", 2), "x\ny");
    }

    /// The grid area `draw` computes for a 60x10 terminal: a 1-row HUD plus
    /// the 9-row grid below it.
    fn grid_area_60x10() -> Rect {
        Rect::new(0, 1, 60, 9)
    }

    /// The splash settles the wordmark at the same top-left origin the app's
    /// startup banner paints (card 040/066): keep `brand::CHROME_TOP_ROWS` in
    /// step with the chrome layout.
    #[test]
    fn the_banner_origin_matches_the_grid_top() {
        let grid = grid_rect(80, 24);
        assert_eq!(grid.x, 0);
        assert_eq!(grid.y, brand::CHROME_TOP_ROWS);
    }

    #[test]
    fn banner_mode_gates_the_startup_banner() {
        assert!(banner_enabled(BannerMode::Always));
        assert!(!banner_enabled(BannerMode::Never));
        // `FirstLaunch` depends on a marker file; only assert the pure cases.
    }

    /// DC-057: the splash settles only when the banner will continue the
    /// wordmark. The wizard wins regardless of the banner mode, and `never`
    /// never settles; `always` settles on a normal launch.
    #[test]
    fn the_splash_settles_only_into_a_banner_that_paints() {
        assert_eq!(
            splash_ending(false, BannerMode::Always),
            splash::Ending::Settle
        );
        assert_eq!(
            splash_ending(true, BannerMode::Always),
            splash::Ending::Stay
        );
        assert_eq!(
            splash_ending(true, BannerMode::FirstLaunch),
            splash::Ending::Stay
        );
        assert_eq!(
            splash_ending(false, BannerMode::Never),
            splash::Ending::Stay
        );
    }

    /// Task 010 regression: the resize race left a 20-row grid (stale state)
    /// being drawn into a 10-row buffer; the AI row captured from that grid
    /// (row 18) must not panic `Buffer::index` — it is simply not painted.
    #[test]
    fn paint_ai_row_skips_an_out_of_range_row() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let row = AiRow {
            row: 18,
            lines: vec![vec![Span::raw("hello")]],
            cursor: (0, 0),
        };
        paint_ai_row_buf(&mut buf, &row, grid_area_60x10());
        assert_eq!(buf[(0, 1)].symbol(), " ");
        assert_eq!(buf[(0, 9)].symbol(), " ");
    }

    #[test]
    fn paint_ai_row_paints_a_row_inside_the_area() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let row = AiRow {
            row: 5,
            lines: vec![vec![Span::raw("hi")]],
            cursor: (0, 2),
        };
        paint_ai_row_buf(&mut buf, &row, grid_area_60x10());
        assert_eq!(buf[(0, 6)].symbol(), "h");
        assert_eq!(buf[(1, 6)].symbol(), "i");
        // The rest of the row is cleared.
        assert_eq!(buf[(2, 6)].symbol(), " ");
    }

    /// Task 011: a multi-row editor paints every wrapped row on consecutive
    /// screen rows, and rows past the area's bottom are skipped (no panic).
    #[test]
    fn paint_ai_row_paints_wrapped_rows_and_skips_past_the_bottom() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let row = AiRow {
            row: 7,
            lines: vec![
                vec![Span::raw("first")],
                vec![Span::raw("second")],
                vec![Span::raw("third")],
            ],
            cursor: (1, 2),
        };
        paint_ai_row_buf(&mut buf, &row, grid_area_60x10());
        // The area is rows 1..=9: the editor lands on buffer rows 8 and 9.
        assert_eq!(buf[(0, 8)].symbol(), "f"); // "first"
        assert_eq!(buf[(4, 8)].symbol(), "t");
        assert_eq!(buf[(0, 9)].symbol(), "s"); // "second"
        assert_eq!(buf[(5, 9)].symbol(), "d");
        // The third row is past the grid's bottom: not painted (row 9 holds
        // "second" only, nothing after it).
        assert_eq!(buf[(6, 9)].symbol(), " ");
    }

    /// Task 018: the ghost text is painted dim, starting at the cursor cell.
    #[test]
    fn paint_ghost_buf_paints_dim_text_after_the_cursor() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let view = GhostView {
            row: 4,
            col: 10,
            text: " ls -la".to_owned(),
            spinner: None,
        };
        paint_ghost_buf(&mut buf, &view, grid_area_60x10());
        // The grid area starts at y=1: the text lands on buffer row 5.
        assert_eq!(buf[(10, 5)].symbol(), " ");
        assert_eq!(buf[(11, 5)].symbol(), "l");
        assert_eq!(buf[(12, 5)].symbol(), "s");
        assert_eq!(buf[(16, 5)].symbol(), "a");
        // Nothing before the cursor or past the text.
        assert_eq!(buf[(9, 5)].symbol(), " ");
        assert_eq!(buf[(17, 5)].symbol(), " ");
        // The dim hint style.
        let style = buf[(11, 5)].style();
        assert!(style.add_modifier.contains(Modifier::DIM));
        assert_eq!(style.fg, Some(theme::ansi(8)));
    }

    /// Task 018: the ghost is clipped at the row's edge (no wrap), and a row
    /// past the area's bottom is skipped without panicking.
    #[test]
    fn paint_ghost_buf_truncates_at_the_row_edge() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        // The cursor sits 8 cells from the edge: only 8 cells fit.
        let view = GhostView {
            row: 4,
            col: 52,
            text: " ls -la --long --all".to_owned(),
            spinner: None,
        };
        paint_ghost_buf(&mut buf, &view, grid_area_60x10());
        assert_eq!(buf[(53, 5)].symbol(), "l");
        assert_eq!(buf[(58, 5)].symbol(), "a");
        assert_eq!(buf[(59, 5)].symbol(), " ");
        // A row past the area's bottom is not painted (no panic).
        let view = GhostView {
            row: 99,
            col: 0,
            text: "x".to_owned(),
            spinner: None,
        };
        paint_ghost_buf(&mut buf, &view, grid_area_60x10());
    }

    /// Task 018: while a suggestion is in flight, a single spinner glyph
    /// sits at the row's end and nothing else is painted.
    #[test]
    fn paint_ghost_buf_paints_the_spinner_at_the_row_end() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let view = GhostView {
            row: 4,
            col: 10,
            text: String::new(),
            spinner: Some("⠋".to_owned()),
        };
        paint_ghost_buf(&mut buf, &view, grid_area_60x10());
        assert_eq!(buf[(59, 5)].symbol(), "⠋");
        assert_eq!(buf[(10, 5)].symbol(), " ");
    }

    /// Task 018 requirement 3: Enter never submits a ghost — only the
    /// actually typed buffer. A ready suggestion is not part of the
    /// submitted line.
    #[test]
    fn enter_never_submits_a_ghost() {
        let mut watcher = builtins::LineWatcher::new();
        let mut ghost = ghost::Ghost::new();
        for c in "what is this".chars() {
            assert!(watcher
                .observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .is_none());
        }
        ghost.begin();
        ghost.on_result(0, "ls -la");
        assert!(ghost.is_ready());
        // Enter reaches the shell with the typed line only.
        assert_eq!(
            watcher.observe(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            watcher.take_submitted_line().map(|sub| sub.line),
            Some("what is this".to_owned())
        );
    }

    /// Task 107 (DC-092): at a stale Enter the grid is read back — a single
    /// row after the prompt.
    #[test]
    fn a_stale_line_is_recovered_from_a_single_grid_row() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"$ can you search online");
        let recovered = recover_line_from_grid(&mut state, "$");
        assert!(recovered.anchor_found);
        assert!(recovered.settled_anchor, "the settled prompt anchored it");
        assert_eq!(recovered.text, "can you search online");
    }

    /// …and a wrapped multi-row line: the rows are joined in wrap order.
    #[test]
    fn a_stale_line_is_recovered_across_wrapped_rows() {
        let mut state = TerminalState::new(24, 20);
        let line = "can you search online for the three most popular shells today";
        state.feed(format!("$ {line}").as_bytes());
        let recovered = recover_line_from_grid(&mut state, "$");
        assert!(recovered.anchor_found);
        assert_eq!(recovered.text, line);
    }

    /// The card's sizes: a 200-column line at 80 columns.
    #[test]
    fn a_two_hundred_column_line_is_recovered_whole() {
        let mut state = TerminalState::new(24, 80);
        let line = "word ".repeat(40);
        state.feed(format!("$ {line}").as_bytes());
        let recovered = recover_line_from_grid(&mut state, "$");
        assert!(recovered.anchor_found);
        assert_eq!(recovered.text, line.trim());
    }

    /// The shell-prompt-character fallback: no settled prompt is known, so the
    /// nearest row above the cursor ending in `$`/`%`/`>`/`#` is the anchor.
    #[test]
    fn the_prompt_character_fallback_finds_the_anchor() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"user@host:~ $ ls -la");
        let recovered = recover_line_from_grid(&mut state, "");
        assert!(recovered.anchor_found);
        assert!(!recovered.settled_anchor, "the fallback anchored it");
        assert_eq!(recovered.text, "ls -la");
    }

    /// No prompt anchor at all: the read fails, and the caller must ask.
    #[test]
    fn a_grid_without_a_prompt_anchor_is_not_recovered() {
        let mut state = TerminalState::new(24, 80);
        state.feed(b"just some text");
        let recovered = recover_line_from_grid(&mut state, "");
        assert!(!recovered.anchor_found);
        assert!(recovered.text.is_empty());
    }

    /// The owner's exact sentence (task 107): typed with a Tab in the middle
    /// the mirror goes Stale, the line is recovered from the grid, and it
    /// routes to the assistant — never to bash.
    #[test]
    fn the_owners_sentence_survives_a_tab_and_routes_to_the_assistant() {
        let sentence = "can you search online fo the three most popular powered-up shell \
                        (terminal emulators) and show me a table of features and comparisons?";
        // Type it with a Tab mid-line: the mirror cannot model completion.
        let mut watcher = builtins::LineWatcher::new();
        let (head, tail) = sentence.split_at(20);
        for c in head.chars() {
            let _ = watcher.observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let _ = watcher.observe(&KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(watcher.confidence(), Some(builtins::Confidence::Stale));
        for c in tail.chars() {
            let _ = watcher.observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let _ = watcher.observe(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let sub = watcher.take_submitted_line().expect("a submission");
        assert_eq!(sub.confidence, builtins::Confidence::Stale);
        assert_eq!(sub.line, sentence);
        // The grid holds the shell's echo of the line: recover it.
        let mut state = TerminalState::new(24, 80);
        state.feed(format!("$ {sentence}").as_bytes());
        let recovered = recover_line_from_grid(&mut state, "$");
        assert!(recovered.anchor_found);
        assert_eq!(recovered.text, sentence);
        // …and it routes to the assistant, not the shell.
        assert_eq!(
            input::intent::route(
                &recovered.text,
                &|_| false,
                input::intent::Context {
                    ai_enabled: true,
                    after_ai: false,
                },
            ),
            input::intent::Route::Ai
        );
    }

    /// Task 107 (DC-092): splash type-ahead is mirrored, and a submitting
    /// Enter is withheld so the line stays live and the next Enter is routed.
    #[test]
    fn splash_typeahead_is_mirrored_and_a_submitting_enter_is_withheld() {
        let mut watcher = builtins::LineWatcher::new();
        let mut events: Vec<splash::SplashInput> = "ls -la"
            .chars()
            .map(|c| splash::SplashInput::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)))
            .collect();
        events.push(splash::SplashInput::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));
        let bytes = replay_splash_input(&mut watcher, &events);
        assert_eq!(bytes, b"ls -la", "the Enter byte is withheld");
        assert_eq!(watcher.line(), "ls -la", "the mirror is in sync");
        // The user's next Enter routes the line normally.
        assert!(watcher
            .observe(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_none());
        assert_eq!(
            watcher.take_submitted_line().map(|sub| sub.line),
            Some("ls -la".to_owned())
        );
    }

    /// An Enter on an empty splash line is not withheld (nothing to keep live).
    #[test]
    fn splash_enter_on_an_empty_line_is_written() {
        let mut watcher = builtins::LineWatcher::new();
        let events = vec![splash::SplashInput::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        ))];
        let bytes = replay_splash_input(&mut watcher, &events);
        assert_eq!(bytes, b"\r");
    }

    /// A splash paste is mirrored like a paste at the prompt.
    #[test]
    fn splash_paste_is_mirrored() {
        let mut watcher = builtins::LineWatcher::new();
        let events = vec![splash::SplashInput::Paste("can you help".to_owned())];
        let bytes = replay_splash_input(&mut watcher, &events);
        assert_eq!(bytes, b"can you help");
        assert_eq!(watcher.line(), "can you help");
    }

    /// Task 018: accepting re-syncs the line mirror to the accepted line, so
    /// the mirror (and the next trigger check) tracks the shell's line.
    #[test]
    fn acceptance_re_syncs_the_line_mirror() {
        let mut watcher = builtins::LineWatcher::new();
        let mut ghost = ghost::Ghost::new();
        for c in "what is this".chars() {
            assert!(watcher
                .observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
                .is_none());
        }
        ghost.begin();
        ghost.on_result(0, "ls -la");
        let (new_line, bytes) = ghost.take_accept(watcher.line()).expect("accept");
        watcher.sync(&new_line);
        assert_eq!(watcher.line(), "ls -la");
        assert!(watcher.armed());
        // The bytes are the kill-line + the full suggestion (the suggestion
        // does not extend the typed text).
        assert_eq!(bytes.first().copied(), Some(0x15));
    }

    /// Task 011: the anchor shifts one row per extra editor row, so a
    /// multi-row editor above the transcript never underlaps it.
    #[test]
    fn overlay_anchor_row_shifts_past_a_multi_row_editor() {
        assert_eq!(overlay_anchor_row(5, 0), 6);
        assert_eq!(overlay_anchor_row(5, 2), 8);
        assert_eq!(overlay_anchor_row(0, 3), 4);
    }

    /// Task 017: with no room below the cursor (prompt on the grid's last
    /// row), the clamped anchor lands on the cursor row so the overlay's
    /// last line stays visible; an anchor with room below is untouched.
    #[test]
    fn overlay_anchor_clamped_falls_back_to_the_cursor_row() {
        assert_eq!(overlay_anchor_clamped(6, 10), 6, "room below: untouched");
        assert_eq!(overlay_anchor_clamped(10, 10), 9, "cursor on the last row");
        assert_eq!(
            overlay_anchor_clamped(12, 10),
            9,
            "multi-row editor past the bottom"
        );
        assert_eq!(
            overlay_anchor_clamped(0, 0),
            0,
            "degenerate zero-height grid"
        );
    }

    /// Task 017: a single-line overlay anchored at the grid's last row
    /// renders into that row (the quote choice modal on a full screen).
    #[test]
    fn modal_overlay_renders_on_the_last_grid_row() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        // The 9-row grid's last row: the cursor sits there, so the clamped
        // anchor falls back onto it.
        let overlay = Overlay::plain(
            overlay_anchor_clamped(overlay_anchor_row(8, 0), 9),
            vec![Line::from(
                "unterminated quote: it's — talk to the assistant? [y/N]",
            )],
            None,
        );
        let area = overlay_area(&overlay, grid_area_60x10()).expect("in range");
        Paragraph::new(&overlay.lines[..area.height as usize]).render(area, &mut buf);
        let mut text = String::new();
        for dy in 0..area.height {
            for dx in 0..area.width {
                text.push_str(buf[(area.x + dx, area.y + dy)].symbol());
            }
        }
        assert!(
            text.contains("talk to the assistant? [y/N]"),
            "the modal line must be visible: {text:?}"
        );
    }

    /// DC-020 kept by DC-032: the quote choice keys are `y` accept,
    /// `n`/`N`/Esc/Enter decline, everything else keeps waiting; modified keys
    /// (Ctrl+Y is a shell binding) never count.
    #[test]
    fn the_quote_choice_keys_accept_decline_or_keep() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            quote_choice_decision(&key(KeyCode::Char('y'))),
            ChoiceDecision::Accept
        );
        assert_eq!(
            quote_choice_decision(&KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            ChoiceDecision::Accept
        );
        for code in [
            KeyCode::Char('n'),
            KeyCode::Char('N'),
            KeyCode::Esc,
            KeyCode::Enter,
        ] {
            assert_eq!(
                quote_choice_decision(&key(code)),
                ChoiceDecision::Decline,
                "{code:?}"
            );
        }
        assert_eq!(
            quote_choice_decision(&key(KeyCode::Char('x'))),
            ChoiceDecision::Keep
        );
        assert_eq!(
            quote_choice_decision(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            ChoiceDecision::Keep,
            "Ctrl+Y is a shell binding, not an acceptance"
        );
        // The prompt names the real ambiguity (the quote), not a 404.
        assert!(
            quote_choice_line("what's the time").contains("unterminated quote: what's the time")
        );
        assert!(quote_choice_line("what's the time").contains("[y/N]"));
    }

    #[test]
    fn the_quote_choice_line_fits_a_44_column_row() {
        let prompt = quote_choice_line("what's the time");
        let lines = wrapped_reasoning_lines(&prompt, 44);
        assert!(lines.len() > 1, "the prompt wraps at 44: {lines:?}");
        for line in &lines {
            assert!(line.chars().count() <= 44, "{line:?}");
        }
        assert!(
            lines.iter().any(|line| line.contains("[y/N]")),
            "the answer stays visible: {lines:?}"
        );
        // At 80 it is one line.
        assert_eq!(wrapped_reasoning_lines(&prompt, 80).len(), 1);
    }

    /// The owner's decision: the ring lives only in the bottom strip, and an
    /// unset context size (0) renders no ring anywhere. `context_usage` is the
    /// single source both rows consume.
    #[test]
    fn context_usage_hides_an_unset_context_and_reports_used_over_total() {
        let mut state = ConversationState::new("conv-test".to_owned(), "prompt".to_owned())
            .with_context_size(0);
        state.last_view_tokens = 32_000;
        let session = AiSession {
            state,
            read_only: false,
            policy: Default::default(),
            started_at: String::new(),
            trust: TrustRules::new(),
            afk: false,
            afk_windows: Vec::new(),
        };
        assert_eq!(context_usage(&session), None, "0 = unset: no ring");
        let mut state = ConversationState::new("conv-test".to_owned(), "prompt".to_owned())
            .with_context_size(128_000);
        state.last_view_tokens = 32_000;
        let session = AiSession { state, ..session };
        assert_eq!(context_usage(&session), Some((32_000, 128_000)));
        // The percentage the strip renders from that pair is used/total.
        assert_eq!(
            crate::hud::ring::percent(32_000, 128_000),
            25,
            "25% of the context is used"
        );
    }

    /// Concatenate a composed row's spans into plain text (test helper).
    fn row_text(line: &[Span<'static>]) -> String {
        line.iter().map(|s| s.content.as_ref()).collect()
    }

    /// The owner's garbled AI-mode row: a capture that raced the shell's
    /// prompt redraw must never be promoted; two identical, cursor-aligned
    /// captures are.
    #[test]
    fn the_prompt_capture_requires_two_matching_draws() {
        let mut capture = PromptCapture::default();
        // A mid-redraw row (one erased cell) is plausible but only seen once:
        // it must not settle.
        assert!(capture.observe("khas hayar@host:~ $", 22, false));
        assert_eq!(capture.settled, "");
        assert!(capture.settling());
        // The redraw completes: the clean capture differs → still waiting.
        assert!(capture.observe("user@host:~ $", 21, false));
        assert_eq!(capture.settled, "");
        // A second identical clean capture settles it.
        assert!(!capture.observe("user@host:~ $", 21, false));
        assert_eq!(capture.settled, "user@host:~ $");
        assert!(!capture.settling());
    }

    /// A capture is plausible when the grid cursor sits at or after the
    /// prompt's display end (trailing spaces and wide glyphs included).
    #[test]
    fn the_prompt_capture_plausibility_follows_the_cursor() {
        assert!(prompt_capture_plausible("PROMPT>", 8));
        assert!(prompt_capture_plausible("prompt $", 9));
        // A prompt ending in several trailing spaces (trimmed from `text`):
        // the cursor is well past the trimmed width but still correct.
        assert!(prompt_capture_plausible("PROMPT>", 10));
        // A wide glyph is two cells: the char count would have rejected this.
        assert!(prompt_capture_plausible("中> ", 5));
        // A partially redrawn row: the cursor is mid-row, old text beyond it.
        assert!(!prompt_capture_plausible("PROMPT> old-prompt", 8));
    }

    /// The post-commit freeze keeps the pre-turn prompt (the shell redraws
    /// right then); after the window, the capture settles again.
    #[test]
    fn the_prompt_capture_is_frozen_after_a_commit() {
        let mut capture = PromptCapture::default();
        capture.observe("PROMPT>", 8, false);
        capture.observe("PROMPT>", 8, false);
        assert_eq!(capture.settled, "PROMPT>");
        // Frozen: a mid-redraw capture changes nothing and asks for no extra
        // frame.
        assert!(!capture.observe("P PT>", 6, true));
        assert_eq!(capture.settled, "PROMPT>");
        assert!(!capture.settling());
        // The redraw finished; two draws later it settles.
        assert!(capture.observe("bash-5.2$ ", 10, false));
        assert!(!capture.observe("bash-5.2$ ", 10, false));
        assert_eq!(capture.settled, "bash-5.2$ ");
    }

    /// A redraw that never settles (a pathological prompt) is accepted after
    /// the deadline instead of leaving the row promptless forever.
    #[test]
    fn the_prompt_capture_settles_at_the_deadline() {
        let mut capture = PromptCapture::default();
        capture.observe("part", 4, false);
        capture.since = Some(Instant::now() - PROMPT_SETTLE_LIMIT);
        assert!(!capture.observe("different", 9, false));
        assert_eq!(capture.settled, "different");
        assert!(!capture.settling());
    }

    /// A non-ASCII prompt survives the capture (the ASCII-only seam helper
    /// would have dropped it).
    #[test]
    fn the_prompt_capture_keeps_non_ascii_prompt_text() {
        let clean = strip_ansi_text("\x1b[1måäö@host:~ $\x1b[0m");
        assert_eq!(clean, "åäö@host:~ $");
    }

    /// Task 011: a long buffer word-wraps; the first row carries the prefix
    /// and prompt, the continuation rows align under the editor's start
    /// column (the prefix width), and the trailing caret lands on the last
    /// row.
    #[test]
    fn compose_ai_rows_wraps_a_long_buffer_with_aligned_continuation() {
        // 80 cols: prefix 12 + prompt "p $" + 1 space → first row 64 cells
        // of buffer; continuation rows 68.
        let buffer = "a".repeat(70); // one long word → hard-broken
        let (lines, cursor) = compose_ai_rows("p $", &buffer, 70, 80, 10);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            row_text(&lines[0]),
            format!("(AI active) p $ {}", "a".repeat(64))
        );
        // Continuation: 12 alignment spaces + 6 chars + the trailing caret
        // cell (a reverse space).
        assert_eq!(
            row_text(&lines[1]),
            format!("{}{} ", " ".repeat(12), "a".repeat(6))
        );
        assert_eq!(cursor, (1, 12 + 6));
    }

    /// DC-099: the editor's full row count is known *before* the windowing,
    /// so the screen can make room instead of hiding the first lines.
    /// Regression: a long sentence at the bottom row showed only its tail.
    #[test]
    fn the_editor_reports_the_rows_it_needs_before_windowing() {
        // 80 cols: first row 64 cells, continuation rows 68 — 70 a's need two
        // rows, and the composer with one row available used to hide the
        // first one.
        let buffer = "a".repeat(70);
        assert_eq!(ai_editor_rows("p $", &buffer, 70, 80), 2);
        let (lines, _) = compose_ai_rows("p $", &buffer, 70, 80, 1);
        assert_eq!(lines.len(), 1, "the composer windows to the rows offered");
        // Fitting in one row needs one row; an empty buffer is the prompt row.
        assert_eq!(ai_editor_rows("p $", "short", 5, 80), 1);
        assert_eq!(ai_editor_rows("p $", "", 0, 80), 1);
        // The degenerate width fits the composer's single cursor cell.
        assert_eq!(ai_editor_rows("p $", &buffer, 70, 5), 1);
    }

    /// DC-099: the scroll deficit is what the prompt's row cannot supply,
    /// capped so the prompt keeps one row of context above it (task 043's
    /// bound), and zero when the rows already fit.
    #[test]
    fn the_editor_scroll_deficit_fills_the_rows_below_the_prompt() {
        // A 26-row grid, the prompt on the last row: one row is free, a
        // two-row editor needs one more.
        assert_eq!(editor_scroll_deficit(2, 25, 26), 1);
        // Three rows need two more, and the prompt moves up two rows.
        assert_eq!(editor_scroll_deficit(3, 25, 26), 2);
        // A fitting editor never scrolls the screen.
        assert_eq!(editor_scroll_deficit(1, 25, 26), 0);
        assert_eq!(editor_scroll_deficit(2, 20, 26), 0);
        // The cap: the prompt keeps one row above it, so a prompt on row 1
        // cannot scroll at all, and one on row 3 gives up two rows.
        assert_eq!(editor_scroll_deficit(30, 1, 26), 0);
        assert_eq!(editor_scroll_deficit(9, 3, 5), 2);
    }

    /// Task 011: the prompt stays on the first row only; wrapped rows are
    /// plain text aligned under the prefix.
    #[test]
    fn compose_ai_rows_keeps_the_prompt_on_the_first_row_only() {
        // 20 cols: first row 20 - 12 - 4 = 4 cells of buffer.
        let (lines, cursor) = compose_ai_rows("p $", "hello world foo bar", 0, 20, 10);
        assert_eq!(lines.len(), 3);
        assert_eq!(row_text(&lines[0]), "(AI active) p $ hell");
        assert_eq!(row_text(&lines[1]), " ".repeat(12) + "o world");
        assert_eq!(row_text(&lines[2]), " ".repeat(12) + "foo bar");
        // Home: the caret is at the buffer's start, on the first row.
        assert_eq!(cursor, (0, 12 + 4));
    }

    /// Task 011: wide (two-cell) glyphs count double in the wrap.
    #[test]
    fn compose_ai_rows_counts_wide_chars_double() {
        // 20 cols, no prompt: first row 8 cells → four wide chars.
        let buffer = "中中中中中"; // 10 cells
        let (lines, cursor) = compose_ai_rows("", buffer, 5, 20, 10);
        assert_eq!(lines.len(), 2);
        assert_eq!(row_text(&lines[0]), "(AI active) 中中中中");
        assert_eq!(row_text(&lines[1]), " ".repeat(12) + "中 ");
        // Trailing caret: last row, column 12 + 2.
        assert_eq!(cursor, (1, 14));
    }

    /// Task 011: a width too small for the prefix degrades to a single row
    /// carrying only the cursor cell — the caret is never lost.
    #[test]
    fn compose_ai_rows_degrades_to_a_cursor_cell_on_a_tiny_width() {
        let (lines, cursor) = compose_ai_rows("p $", "hello", 3, 5, 10);
        assert_eq!(lines.len(), 1);
        assert_eq!(row_text(&lines[0]), " ");
        assert_eq!(cursor, (0, 0));
    }

    /// Task 011: a prompt wider than the row degrades to `…` and the buffer
    /// still renders (wrapped below).
    #[test]
    fn compose_ai_rows_degrades_an_over_wide_prompt() {
        let (lines, cursor) = compose_ai_rows("a very long prompt text", "ab", 1, 30, 10);
        assert_eq!(lines.len(), 1);
        assert!(
            row_text(&lines[0]).starts_with("(AI active) …"),
            "{:?}",
            lines[0]
        );
        assert!(row_text(&lines[0]).contains("ab"));
        assert_eq!(cursor, (0, 12 + 1 + 1));
    }

    /// Task 011: an empty buffer is one row (prefix + prompt + trailing
    /// caret cell).
    #[test]
    fn compose_ai_rows_empty_buffer_is_one_row() {
        let (lines, cursor) = compose_ai_rows("p $", "", 0, 80, 10);
        assert_eq!(lines.len(), 1);
        // Prefix + prompt + space + the trailing caret cell (a reverse space).
        assert_eq!(row_text(&lines[0]), "(AI active) p $  ");
        assert_eq!(cursor, (0, 12 + 4));
    }

    /// Task 010: the overlay's lines are capped to the space between the
    /// anchor and the bottom of the grid, so it can never paint past it.
    #[test]
    fn overlay_area_clamps_lines_to_the_grid_bottom() {
        let overlay = Overlay::plain(
            5,
            (0..20).map(|i| Line::from(format!("line {i}"))).collect(),
            None,
        );
        let area = overlay_area(&overlay, grid_area_60x10()).expect("in range");
        assert_eq!(area.y, 6); // grid_area.y + anchor
        assert_eq!(area.height, 4); // rows 5..=8
        assert_eq!(area.y + area.height, 10); // never past the grid's bottom
    }

    #[test]
    fn overlay_area_draws_nothing_for_an_out_of_range_anchor() {
        for anchor in [9usize, 10, 100] {
            let overlay = Overlay::plain(anchor, vec![Line::from("x")], None);
            assert!(
                overlay_area(&overlay, grid_area_60x10()).is_none(),
                "anchor {anchor} must draw nothing"
            );
        }
    }

    /// Task 017: the explain turn renders like any AI turn — the captured
    /// block (what the user saw, the in-progress prompt excluded) rides
    /// along in the input, and the transcript overlay clamps to the grid's
    /// bottom (the status strip's row, task 016, is never painted over).
    #[test]
    fn the_explain_transcript_renders_like_any_turn() {
        // Capture a realistic stream: the echoed command, its output, the
        // fresh prompt (the tail — never captured).
        let mut capture = OutputCapture::new();
        capture.feed(b"user@host:~$ seq 1 5\n1\n2\n3\n4\n5\nuser@host:~$ ");
        assert_eq!(
            capture.take_all(),
            vec![
                "user@host:~$ seq 1 5".to_owned(),
                "1".to_owned(),
                "2".to_owned(),
                "3".to_owned(),
                "4".to_owned(),
                "5".to_owned(),
            ]
        );
        let input = format_explain_input(
            &capture.take_all(),
            Some(std::path::Path::new("/home/k")),
            None,
        );
        // The request context: the ask, the cwd, the sidecar's shell dialect
        // when it differs from the user's (card 114), then the fenced block.
        let mut expected =
            String::from("Explain the last command output:\ncurrent directory: /home/k");
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            expected.push('\n');
            expected.push_str(dialect);
        }
        expected.push_str("\n\n---\n");
        assert!(input.starts_with(&expected), "input: {input}");
        assert!(input.ends_with("5\n---"));

        // The turn's transcript state builds like any other turn's…
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ReasoningDelta("…".into()),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            tool_started("c1", "ran: seq 1 5"),
        );
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::ContentDelta("a sequence from 1 to 5".into()),
        );
        let head = head_lines("", reasoning, &activity, &notes, None, &[]);
        assert_eq!(head.first().map(|l| l.text.as_str()), Some("> Reasoning…"));
        assert_eq!(answer, "a sequence from 1 to 5");

        // …and a long transcript clamps to the grid's bottom.
        let overlay = Overlay::plain(
            8,
            (0..30)
                .map(|i| Line::from(format!("transcript {i}")))
                .collect(),
            None,
        );
        let area = overlay_area(&overlay, grid_area_60x10()).expect("in range");
        assert_eq!(area.y + area.height, 10, "never past the grid's bottom");
    }

    fn undo_file(path: &str, hash: Option<&str>) -> crate::journal::restore::OpFile {
        crate::journal::restore::OpFile {
            path: path.to_owned(),
            hash: hash.map(str::to_owned),
            post_hash: None,
            redacted: false,
        }
    }

    fn undo_op(
        line: &str,
        files: Vec<crate::journal::restore::OpFile>,
    ) -> crate::journal::restore::Op {
        crate::journal::restore::Op {
            id: "abc123".to_owned(),
            line: line.to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: crate::journal::Author::Human,
            cwd: None,
            files,
            partial: false,
            class: crate::journal::restore::OpClass::Modify,
            count: 1,
        }
    }

    /// DC-024: the undo list shows numbered ops, marks AI-authored ones,
    /// greys no-snapshot ops, and reverses the selection.
    #[test]
    fn undo_view_lines_marks_ops_and_selection() {
        let mut ops = vec![
            undo_op(
                "nano /etc/app.conf",
                vec![undo_file("/etc/app.conf", Some("h1"))],
            ),
            undo_op("rm secret.txt", vec![undo_file("secret.txt", None)]),
        ];
        ops[1].author = crate::journal::Author::Ai;
        let view = UndoView {
            ops,
            selected: 1,
            preview: None,
            warning: None,
            error: None,
        };
        let lines = undo_view_lines(&view, 10);
        assert_eq!(lines.len(), 3, "header + 2 ops");
        let texts: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert!(texts[0].contains(":undo"));
        assert!(texts[1].contains("1. nano /etc/app.conf"));
        assert!(texts[1].contains("(1 file)"));
        assert!(texts[2].contains("2. rm secret.txt"));
        assert!(
            texts[2].contains("⚙"),
            "AI-authored op is marked: {texts:?}"
        );
        assert!(texts[2].contains("no snapshot"));
        assert!(!lines[1].style.add_modifier.contains(Modifier::REVERSED));
        assert!(lines[2].style.add_modifier.contains(Modifier::REVERSED));
    }

    /// DC-024: a grouped op shows its save count, a partial one its flag,
    /// and a restore failure appears as an error line under the list.
    #[test]
    fn undo_view_lines_groups_saves_and_shows_the_error() {
        let mut op = undo_op("nano f.conf", vec![undo_file("f.conf", Some("h1"))]);
        op.count = 3;
        op.partial = true;
        let view = UndoView {
            ops: vec![op],
            selected: 0,
            preview: None,
            warning: None,
            error: Some("conflict: f.conf was re-created".to_owned()),
        };
        let lines = undo_view_lines(&view, 10);
        let texts: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert!(texts[1].contains("(3 saves)"));
        assert!(texts[1].contains("(partial)"));
        assert!(
            texts.last().expect("error line").contains("conflict"),
            "error line: {texts:?}"
        );
    }

    /// DC-024: the list is tail-capped to the rows below the cursor.
    #[test]
    fn undo_view_lines_tail_caps_to_the_capacity() {
        let ops = (0..30)
            .map(|i| {
                undo_op(
                    &format!("rm f{i}.txt"),
                    vec![undo_file(&format!("f{i}.txt"), Some("h"))],
                )
            })
            .collect();
        let view = UndoView {
            ops,
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        };
        let lines = undo_view_lines(&view, 5);
        assert_eq!(lines.len(), 5);
    }

    /// Task 029: the first `r` on a drifted op only opens the warning view
    /// (returns false — nothing may be written); the warning names the
    /// drift, shows the before-vs-current diff, and the second `r`
    /// proceeds.
    #[test]
    fn undo_confirm_press_needs_a_second_press_after_drift() {
        let base = undo_temp_dir("undo-drift");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v1.5\n").unwrap();
        let blob = undo_blob(&base, b"v1\n");
        let op = undo_op(
            "echo v2 > f.txt",
            vec![crate::journal::restore::OpFile {
                path: file.display().to_string(),
                hash: Some(blob),
                post_hash: Some(undo_sha(b"v2\n")),
                redacted: false,
            }],
        );
        let snaps = base.join("snapshots");
        let mut view = UndoView {
            ops: vec![op],
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        };

        assert!(
            !undo_confirm_press(&mut view, true, &snaps, 120),
            "the first r must not restore"
        );
        let warning = view.warning.as_ref().expect("the warning view is open");
        assert_eq!(warning.index, 0);
        let texts: Vec<String> = warning.lines.iter().map(ToString::to_string).collect();
        assert!(
            texts[0].contains("⚠ edited outside basher since 14:02"),
            "warning line: {texts:?}"
        );
        assert!(texts[0].contains("restoring discards those changes"));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("f.txt") && t.contains("changed outside basher")),
            "the drift is named: {texts:?}"
        );
        assert!(texts.iter().any(|t| t == "v1"), "removed line: {texts:?}");
        assert!(texts.iter().any(|t| t == "v1.5"), "added line: {texts:?}");

        // The warning view owns the overlay: header + warning, list hidden.
        let lines = undo_view_lines(&view, 20);
        assert!(lines[0].to_string().contains("external change detected"));
        assert!(lines
            .iter()
            .any(|l| l.to_string().contains("⚠ edited outside basher")));

        // The second explicit r on the warning proceeds.
        assert!(
            undo_confirm_press(&mut view, true, &snaps, 120),
            "the second r restores"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: the common case — current content matches the observed
    /// post-state — restores on the first press, with no warning at all.
    #[test]
    fn undo_confirm_press_restores_silently_when_clean() {
        let base = undo_temp_dir("undo-clean");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v2").unwrap();
        let blob = undo_blob(&base, b"v1");
        let op = undo_op(
            "echo v2 > f.txt",
            vec![crate::journal::restore::OpFile {
                path: file.display().to_string(),
                hash: Some(blob),
                post_hash: Some(undo_sha(b"v2")),
                redacted: false,
            }],
        );
        let snaps = base.join("snapshots");
        let mut view = UndoView {
            ops: vec![op],
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        };
        assert!(undo_confirm_press(&mut view, true, &snaps, 120));
        assert!(view.warning.is_none(), "no warning on the clean path");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: a record without `post_hash` (old journal) degrades to
    /// preview-only visibility — the first press restores, as before.
    #[test]
    fn undo_confirm_press_degrades_without_a_fingerprint() {
        let base = undo_temp_dir("undo-nofp");
        let file = base.join("f.txt");
        std::fs::write(&file, b"whatever").unwrap();
        let blob = undo_blob(&base, b"v1");
        let op = undo_op(
            "echo v2 > f.txt",
            vec![crate::journal::restore::OpFile {
                path: file.display().to_string(),
                hash: Some(blob),
                post_hash: None,
                redacted: false,
            }],
        );
        let snaps = base.join("snapshots");
        let mut view = UndoView {
            ops: vec![op],
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        };
        assert!(undo_confirm_press(&mut view, true, &snaps, 120));
        assert!(view.warning.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: config `verify_external = false` is the escape hatch —
    /// the old single-press behavior even when the file drifted.
    #[test]
    fn undo_confirm_press_obeys_verify_external_off() {
        let base = undo_temp_dir("undo-verify-off");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v1.5").unwrap();
        let blob = undo_blob(&base, b"v1");
        let op = undo_op(
            "echo v2 > f.txt",
            vec![crate::journal::restore::OpFile {
                path: file.display().to_string(),
                hash: Some(blob),
                post_hash: Some(undo_sha(b"v2")),
                redacted: false,
            }],
        );
        let snaps = base.join("snapshots");
        let mut view = UndoView {
            ops: vec![op],
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        };
        assert!(undo_confirm_press(&mut view, false, &snaps, 120));
        assert!(view.warning.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn undo_temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("basher-app-{}-{nanos}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// sha256 of `content`, independent of the journal module.
    fn undo_sha(content: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(content);
        let mut out = String::with_capacity(64);
        for byte in digest.iter() {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    /// Write `content` as a content-addressed blob under `<base>/snapshots`
    /// and return its hash (the task-014 on-disk layout).
    fn undo_blob(base: &std::path::Path, content: &[u8]) -> String {
        let hash = undo_sha(content);
        let dir = base.join("snapshots").join(&hash[..2]);
        std::fs::create_dir_all(&dir).expect("blob dir");
        std::fs::write(dir.join(&hash[2..]), content).expect("blob");
        hash
    }

    fn history_entry(
        line: &str,
        cwd: Option<&str>,
        author: crate::journal::Author,
        exit: Option<bool>,
    ) -> crate::history::HistoryEntry {
        crate::history::HistoryEntry {
            ts: "2026-11-07T12:04:00Z".to_owned(),
            time: "12:04".to_owned(),
            session: "basher-1".to_owned(),
            cwd: cwd.map(str::to_owned),
            line: line.to_owned(),
            author,
            exit,
        }
    }

    /// Task 019: the picker rows carry the time, the shortened cwd, the
    /// command, and the AI-author and exit marks; the selection is reversed.
    #[test]
    fn history_view_lines_marks_author_exit_and_selection() {
        let all = vec![
            history_entry(
                "docker compose up -d",
                Some("/home/u/dev/api"),
                crate::journal::Author::Human,
                None,
            ),
            history_entry(
                "make test",
                Some("/home/u/dev/api"),
                crate::journal::Author::Ai,
                Some(false),
            ),
        ];
        let view = HistoryView {
            all: all.clone(),
            entries: all,
            query: String::new(),
            scope: crate::history::Scope::Global,
            selected: 1,
        };
        let lines = history_view_lines(&view, 80, 10);
        assert_eq!(lines.len(), 3, "header + 2 rows");
        let texts: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert!(texts[0].contains("history (global)"));
        assert!(texts[0].contains("Enter insert"));
        assert!(texts[1].contains("12:04"));
        assert!(texts[1].contains("docker compose up -d"));
        assert!(texts[2].contains("make test"));
        assert!(
            texts[2].contains("⚙"),
            "AI-authored row is marked: {texts:?}"
        );
        assert!(
            texts[2].contains("✗"),
            "known-failed row is marked: {texts:?}"
        );
        assert!(!lines[1]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::REVERSED)));
        assert!(lines[2]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::REVERSED)));
    }

    /// Task 019: long commands are truncated with an ellipsis (no wrap) and
    /// the list is head-capped to the capacity (the newest rows win).
    #[test]
    fn history_view_lines_truncates_and_head_caps() {
        let all: Vec<crate::history::HistoryEntry> = (0..12)
            .map(|_i| {
                history_entry(
                    &format!("echo {}", "x".repeat(80)),
                    Some("/home/u/a"),
                    crate::journal::Author::Human,
                    None,
                )
            })
            .collect();
        let view = HistoryView {
            all: all.clone(),
            entries: all,
            query: String::new(),
            scope: crate::history::Scope::Global,
            selected: 0,
        };
        let lines = history_view_lines(&view, 40, 6);
        assert_eq!(lines.len(), 6, "header + 5 rows");
        for line in &lines[1..] {
            let text = line.to_string();
            assert!(text.ends_with('…'), "truncated row: {text:?}");
            assert!(text.chars().count() <= 40, "row fits the width: {text:?}");
        }
    }

    /// Task 019: an empty scoped history shows the "no history yet" notice.
    #[test]
    fn history_view_lines_empty_scope_is_a_notice() {
        let view = HistoryView {
            all: vec![history_entry(
                "ls",
                Some("/elsewhere"),
                crate::journal::Author::Human,
                None,
            )],
            entries: Vec::new(),
            query: "nope".to_owned(),
            scope: crate::history::Scope::ThisSession,
            selected: 0,
        };
        let lines = history_view_lines(&view, 80, 10);
        assert_eq!(lines.len(), 2);
        assert!(lines[1]
            .to_string()
            .contains(&crate::i18n::t("app-no-history-yet")));
    }

    /// Task 010: rendering the clamped overlay into a buffer smaller than the
    /// anchor's grid never panics (the resize race, end-to-end at the widget
    /// level).
    #[test]
    fn clamped_overlay_renders_into_a_small_buffer_without_panicking() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 10));
        let overlay = Overlay::plain(
            5,
            (0..20).map(|i| Line::from(format!("answer {i}"))).collect(),
            None,
        );
        let area = overlay_area(&overlay, grid_area_60x10()).expect("in range");
        // `compose_overlay` tail-caps to the capacity before drawing:
        let skip = overlay.lines.len() - area.height as usize;
        Paragraph::new(&overlay.lines[skip..]).render(area, &mut buf);
        // The clamped tail fits the area.
        let mut text = String::new();
        for dy in 0..area.height {
            for dx in 0..area.width {
                text.push_str(buf[(area.x + dx, area.y + dy)].symbol());
            }
        }
        assert!(
            text.contains("answer 19"),
            "the newest line must be visible"
        );
    }

    /// Task 010: a dead agent thread (no `Finished` event) ends the turn as
    /// an error — it must never wedge the keyboard.
    #[test]
    fn death_reason_only_for_a_dead_thread_without_a_reason() {
        assert!(
            death_reason(false, false).is_none(),
            "alive thread: no reason"
        );
        assert!(death_reason(true, true).is_none(), "existing reason wins");
        assert!(matches!(
            death_reason(true, false),
            Some(FinishReason::Error(_))
        ));
    }

    // ---- the session picker (task 020) ----

    fn resume_item(
        id: &str,
        title: &str,
        cwd: Option<&str>,
        read_only: bool,
        user_messages: usize,
    ) -> crate::ai::persistence::SessionListItem {
        let record = crate::ai::persistence::SessionRecord {
            id: id.to_owned(),
            title: title.to_owned(),
            started_at: "2026-11-07T10:00:00Z".to_owned(),
            updated_at: "2026-11-07T10:30:00Z".to_owned(),
            model: "gpt-4o".to_owned(),
            read_only,
            messages: (0..user_messages)
                .map(|i| crate::llm::ChatMessage::user(format!("q{i}")))
                .collect(),
            commands: Vec::new(),
            cwd: cwd.map(str::to_owned),
            summary: None,
            afk_windows: Vec::new(),
        };
        crate::ai::persistence::SessionListItem {
            record,
            mtime: None,
        }
    }

    #[test]
    fn resume_banner_is_dim_text_with_time_and_message_count() {
        assert_eq!(
            resume_banner("14:02", 38),
            "↻ resumed session from 14:02 (38 messages)"
        );
    }

    #[test]
    fn resume_filter_empty_query_keeps_all_in_order() {
        let all = vec![
            resume_item("a", "alpha", Some("/dev/a"), false, 1),
            resume_item("b", "beta", None, false, 2),
        ];
        assert_eq!(filter_resume_entries(&all, ""), vec![0, 1]);
        assert_eq!(filter_resume_entries(&all, "   "), vec![0, 1]);
    }

    #[test]
    fn resume_filter_matches_title_and_cwd() {
        let all = vec![
            resume_item("a", "fix the flaky auth test", Some("/dev/api"), false, 1),
            resume_item("b", "unrelated chat", Some("/dev/other"), false, 1),
            resume_item("c", "plain title", Some("/dev/zzz"), false, 1),
        ];
        // Fuzzy on the title.
        let by_title = filter_resume_entries(&all, "flaky");
        assert_eq!(by_title, vec![0]);
        // Fuzzy on the cwd (the title scores nothing).
        let by_cwd = filter_resume_entries(&all, "zzz");
        assert_eq!(by_cwd, vec![2]);
        // No match.
        assert!(filter_resume_entries(&all, "qqqq").is_empty());
    }

    #[test]
    fn resume_view_lines_render_time_cwd_title_turns_and_ro() {
        let home = dirs::home_dir().unwrap_or_default();
        let cwd = home.join("dev/api").display().to_string();
        let mut newest = resume_item("a", "fix the flaky auth test", Some(&cwd), true, 3);
        let naive = chrono::NaiveDateTime::new(
            chrono::NaiveDate::from_ymd_opt(2026, 11, 7).unwrap(),
            chrono::NaiveTime::from_hms_opt(14, 2, 0).unwrap(),
        );
        newest.mtime = Some(
            chrono::TimeZone::from_local_datetime(&chrono::Local, &naive)
                .single()
                .unwrap(),
        );
        let view = ResumeView {
            all: vec![newest, resume_item("b", "old", None, false, 1)],
            entries: vec![0, 1],
            query: String::new(),
            selected: 0,
        };
        let lines = resume_view_lines(&view, 100, 10);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].to_string().contains("sessions (2)"));
        let row = lines[1].to_string();
        // 14:02 (local), the home-shortened cwd, the quoted title, turns.
        assert!(row.contains("14:02"), "row: {row:?}");
        assert!(row.contains("~/dev/api"), "row: {row:?}");
        assert!(row.contains("\"fix the flaky auth test\""), "row: {row:?}");
        assert!(row.contains("3 turns"), "row: {row:?}");
        assert!(row.contains("RO"), "row: {row:?}");
        assert!(!lines[2].to_string().contains("RO"));
    }

    #[test]
    fn resume_view_lines_truncates_title_and_head_caps() {
        let long = resume_item("a", &"x".repeat(200), Some("/home/u/dev/api"), false, 1);
        let view = ResumeView {
            all: vec![long],
            entries: vec![0],
            query: String::new(),
            selected: 0,
        };
        let lines = resume_view_lines(&view, 40, 6);
        assert_eq!(lines.len(), 2);
        let row = lines[1].to_string();
        // The long title is the truncated part (the row ends with the turn
        // count), and the whole row fits the width.
        assert!(row.contains('…'), "row: {row:?}");
        assert!(row.chars().count() <= 40, "row fits the width: {row:?}");
    }

    #[test]
    fn resume_view_lines_empty_filter_is_a_notice() {
        let view = ResumeView {
            all: vec![resume_item("a", "t", None, false, 1)],
            entries: Vec::new(),
            query: "nope".to_owned(),
            selected: 0,
        };
        let lines = resume_view_lines(&view, 80, 10);
        assert_eq!(lines.len(), 2);
        assert!(lines[1]
            .to_string()
            .contains(&crate::i18n::t("app-no-matching-sessions")));
    }

    // ── Task 084: the quit confirmation and the `basher` tool ────────────

    #[test]
    fn the_exit_confirmation_names_who_asked() {
        assert_eq!(
            exit_choice_line(None),
            crate::i18n::t("app-quit-basher-y-n")
        );
        let asked = exit_choice_line(Some(&crate::i18n::t("app-the-assistant")));
        assert!(asked.contains("the assistant asked to quit Basher"));
        assert!(asked.contains("[y/N]"));
    }

    #[test]
    fn the_exit_confirmation_shares_the_quote_choice_keys() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Accepting is the only way to quit, and it takes an explicit `y`.
        assert_eq!(
            exit_choice_decision(&key(KeyCode::Char('y'))),
            ChoiceDecision::Accept
        );
        assert_eq!(
            exit_choice_decision(&KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            ChoiceDecision::Accept
        );
        // A stray Enter (or Esc, or `n`) declines — the destructive choice
        // must never be the default.
        for code in [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Char('n'),
            KeyCode::Char('N'),
        ] {
            assert_eq!(
                exit_choice_decision(&key(code)),
                ChoiceDecision::Decline,
                "{code:?} must decline"
            );
        }
        // Anything else keeps the gate open, and a modified key is never an
        // acceptance (`Ctrl+Y` is a shell binding) — except Ctrl+Q, the app's
        // own quit chord, which an already-open gate reads as a yes.
        assert_eq!(
            exit_choice_decision(&key(KeyCode::Char('x'))),
            ChoiceDecision::Keep
        );
        assert_eq!(
            exit_choice_decision(&KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)),
            ChoiceDecision::Keep
        );
        assert_eq!(
            exit_choice_decision(&KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
            ChoiceDecision::Accept
        );
    }

    #[test]
    fn only_the_bare_exit_words_are_intercepted_in_ai_mode() {
        for word in ["exit", "quit", "logout", "EXIT", "  Quit  "] {
            assert!(is_exit_word(word), "{word:?} must ask");
        }
        // Prose that merely contains the word is the assistant's: the app must
        // not quit on "how do I exit vim" or on a command that starts with it.
        for word in [
            "",
            "exits",
            "exit vim",
            "how do I exit vim",
            "quitter",
            "reboot",
        ] {
            assert!(!is_exit_word(word), "{word:?} must reach the assistant");
        }
    }

    #[test]
    fn the_assistant_action_lands_on_the_turn_and_not_the_transcript() {
        let (_gate_tx, _gate_rx) = channel::<ApprovalDecision>();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::AppActionRequested {
            action: AppAction::Quit,
        }]);
        ready.recv().expect("thread ran");
        let (reason, _dirty) = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(reason.is_none(), "an app action is not a turn end");
        assert_eq!(turn.pending_app_action, Some(AppAction::Quit));
        // It adds no transcript step of its own: the `basher` tool call is
        // already the visible step.
        assert!(turn.activity.is_empty());
        assert!(turn.notes.is_empty());
    }

    #[test]
    fn a_second_action_replaces_the_first() {
        let (_gate_tx, _gate_rx) = channel::<ApprovalDecision>();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::AppActionRequested {
                action: AppAction::Commands,
            },
            AgentEvent::AppActionRequested {
                action: AppAction::Settings,
            },
        ]);
        ready.recv().expect("thread ran");
        let _ = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(turn.pending_app_action, Some(AppAction::Settings));
    }

    // ── Task 021: trust prefixes, describe, danger highlighting ──────────
    /// A turn with a scripted agent thread: the events are queued, then the
    /// ready channel is signaled, so a drain can be tested deterministically.
    fn scripted_turn(events: Vec<AgentEvent>) -> (ActiveTurn, Receiver<()>) {
        let (ready_tx, ready_rx) = channel();
        let thread = AgentThread::spawn(move |tx| {
            for event in events {
                let _ = tx.send(event);
            }
            let _ = ready_tx.send(());
            // Block forever: a finished thread would make the drain
            // synthesize a death reason (task 010 behavior).
            let (_keepalive_tx, keepalive_rx) = channel::<()>();
            let _ = keepalive_rx.recv();
            Ok(())
        });
        let (_outcome_tx, outcome_rx) = channel();
        (
            ActiveTurn {
                prompt: String::new(),
                thread,
                stop: Arc::new(AtomicBool::new(false)),
                state_rx: outcome_rx,
                answer: String::new(),
                answer_context: crate::ai::markdown::BlockContext::new(),
                reasoning: false,
                reasoning_text: String::new(),
                reasoning_expanded: false,
                spinner_frame: 0,
                activity: Vec::new(),
                notes: Vec::new(),
                approval_pending: None,
                reason: None,
                read_only: false,
                policy: ApprovalPolicy::default(),
                started_at: String::new(),
                trust: TrustRules::new(),
                auto_approved: Vec::new(),
                describe_gen: 0,
                describe: DescribeState::Idle,
                compaction: None,
                afk: false,
                afk_windows: Vec::new(),
                go: false,
                auto_ran: 0,
                running_commands: std::collections::HashMap::new(),
                pending_app_action: None,
                running: Vec::new(),
                cancel: None,
                sidecar_info_rx: None,
                session_id: "conv-test".to_owned(),
                denied: false,
            },
            ready_rx,
        )
    }

    /// Task 105: the shared clock runs while a step is in flight and the
    /// loop goes idle again once it finishes — no permanent 100 ms
    /// wakeups. An approval is not "running" (it waits for the user).
    #[test]
    fn the_step_spinner_runs_while_a_step_runs_and_stops_after() {
        let (mut turn, ready) = scripted_turn(vec![]);
        ready.recv().expect("thread ran");
        // A fresh turn: only the reasoning state is pending.
        assert!(turn_spinner_pending(&turn));
        assert!(!turn_step_pending(&turn));
        assert!(turn_spinner_running(&turn));
        // A step starts: the reasoning predicate gives up (a step exists),
        // the step predicate takes over — the clock keeps running.
        turn.activity.push(ActivityEntry {
            call_id: "c1".into(),
            display: "ran: cargo build".into(),
            ok: None,
            auto: false,
            afk_auto: false,
        });
        assert!(!turn_spinner_pending(&turn));
        assert!(turn_step_pending(&turn));
        assert!(turn_spinner_running(&turn));
        // An unanswered approval is not "running".
        turn.approval_pending = Some((1, "git push".to_owned()));
        assert!(!turn_step_pending(&turn));
        assert!(!turn_spinner_running(&turn));
        // The step finishes and the approval is answered: the turn goes
        // back to waiting on the model — the reasoning state is pending
        // again, so the clock keeps running (the model is still working).
        turn.approval_pending = None;
        turn.activity[0].ok = Some(true);
        assert!(!turn_step_pending(&turn));
        assert!(turn_spinner_pending(&turn));
        assert!(turn_spinner_running(&turn));
        // The turn ends: both states are gone — the tick sets no `dirty`,
        // the loop returns to `POLL_TIMEOUT` (idle stays idle).
        turn.reason = Some(FinishReason::FinalAnswer);
        assert!(!turn_spinner_pending(&turn));
        assert!(!turn_step_pending(&turn));
        assert!(!turn_spinner_running(&turn));
    }

    #[test]
    fn drain_events_auto_approves_a_trusted_prefix_without_a_prompt() {
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ApprovalRequested {
                id: 1,
                command: "git status --short".into(),
            },
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: git status --short".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "ok".into(),
                duration_ms: 1,
            },
            AgentEvent::finished(FinishReason::FinalAnswer),
        ]);
        ready.recv().expect("thread ran");
        turn.trust.add("git status");
        let (reason, dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(dirty);
        assert_eq!(reason, Some(FinishReason::FinalAnswer));
        assert_eq!(gate_rx.try_recv(), Ok(ApprovalDecision::Allow));
        assert_eq!(
            gate_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
        assert!(turn.approval_pending.is_none(), "no prompt was shown");
        assert_eq!(turn.activity.len(), 1);
        assert!(turn.activity[0].auto, "the step is tagged");
        assert!(turn.auto_approved.is_empty(), "the record is consumed");
    }

    #[test]
    fn drain_events_hard_deny_keeps_the_prompt_up() {
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::ApprovalRequested {
            id: 1,
            command: "git push --force".into(),
        }]);
        ready.recv().expect("thread ran");
        // A `git` prefix rule CAN exist (git alone is not destructive) —
        // and it must not auto-approve the destructive git command.
        turn.trust
            .push_rule(crate::ai::trust::TrustRule::new(vec!["git".into()]));
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(reason.is_none());
        assert_eq!(
            turn.approval_pending,
            Some((1, "git push --force".to_owned()))
        );
        assert_eq!(
            gate_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty),
            "no decision was sent: the prompt stays up"
        );
        assert!(turn.auto_approved.is_empty());
    }

    #[test]
    fn drain_events_records_a_failed_run_command_on_memory() {
        let (gate_tx, _gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let dir = std::env::temp_dir().join(format!("basher-mem-fail-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let memory = journal::memory::Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", Some(dir.clone()));
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: make clean".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: false,
                output: "no rule to make target".into(),
                duration_ms: 5,
            },
        ]);
        ready.recv().expect("thread ran");
        drain_events(&mut turn, Some(&gate_tx), &describe_rx, &memory);
        let entry = memory
            .lookup("clean the build dir", Some(dir.to_str().unwrap()))
            .unwrap();
        assert_eq!(
            memory.validate(&entry),
            journal::memory::Freshness::Stale,
            "a known non-zero exit marks the pair stale"
        );
        assert!(
            turn.running_commands.is_empty(),
            "the start/finish pairing is consumed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drain_events_a_successful_run_command_keeps_memory_fresh() {
        let (gate_tx, _gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let dir = std::env::temp_dir().join(format!("basher-mem-ok-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let memory = journal::memory::Memory::load(&dir);
        memory.remember("clean the build dir", "make clean", Some(dir.clone()));
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: make clean".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "clean".into(),
                duration_ms: 5,
            },
        ]);
        ready.recv().expect("thread ran");
        drain_events(&mut turn, Some(&gate_tx), &describe_rx, &memory);
        let entry = memory
            .lookup("clean the build dir", Some(dir.to_str().unwrap()))
            .unwrap();
        assert_eq!(memory.validate(&entry), journal::memory::Freshness::Fresh);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn afk_read_only_auto_runs_with_the_auto_tag() {
        // The agent side never gates read-only commands under AFK: the step
        // simply arrives, and the UI tags it `⚙ auto:` (task 025, DC-030).
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: ls -la".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "ok".into(),
                duration_ms: 1,
            },
            AgentEvent::finished(FinishReason::FinalAnswer),
        ]);
        ready.recv().expect("thread ran");
        turn.afk = true;
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(reason, Some(FinishReason::FinalAnswer));
        assert_eq!(
            gate_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
        assert!(turn.approval_pending.is_none());
        assert_eq!(turn.activity.len(), 1);
        assert!(turn.activity[0].afk_auto, "the step is tagged");
        let line = head_lines("", false, &turn.activity, &[], None, &[]);
        assert!(line[0].text.ends_with(&afk_tag()), "{}", line[0].text);
    }

    #[test]
    fn afk_off_read_only_runs_untagged() {
        let (gate_tx, _gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: ls -la".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "ok".into(),
                duration_ms: 1,
            },
            AgentEvent::finished(FinishReason::FinalAnswer),
        ]);
        ready.recv().expect("thread ran");
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(reason, Some(FinishReason::FinalAnswer));
        assert!(!turn.activity[0].afk_auto, "no tag without AFK");
        assert!(!turn.activity[0].auto);
    }

    #[test]
    fn afk_mutating_untrusted_still_prompts() {
        // Under AFK the agent gates every non-read-only command; with no
        // matching trust prefix the prompt stays up (task 025, DC-030).
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::ApprovalRequested {
            id: 7,
            command: "touch new-file".into(),
        }]);
        ready.recv().expect("thread ran");
        turn.afk = true;
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(reason.is_none());
        assert_eq!(
            turn.approval_pending,
            Some((7, "touch new-file".to_owned())),
            "the prompt is up despite AFK"
        );
        assert_eq!(
            gate_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty),
            "no decision was sent"
        );
    }

    #[test]
    fn afk_mutating_trusted_prefix_auto_approves_tagged() {
        // The trust-prefix auto-approval that was inert under the default
        // policy now matters: under AFK the gated mutating command is
        // allowed without a prompt and tagged `⚙ auto-approved` (DC-030).
        // `docker compose up` is mutating (not on the read-only list), so
        // AFK gates it and the `docker compose` prefix rule auto-approves it.
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::ApprovalRequested {
                id: 1,
                command: "docker compose up".into(),
            },
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                name: "run_command".into(),
                display: "ran: docker compose up".into(),
            },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                name: "run_command".into(),
                ok: true,
                output: "ok".into(),
                duration_ms: 1,
            },
            AgentEvent::finished(FinishReason::FinalAnswer),
        ]);
        ready.recv().expect("thread ran");
        turn.afk = true;
        turn.trust.add("docker compose");
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(reason, Some(FinishReason::FinalAnswer));
        assert_eq!(gate_rx.try_recv(), Ok(ApprovalDecision::Allow));
        assert!(turn.approval_pending.is_none(), "no prompt was shown");
        assert!(turn.activity[0].auto, "tagged as trust auto-approved");
        assert!(!turn.activity[0].afk_auto, "the trust tag wins the slot");
    }

    #[test]
    fn afk_destructive_always_prompts_even_with_a_prefix() {
        // The hard-deny set asks under AFK too, even with a matching prefix
        // (task 025, DC-030).
        let (gate_tx, gate_rx) = channel();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::ApprovalRequested {
            id: 1,
            command: "git push --force".into(),
        }]);
        ready.recv().expect("thread ran");
        turn.afk = true;
        turn.trust
            .push_rule(crate::ai::trust::TrustRule::new(vec!["git".into()]));
        let (reason, _dirty) = drain_events(
            &mut turn,
            Some(&gate_tx),
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(reason.is_none());
        assert_eq!(
            turn.approval_pending,
            Some((1, "git push --force".to_owned()))
        );
        assert_eq!(
            gate_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
    }

    #[test]
    fn afk_tag_renders_as_a_dim_span() {
        let entry = ActivityEntry {
            call_id: "c1".into(),
            display: "ran: ls -la".into(),
            ok: Some(true),
            auto: false,
            afk_auto: true,
        };
        let lines = head_lines("", false, std::slice::from_ref(&entry), &[], None, &[]);
        let line = head_line_to_line(&lines[0]);
        assert_eq!(line.spans.len(), 2, "{line:?}");
        assert!(line.spans[1].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(line.spans[1].content.as_ref(), afk_tag());
        // The trust tag wins the slot when (never) both would be set.
        let entry = ActivityEntry {
            auto: true,
            afk_auto: true,
            ..entry
        };
        let lines = head_lines("", false, std::slice::from_ref(&entry), &[], None, &[]);
        let line = head_line_to_line(&lines[0]);
        assert_eq!(line.spans[1].content.as_ref(), auto_tag());
    }

    #[test]
    fn drain_events_records_a_compaction_before_the_run() {
        let (_gate_tx, _gate_rx) = channel::<ApprovalDecision>();
        let (_describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![
            AgentEvent::Compacted {
                before: 14_000,
                after: 1_200,
                summary: "Gist of the work.\nBody.".into(),
            },
            AgentEvent::finished(FinishReason::FinalAnswer),
        ]);
        ready.recv().expect("thread ran");
        let (reason, dirty) = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(dirty);
        assert_eq!(reason, Some(FinishReason::FinalAnswer));
        let note = turn.compaction.as_ref().expect("the note is recorded");
        assert_eq!(note.before, 14_000);
        assert_eq!(note.after, 1_200);
        assert!(!note.expanded);
    }

    #[test]
    fn the_compaction_note_line_has_the_card_shape() {
        let note = CompactionNote {
            before: 14_000,
            after: 1_200,
            summary: "Fixed the Makefile build.\nDetails.".into(),
            expanded: false,
        };
        assert_eq!(
            note.line(),
            "┆ context compacted 14k→1.2k tokens — \"Fixed the Makefile build.\""
        );
    }

    #[test]
    fn compaction_can_only_start_with_a_conversation_and_no_turn() {
        assert!(App::can_compact(true, false));
        assert!(!App::can_compact(false, false), "no conversation");
        assert!(!App::can_compact(true, true), "a turn owns the keyboard");
    }

    #[test]
    fn the_compacted_event_applies_to_the_transcript_state() {
        let mut answer = String::new();
        let mut context = crate::ai::markdown::BlockContext::new();
        let mut reasoning = false;
        let mut reasoning_text = String::new();
        let mut activity = Vec::new();
        let mut notes = Vec::new();
        let mut compaction = None;
        apply_event_to_turn(
            &mut answer,
            &mut context,
            &mut reasoning,
            &mut reasoning_text,
            &mut activity,
            &mut notes,
            &mut compaction,
            AgentEvent::Compacted {
                before: 9_000,
                after: 800,
                summary: "A gist.".into(),
            },
        );
        assert_eq!(
            compaction.as_ref().map(|n| (n.before, n.after)),
            Some((9_000, 800))
        );
    }

    #[test]
    fn drain_events_pumps_the_describe_result_for_the_current_generation() {
        let (_gate_tx, _gate_rx) = channel::<ApprovalDecision>();
        let (describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(vec![AgentEvent::ApprovalRequested {
            id: 1,
            command: "rm -rf /tmp/x".into(),
        }]);
        ready.recv().expect("thread ran");
        turn.describe_gen = 2;
        describe_tx.send((1, Ok("stale".to_owned()))).expect("send");
        describe_tx
            .send((2, Ok("removes the tree".to_owned())))
            .expect("send");
        let (reason, dirty) = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert!(reason.is_none());
        assert!(dirty);
        assert_eq!(
            turn.describe,
            DescribeState::Ready("removes the tree".to_owned())
        );
    }

    #[test]
    fn drain_events_drops_a_describe_result_after_the_prompt_closed() {
        let (_gate_tx, _gate_rx) = channel::<ApprovalDecision>();
        let (describe_tx, describe_rx) = channel();
        let (mut turn, ready) = scripted_turn(Vec::new());
        ready.recv().expect("thread ran");
        turn.describe_gen = 1;
        // No pending approval: the result arrives too late and is dropped.
        describe_tx.send((1, Ok("late".to_owned()))).expect("send");
        let (_reason, _dirty) = drain_events(
            &mut turn,
            None,
            &describe_rx,
            &journal::memory::Memory::disabled(),
        );
        assert_eq!(turn.describe, DescribeState::Idle);
    }

    #[test]
    fn approval_line_highlights_destructive_tokens_in_red() {
        let line = approval_line("rm -rf /tmp/x", false);
        let danger = Style::default()
            .fg(theme::ansi(1))
            .add_modifier(Modifier::REVERSED)
            .bold();
        let base = Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED);
        let spans = &line.spans;
        assert!(spans[0].content.to_string().ends_with("allow? [y/N/d/a] "));
        let rm = &spans[1];
        assert_eq!(rm.content.to_string(), "rm");
        assert_eq!(rm.style, danger, "the destructive token is red");
        // The rest of the command keeps the reverse-video base style.
        for span in &spans[2..] {
            assert_eq!(span.style, base);
        }
    }

    #[test]
    fn approval_line_without_danger_keeps_the_base_style() {
        let line = approval_line("ls -la", false);
        let base = Style::default()
            .fg(theme::fg())
            .add_modifier(Modifier::REVERSED);
        let spans = &line.spans;
        assert!(spans.len() >= 2);
        for span in &spans[1..] {
            assert_eq!(span.style, base, "no red token for a clean command");
        }
        // The tokens are all present.
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(text.ends_with("ls -la"));
    }

    #[test]
    fn head_lines_tag_auto_approved_steps_with_the_dim_tag() {
        let entries = vec![ActivityEntry {
            call_id: "c1".into(),
            display: "ran: git status".into(),
            ok: Some(true),
            auto: true,
            afk_auto: false,
        }];
        let lines = head_lines("", false, &entries, &[], None, &[]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.starts_with("> ran: git status ✓"));
        assert!(lines[0].text.ends_with(&auto_tag()));
        let line = head_line_to_line(&lines[0]);
        let spans = &line.spans;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].content.to_string(), auto_tag());
        assert_eq!(spans[1].style, auto_tag_style());
    }

    #[test]
    fn head_lines_without_auto_tag_stay_single_span() {
        let entries = vec![ActivityEntry {
            call_id: "c1".into(),
            display: "ran: ls".into(),
            ok: Some(true),
            auto: false,
            afk_auto: false,
        }];
        let lines = head_lines("", false, &entries, &[], None, &[]);
        let line = head_line_to_line(&lines[0]);
        assert_eq!(line.spans.len(), 1);
    }

    /// The describe pipeline (task 021) against a stub model server: the
    /// describe prompt goes out, the one-line content comes back sanitized
    /// (same call shape as `request_description` uses — the ghost pattern).
    #[test]
    fn describe_call_round_trips_through_a_stub_server() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let body = serde_json::json!({
            "choices": [{ "message": { "content": "removes the target tree\n(second line dropped)" } }]
        })
        .to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let port = listener.local_addr().expect("stub addr").port();
        let response = response.clone();
        let received = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let received_clone = received.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                // Read the (small, single-segment) request, then answer.
                // No second read: the client keeps the connection open.
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let n = stream.read(&mut tmp).unwrap_or(0);
                buf.extend_from_slice(&tmp[..n]);
                if let Ok(text) = std::str::from_utf8(&buf) {
                    received_clone.lock().unwrap().push_str(text);
                }
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = LlmClient::new(format!("http://127.0.0.1:{port}"), None).with_model("stub");
        let description = client
            .chat(
                &describe_messages("rm -rf /tmp/x", "en"),
                DESCRIBE_MAX_TOKENS,
                0.0,
            )
            .map(|text| sanitize_description(&text))
            .expect("chat against the stub");
        assert_eq!(description, "removes the target tree");
        let request = received.lock().unwrap().clone();
        assert!(
            request.contains("rm -rf /tmp/x"),
            "the command is in the request"
        );
        assert!(
            request.contains("one short sentence"),
            "the describe system prompt is used"
        );
    }
}
