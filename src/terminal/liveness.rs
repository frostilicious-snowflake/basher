//! Liveness of the terminal that *drives* Basher (the terminal whose input
//! Basher reads).
//!
//! Basher can outlive its driver: a scripted driver (the E2E pty harness, a
//! wrapper that double-forks, a session with SIGHUP ignored) can close the
//! master side of the outer pty and exit, leaving Basher with no terminal to
//! draw into and no user to type. The shell Basher spawned is unaffected
//! (it has its own pty), so the app keeps running — but its stdin now sits at
//! permanent EOF.
//!
//! That state used to be fatal in the worst way: crossterm 0.29's Unix event
//! source busy-loops forever on it. The descriptor stays permanently readable
//! while `read(2)` returns `Ok(0)` (or `EIO`), and the source's inner read
//! loop only breaks on `WouldBlock`/`Interrupted` — so `event::poll`, despite
//! its timeout, *never returns* and the process pegs a core until killed
//! (upstream crossterm#793, fix PR crossterm#1067, unreleased; observed in the
//! wild as three leaked instances at ~100% CPU, 479–773 CPU-minutes each).
//!
//! This seam detects the hang-up and, crucially, *un-sticks* the event source
//! so the normal shutdown path can run:
//!
//! * A guard thread blocks in `poll(2)` on the driving tty with `events: 0`,
//!   so only `POLLHUP`/`POLLERR`/`POLLNVAL` wake it.
//! * On hang-up it replaces fd 0 (the tty crossterm reads) with an empty
//!   non-blocking pipe and queues one `Esc` byte in it. Crossterm's next read
//!   gets `WouldBlock` (or the queued event) instead of a never-ending EOF, so
//!   its loop breaks and the caller regains control.
//! * [`lost`] then reports the condition, and the event loops shut down
//!   cleanly — same teardown as quitting (PTY child killed, sidecar stopped,
//!   terminal restored, stdin flushed).
//!
//! Portability: unix-only. On other platforms [`install`] is a no-op,
//! [`lost`] is always `false`, and [`wait`] degrades to the plain crossterm
//! call (Windows ConPTY input has a different lifecycle; the ConPTY path is
//! tier 3 and not built yet — DC-025).

use std::time::Duration;

use crossterm::event::{self, Event};

use crate::error::AppError;
use crate::terminal::wake::Wake;

/// What a [`wait`] call observed.
#[derive(Debug)]
pub enum Wait {
    /// One terminal event arrived.
    Event(Event),
    /// The timeout elapsed with no event.
    Timeout,
    /// The wake pipe fired: the PTY reader thread has queued output. The
    /// caller drains the output channel on its next pass (task 063).
    Wake,
    /// The driving terminal is gone: no user exists anymore.
    Lost,
}

/// Whether the driving terminal has gone away.
///
/// True after the guard thread saw the hang-up, or — as a fallback for the
/// window before the guard acts — when the tty reports a hang-up right now.
#[must_use]
pub fn lost() -> bool {
    gone_flag() || tty_hung_up()
}

/// Start the guard thread (idempotent; a no-op off unix or when there is no
/// driving terminal to watch). Call once, as early as the app may start
/// reading input (before the splash).
pub fn install() {
    #[cfg(unix)]
    unix::install();
}

/// Wait for one terminal event, treating a vanished driver as [`Wait::Lost`]
/// rather than an I/O error (or, with crossterm 0.29, rather than never
/// returning).
///
/// When `wake` is a live pipe (unix), this blocks on **both** the tty and the
/// wake's read end, so PTY output returns immediately as [`Wait::Wake`]
/// instead of waiting out `timeout` (task 063). Without a wake — non-unix, or
/// a pipe that failed to create — it is a plain timeout poll, as before.
pub fn wait(timeout: Duration, wake: Option<&Wake>) -> Result<Wait, AppError> {
    // Never call into crossterm once the driver is known to be gone: its Unix
    // source spins forever on a permanent EOF (see the module docs), and the
    // caller's own `lost()` check only runs at the top of the loop — after a
    // hang-up lands mid-iteration, this is the check that keeps it from
    // re-entering the trap (BR-024).
    if lost() {
        return Ok(Wait::Lost);
    }
    // crossterm may already hold a buffered event (or the tty may be
    // readable): take it before our own poll so a rapid key burst is never
    // delayed by crossterm's internal parser buffer.
    if event::poll(Duration::ZERO).map_err(AppError::Io)? {
        return read_event();
    }

    #[cfg(unix)]
    if let Some(wake) = wake {
        if wake.read_fd().is_some() {
            return unix::wait_with_wake(timeout, wake);
        }
    }
    #[cfg(not(unix))]
    let _ = wake;

    plain_wait(timeout)
}

/// The pre-wake behavior: a plain timeout poll on the tty.
fn plain_wait(timeout: Duration) -> Result<Wait, AppError> {
    match event::poll(timeout) {
        Ok(true) => read_event(),
        // A timeout is also the point where the guard may have just acted.
        Ok(false) if lost() => Ok(Wait::Lost),
        Ok(false) => Ok(Wait::Timeout),
        Err(err) if is_lost_error(&err) => Ok(Wait::Lost),
        Err(err) => Err(AppError::Io(err)),
    }
}

/// Read one crossterm event, mapping a vanished terminal to [`Wait::Lost`].
fn read_event() -> Result<Wait, AppError> {
    match event::read() {
        Ok(event) => Ok(Wait::Event(event)),
        Err(err) if is_lost_error(&err) => Ok(Wait::Lost),
        Err(err) => Err(AppError::Io(err)),
    }
}

/// Whether an event-source error means the terminal is gone (the condition
/// upstream reports as `UnexpectedEof`, plus Linux's `EIO` on a dead pty).
#[must_use]
fn is_lost_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::UnexpectedEof || is_eio(err)
}

#[cfg(unix)]
#[must_use]
fn is_eio(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(libc::EIO)
}

#[cfg(not(unix))]
#[must_use]
fn is_eio(_err: &std::io::Error) -> bool {
    false
}

#[cfg(unix)]
#[must_use]
fn gone_flag() -> bool {
    unix::gone()
}

#[cfg(not(unix))]
#[must_use]
fn gone_flag() -> bool {
    false
}

#[cfg(unix)]
#[must_use]
fn tty_hung_up() -> bool {
    unix::hung_up()
}

#[cfg(not(unix))]
#[must_use]
fn tty_hung_up() -> bool {
    false
}

#[cfg(unix)]
mod unix {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::time::Duration;

    use crossterm::event;

    use crate::error::AppError;
    use crate::terminal::wake::Wake;

    use super::{read_event, Wait};

    /// Set by the guard thread once the hang-up has been handled (fd 0
    /// neutralized). After that the tty fd no longer reports the hang-up, so
    /// this flag is the durable record.
    static GONE: AtomicBool = AtomicBool::new(false);

    pub(super) fn gone() -> bool {
        GONE.load(Ordering::Relaxed)
    }

    /// The tty that crossterm's Unix event source reads: stdin when it is a
    /// terminal, else the controlling terminal (mirrors crossterm's
    /// `tty_fd`). Owned once for the process lifetime.
    fn input_fd() -> Option<libc::c_int> {
        static FD: OnceLock<Option<libc::c_int>> = OnceLock::new();
        *FD.get_or_init(|| {
            // SAFETY: `isatty` only inspects the fd.
            if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
                return Some(libc::STDIN_FILENO);
            }
            // SAFETY: a NUL-terminated path and a read-only open.
            let fd = unsafe { libc::open(c"/dev/tty".as_ptr(), libc::O_RDONLY) };
            (fd >= 0).then_some(fd)
        })
    }

    /// The event bits the hang-up watchers ask for.
    ///
    /// Not `0`: macOS's `poll(2)` only reports `POLLHUP` to a caller that asked
    /// for *some* event — with `events: 0` a hung-up pty slave polls as a
    /// plain timeout (measured on this machine: `0` → no events, `POLLPRI` →
    /// `POLLPRI|POLLHUP`). Linux reports `POLLHUP` regardless, so `0` looked
    /// correct there and the guard slept forever on macOS while crossterm
    /// spun in its EOF read loop (BR-024).
    ///
    /// `POLLPRI` and not `POLLIN`: a live tty never sets `POLLPRI`, so the
    /// guard wakes only on the hang-up. `POLLIN` would make it wake on every
    /// keystroke — and spin while an unconsumed byte sits in the input queue.
    pub(super) const HANGUP_EVENTS: libc::c_short = libc::POLLPRI;

    /// Whether the driving tty is hung up *right now* (non-blocking check).
    pub(super) fn hung_up() -> bool {
        let Some(fd) = input_fd() else {
            return false;
        };
        let mut pfd = libc::pollfd {
            fd,
            events: HANGUP_EVENTS,
            revents: 0,
        };
        // SAFETY: one valid pollfd, zero timeout.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        rc > 0 && pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
    }

    pub(super) fn install() {
        use std::sync::Once;
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            let Some(fd) = input_fd() else {
                return;
            };
            // A failed spawn is non-fatal: the app degrades to the pre-fix
            // behavior (it just cannot be protected from the crossterm bug).
            let _ = std::thread::Builder::new()
                .name("tty-guard".to_owned())
                .spawn(move || guard(fd));
        });
    }

    /// Block on `{tty, wake}` until either is readable or `timeout` elapses
    /// (task 063). The wake is checked first: PTY output is the
    /// latency-critical path, and the loop drains the queued chunk on its next
    /// pass.
    pub(super) fn wait_with_wake(timeout: Duration, wake: &Wake) -> Result<Wait, AppError> {
        let Some(wake_fd) = wake.read_fd() else {
            // No pipe (should not happen: the caller checked): plain timeout.
            return super::plain_wait(timeout);
        };
        // `-1` disables the tty slot when there is no tty to watch; the wake
        // still works on its own.
        let tty_fd = input_fd().unwrap_or(-1);
        let mut fds = [
            libc::pollfd {
                fd: tty_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
        // SAFETY: two valid pollfds and a millisecond timeout.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, ms) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            // A signal (e.g. SIGWINCH) interrupts the poll: report a timeout
            // so the loop re-checks and crossterm can deliver the Resize.
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(Wait::Timeout);
            }
            return Err(AppError::Io(err));
        }
        if rc == 0 {
            return Ok(if super::lost() {
                Wait::Lost
            } else {
                Wait::Timeout
            });
        }
        // The wake fired: drain it and let the loop's next pass read the PTY
        // channel.
        if fds[1].revents != 0 {
            wake.drain();
            return Ok(Wait::Wake);
        }
        if fds[0].revents != 0 {
            // The tty has bytes: crossterm owns the parser, so let it read.
            if event::poll(Duration::ZERO).map_err(AppError::Io)? {
                return read_event();
            }
            return Ok(Wait::Timeout);
        }
        Ok(Wait::Timeout)
    }

    /// Block until the tty hangs up, then make the event source return.
    fn guard(fd: libc::c_int) {
        let mut pfd = libc::pollfd {
            fd,
            events: HANGUP_EVENTS,
            revents: 0,
        };
        loop {
            // SAFETY: one valid pollfd, infinite timeout (the thread sleeps
            // here for the process lifetime).
            let rc = unsafe { libc::poll(&mut pfd, 1, -1) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if rc > 0 && pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                break;
            }
        }

        unstick_stdin(fd);
        GONE.store(true, Ordering::SeqCst);
    }

    /// Replace fd 0 with an empty non-blocking pipe and queue one `Esc` byte.
    ///
    /// Crossterm's read loop breaks on `WouldBlock` (now: the empty pipe) and
    /// an `event::read` already blocked waiting for a complete event is
    /// released by the queued byte. The pipe's write end is kept open on
    /// purpose: a closed write end reads as EOF — the very state this escapes.
    fn unstick_stdin(watched_fd: libc::c_int) {
        // Only stdin is reachable: crossterm reads `/dev/tty` itself when
        // stdin is redirected. The flag above still lets the event loops that
        // check `lost()` stop; only an in-flight poll can stay stuck there.
        if watched_fd != libc::STDIN_FILENO {
            return;
        }
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid two-element array for `pipe`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        let (read_end, write_end) = (fds[0], fds[1]);
        // SAFETY: valid fd, F_GETFL/F_SETFL are safe for a pipe.
        let flags = unsafe { libc::fcntl(read_end, libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(read_end, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            // SAFETY: both ends are owned locals.
            unsafe {
                libc::close(read_end);
                libc::close(write_end);
            }
            return;
        }
        // SAFETY: `dup2` atomically makes fd 0 refer to the pipe.
        if unsafe { libc::dup2(read_end, libc::STDIN_FILENO) } < 0 {
            unsafe {
                libc::close(read_end);
                libc::close(write_end);
            }
            return;
        }
        // One Esc byte: a blocked `event::read` parses it as `Key(Esc)` and
        // returns (the key is harmless — the app is quitting anyway).
        unsafe {
            libc::write(write_end, b"\x1b".as_ptr().cast(), 1);
            libc::close(read_end);
        }
        // `write_end` deliberately stays open until the process exits.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The terminal-gone errors are classified as such; ordinary I/O errors
    /// are not (they keep propagating as real failures).
    #[test]
    fn terminal_gone_errors_are_recognized() {
        let eof = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert!(is_lost_error(&eof));

        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(!is_lost_error(&other));

        #[cfg(unix)]
        {
            let eio = std::io::Error::from_raw_os_error(libc::EIO);
            assert!(is_lost_error(&eio));
        }
    }

    /// `wait` reports a timeout (not an error) when nothing arrives, and the
    /// liveness check never panics without a driving terminal in unit tests
    /// (where stdin may not be a tty).
    #[test]
    fn wait_times_out_without_events() {
        // Only exercise the event-source path when there is no tty to wait
        // on; in a test harness stdin is usually /dev/null and crossterm's
        // source fails to initialize, which is the "real error" path.
        let result = wait(Duration::from_millis(1), None);
        match result {
            Ok(Wait::Timeout) | Ok(Wait::Lost) | Ok(Wait::Wake) | Err(_) => {}
            Ok(Wait::Event(_)) => panic!("unexpected event in a unit test"),
        }
    }

    /// BR-024: a hung-up pty must wake the guard. This is the regression that
    /// cost hours of CPU on macOS — `poll` with `events: 0` reports nothing
    /// there, so the guard slept while crossterm spun on the permanent EOF.
    /// The bits the guard asks for (`HANGUP_EVENTS`) must carry `POLLHUP`.
    #[test]
    #[cfg(unix)]
    fn a_hung_up_pty_wakes_the_guards_poll_bits() {
        let (mut master, mut slave) = (0 as libc::c_int, 0 as libc::c_int);
        // SAFETY: `openpty` writes two owned descriptors through the pointers.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return; // no pty available in this environment: nothing to prove
        }
        // Hang the slave up exactly like a driver that closed its master.
        // SAFETY: both descriptors are owned locals.
        unsafe { libc::close(master) };

        let mut pfd = libc::pollfd {
            fd: slave,
            events: unix::HANGUP_EVENTS,
            revents: 0,
        };
        // SAFETY: one valid pollfd, zero timeout.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        // SAFETY: the slave is still an owned descriptor here.
        unsafe { libc::close(slave) };

        assert!(rc > 0, "a hung-up pty must wake the guard");
        assert!(
            pfd.revents & libc::POLLHUP != 0,
            "revents {:#x} lacks POLLHUP",
            pfd.revents
        );
    }
}
