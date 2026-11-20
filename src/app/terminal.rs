//! The App's terminal lifecycle (task 143): raw-mode capture and restore,
//! the alternate-screen teardown sequences, the abnormal-exit and
//! console-control guards, and the signal handlers. Pure OS-level state with
//! no `App` reference: only `libc`, `std`, `crossterm` and the liveness probe
//! cross in.

use std::time::Duration;

use crossterm::event;
#[cfg(windows)]
use crossterm::terminal;

use crate::terminal::liveness;

/// Consume every crossterm event still queued (non-blocking).
///
/// Keystrokes typed while Basher owned the screen — during the splash, the
/// "shell exited" box, or between frames — sit in the kernel's tty input
/// queue. If they are not consumed before the terminal is restored, the
/// parent shell executes them as type-ahead ("doom"). Must always be paired
/// with [`flush_stdin`] before restoring the terminal.
pub(crate) fn drain_pending_events() {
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
pub(crate) fn flush_stdin() {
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
pub(crate) static ORIGINAL_TERMIOS: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

/// Capture the tty's termios attributes (called before raw mode is enabled).
#[cfg(unix)]
pub(crate) fn capture_terminal_state() {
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
pub(crate) fn capture_terminal_state() {}

/// The sequences that put the terminal back the way the user left it: show the
/// cursor, reset the colors twice (SGR default), release the mouse capture and
/// leave the alternate screen. Written straight to the terminal by
/// [`restore_terminal`], byte-for-byte as before task 062.
pub(crate) const RESTORE_SEQUENCES: &[u8] = b"\x1b[?25h\x1b[0m\x1b[0m\x1b[?1000l\x1b[?1049l";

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
pub(crate) fn restore_terminal() {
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
pub(crate) fn write_stdout_bytes(bytes: &[u8]) {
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
pub(crate) fn install_abnormal_exit_guard() {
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
pub(crate) fn install_console_ctrl_handler() {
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
pub(crate) unsafe extern "system" fn console_ctrl_handler(
    ctrl_type: u32,
) -> windows_sys::core::BOOL {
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
pub(crate) fn terminate_process(code: u32) -> ! {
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
pub(crate) fn install_signal_handler(signal: i32, handler: extern "C" fn(i32)) {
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
pub(crate) extern "C" fn sigint_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(130);
    }
}

/// SIGTERM handler: restore the terminal, then exit with the conventional
/// 128+SIGTERM code (see [`sigint_handler`] for why `_exit`).
#[cfg(unix)]
pub(crate) extern "C" fn sigterm_handler(_signal: i32) {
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
pub(crate) extern "C" fn sighup_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(129);
    }
}

/// SIGQUIT handler (task 088, DC-075): the same restore-then-exit as SIGHUP
/// (128+SIGQUIT). Raw mode disables ISIG, so an in-terminal Ctrl+\ is a key
/// event, not this signal — only an external `kill -QUIT` reaches it.
#[cfg(unix)]
pub(crate) extern "C" fn sigquit_handler(_signal: i32) {
    restore_terminal();
    unsafe {
        libc::_exit(131);
    }
}
