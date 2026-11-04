//! The application orchestrator: owns the terminal, PTY, and HUD state and runs
//! the event-driven main loop.
//!
//! The loop is intentionally low-CPU: it polls crossterm with a short timeout,
//! drains PTY output into the alacritty state machine, forwards input to the PTY,
//! and only redraws when something is dirty or the 1s HUD tick has elapsed.

use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::CursorShape;
use crossterm::cursor::Show;
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders};
use ratatui::Terminal;

use crate::ai::seam::CommandNotFoundDetector;
use crate::error::AppError;
use crate::hud;
use crate::input::{self, InputAction};
use crate::terminal::pty::Pty;
use crate::terminal::render;
use crate::terminal::state::{pty_size, TerminalState};
use crate::theme;

/// Crossterm poll timeout — approx. a 60fps cadence, but we never spin when idle.
const POLL_TIMEOUT: Duration = Duration::from_millis(16);
/// HUD refresh cadence.
const HUD_TICK: Duration = Duration::from_millis(1000);

/// Consume every crossterm event still queued (non-blocking).
///
/// Keystrokes typed while Basher owned the screen — during the splash, the
/// "shell exited" box, or between frames — sit in the kernel's tty input queue.
/// If they are not consumed before the terminal is restored, the parent shell
/// executes them as type-ahead ("doom"). Must always be paired with
/// [`flush_stdin`] before restoring the terminal.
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

/// The running application state.
struct App {
    terminal: Terminal<CrosstermBackend<std::io::Stdout>>,
    pty: Pty,
    state: TerminalState,
    seam: CommandNotFoundDetector,
    dirty: bool,
    last_hud: Instant,
}

/// Run the Basher terminal application until the user quits.
///
/// `typeahead` carries key bytes collected by the splash (keys typed while the
/// splash was up); they are forwarded into the PTY shell on start.
pub fn run(typeahead: &[u8]) -> Result<(), AppError> {
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Show).map_err(AppError::Io)?;

    let result = run_inner(typeahead);

    // Always restore the terminal, even on error, and never leak queued
    // keystrokes into the parent shell as type-ahead: anything typed while
    // Basher owned the screen (splash, "shell exited" box, quit keypress) is
    // discarded here, not replayed into the user's real shell. Colors are also
    // reset explicitly: Basher's dark SGR state must not become the parent
    // shell's "default" (dark-on-dark typed text).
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
fn run_inner(typeahead: &[u8]) -> Result<(), AppError> {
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
        dirty: true,
        last_hud: Instant::now(),
    };
    loop {
        // Drain all pending PTY output into the state machine and the AI seam.
        while let Ok(chunk) = app.pty.receiver.try_recv() {
            app.seam.feed(&chunk);
            app.state.feed(&chunk);
            app.dirty = true;
        }

        // Refresh the HUD once per second.
        if app.last_hud.elapsed() >= HUD_TICK {
            app.last_hud = Instant::now();
            app.dirty = true;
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
                Event::Key(key) => match input::from_key(key) {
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
                },
                Event::Paste(text) => {
                    if let InputAction::Raw(bytes) = input::from_paste(&text) {
                        writer.write(&bytes)?;
                    }
                }
                Event::Mouse(mouse) => match input::from_mouse(mouse) {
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

    /// Draw the terminal grid (below the HUD) plus the HUD row, and position the
    /// hardware cursor at the shell's cursor.
    fn draw(&mut self) -> Result<(), AppError> {
        let full = self.terminal.size().map_err(AppError::Io)?;
        let full_rect = Rect::new(0, 0, full.width, full.height);
        let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]);
        let areas = chunks.split(full_rect);
        let hud_area: Rect = areas[0];
        let term_area: Rect = areas[1];

        let term = self.state.term();

        self.terminal
            .draw(|f| {
                // Reset the buffer so stale cells from the previous frame do not
                // persist (we redraw the full grid every frame).
                f.buffer_mut().reset();

                // Terminal grid.
                render::draw(f, term, term_area);

                // Position the hardware cursor at the shell's cursor, if visible.
                let content = term.renderable_content();
                let offset = term.grid().display_offset();
                if content.cursor.shape != CursorShape::Hidden {
                    if let Some(viewport) =
                        alacritty_terminal::term::point_to_viewport(offset, content.cursor.point)
                    {
                        let x = term_area.x + viewport.column.0 as u16;
                        let y = term_area.y + viewport.line as u16;
                        f.set_cursor_position(ratatui::layout::Position { x, y });
                    }
                }

                // HUD row on top.
                hud::draw(f, hud_area);
            })
            .map_err(AppError::Io)?;

        Ok(())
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

    /// Terminate the PTY child process.
    fn cleanup(&mut self) {
        if let Err(err) = self.pty.kill() {
            eprintln!("warning: failed to kill PTY child: {err}");
        }
    }
}
