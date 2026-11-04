//! PTY management: spawn the user's shell in a pseudo-terminal.
//!
//! A background thread reads the PTY master into an `mpsc` channel so the main
//! event loop can drain output without blocking. Keystrokes are written back to
//! the master through a shared, lockable writer handle.

use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use portable_pty::{CommandBuilder, PtySize};

use crate::error::AppError;

/// Default shell used when `$SHELL` is unset.
const DEFAULT_SHELL: &str = "/bin/bash";

/// A PTY-backed shell process plus the handles the app needs to drive it.
pub struct Pty {
    /// Child process handle (kept alive so the shell is not reaped early).
    child: Box<dyn portable_pty::Child + Send>,
    /// Master handle used to resize the PTY (sends SIGWINCH to the shell).
    master: Box<dyn portable_pty::MasterPty + Send>,
    /// Shared, lockable writer for sending keystrokes into the PTY.
    writer: Arc<Mutex<dyn Write + Send>>,
    /// Receiver for output chunks produced by the reader thread.
    pub receiver: Receiver<Vec<u8>>,
}

/// Handle for writing input into the PTY. Cheap to clone (shares the writer).
#[derive(Clone)]
pub struct PtyWriter {
    inner: Arc<Mutex<dyn Write + Send>>,
}

impl PtyWriter {
    /// Write raw bytes into the PTY.
    pub fn write(&self, bytes: &[u8]) -> Result<(), AppError> {
        let mut guard = self.inner.lock().map_err(|err| {
            AppError::Spawn(format!("PTY writer lock poisoned: {err}"))
        })?;
        guard
            .write_all(bytes)
            .and_then(|()| guard.flush())
            .map_err(|err| AppError::Spawn(format!("failed to write to PTY: {err}")))
    }
}

impl Pty {
    /// Spawn `$SHELL` (default `/bin/bash`) as an interactive login shell
    /// (`-i -l`) inside a PTY of the given size, and start the reader thread.
    pub fn spawn(rows: u16, cols: u16) -> Result<Self, AppError> {
        let pty_system = portable_pty::native_pty_system();
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair =
            pty_system.openpty(size).map_err(|err| AppError::Pty(err.to_string()))?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| DEFAULT_SHELL.to_owned());
        let mut cmd = CommandBuilder::new(&shell);
        cmd.args(["-i", "-l"]);
        // Advertise a modern terminal so bash and apps emit full color / xterm
        // sequences that our alacritty state machine understands.
        cmd.env("TERM", "xterm-256color");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| AppError::Spawn(format!("spawn_command failed: {err}")))?;

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| AppError::Spawn(format!("try_clone_reader failed: {err}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| AppError::Spawn(format!("take_writer failed: {err}")))?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        spawn_reader_thread(reader, tx);

        Ok(Self {
            child,
            master: pair.master,
            writer: Arc::new(Mutex::new(writer)),
            receiver: rx,
        })
    }

    /// A cloneable handle for writing keystrokes into the PTY.
    #[must_use]
    pub fn writer(&self) -> PtyWriter {
        PtyWriter {
            inner: Arc::clone(&self.writer),
        }
    }

    /// Resize the PTY (sends SIGWINCH to the shell).
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), AppError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| AppError::Resize(err.to_string()))
    }

    /// Kill the shell child process.
    pub fn kill(&mut self) -> Result<(), AppError> {
        self.child
            .kill()
            .map_err(|err| AppError::Spawn(format!("failed to kill PTY child: {err}")))
    }
}

/// Start a background thread that reads the PTY master until EOF and forwards
/// each chunk to the channel.
fn spawn_reader_thread(
    mut reader: Box<dyn Read + Send>,
    tx: Sender<Vec<u8>>,
) {
    let result = std::thread::Builder::new()
        .name("pty-reader".to_owned())
        .spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break, // EOF: the shell closed.
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break; // Receiver dropped; stop reading.
                        }
                    },
                    Err(_) => break, // Read error; stop reading.
                }
            }
        });
    // A failed thread spawn is non-fatal: the channel simply stays empty and the
    // app degrades to a static screen rather than panicking.
    if result.is_err() {
        eprintln!("warning: failed to spawn the PTY reader thread");
    }
}
