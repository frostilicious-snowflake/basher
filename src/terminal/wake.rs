//! A wake pipe: the PTY reader thread pokes it when shell output arrives, so
//! the main event loop returns from its wait *immediately* instead of waiting
//! out a poll timeout (task 063).
//!
//! Before this, the loop only drained PTY output at the top of each iteration
//! and blocked in a crossterm poll on the tty between iterations — nothing
//! connected the reader thread's channel to the wait. Shell output was
//! therefore only noticed at the next timeout: a `POLL_TIMEOUT` of 16 ms, with
//! a one-shot 2 ms "echo poll" that only helped when the echo landed inside
//! 2 ms. A keystroke whose echo (or any app response) took longer than that
//! cost the full 16 ms — the machine-dependent typing lag the owner reported.
//!
//! The wake is a self-pipe: the reader thread writes one byte after each chunk
//! (`signal`), the main loop polls the read end alongside the tty
//! (`read_fd`), and drains it when it fires (`drain`). It is unix-only; off
//! unix the loop keeps timeout polling (the Windows ConPTY path is tier 3,
//! DC-025).

#[cfg(unix)]
mod imp {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::sync::Arc;

    /// The two ends of the self-pipe. Owned for the app's lifetime.
    struct Inner {
        read: OwnedFd,
        write: OwnedFd,
    }

    /// A self-pipe shared by the PTY reader thread (writer) and the main loop
    /// (reader). Cheap to clone (an `Arc`); a failed creation degrades to a
    /// no-op wake (`read_fd` is `None`), never a hard error — the loop then
    /// keeps its timeout behavior.
    #[derive(Clone)]
    pub struct Wake {
        inner: Option<Arc<Inner>>,
    }

    impl Wake {
        /// Create the self-pipe. Best-effort: any failure yields a disabled
        /// wake rather than an error.
        #[must_use]
        pub fn new() -> Self {
            let mut fds = [0 as RawFd; 2];
            // SAFETY: `fds` is a valid two-element array for `pipe`.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Self { inner: None };
            }
            let (read_fd, write_fd) = (fds[0], fds[1]);
            for fd in [read_fd, write_fd] {
                // Both ends non-blocking (a full pipe must never block the
                // reader thread) and close-on-exec.
                // SAFETY: valid owned descriptors; F_GETFL/F_SETFL and
                // F_SETFD are safe for them.
                unsafe {
                    let flags = libc::fcntl(fd, libc::F_GETFL);
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
            }
            // SAFETY: `pipe` returned two fresh owned descriptors.
            let read = unsafe { OwnedFd::from_raw_fd(read_fd) };
            let write = unsafe { OwnedFd::from_raw_fd(write_fd) };
            Self {
                inner: Some(Arc::new(Inner { read, write })),
            }
        }

        /// The read end, for the main loop's `poll(2)`; `None` when the wake
        /// is disabled (creation failed).
        #[must_use]
        pub fn read_fd(&self) -> Option<i32> {
            self.inner.as_ref().map(|inner| inner.read.as_raw_fd())
        }

        /// Poke the loop (the PTY reader thread). Never blocks: a full pipe
        /// just means a wake is already pending.
        pub fn signal(&self) {
            let Some(inner) = &self.inner else {
                return;
            };
            // SAFETY: a one-byte write to a valid owned descriptor; the
            // return value is deliberately ignored (EAGAIN means "already
            // pending").
            unsafe {
                let _ = libc::write(inner.write.as_raw_fd(), c"".as_ptr().cast(), 1);
            }
        }

        /// Drain all pending wake bytes (the main loop, after a wake fired).
        pub fn drain(&self) {
            let Some(inner) = &self.inner else {
                return;
            };
            let mut buf = [0u8; 64];
            loop {
                // SAFETY: a read into a valid stack buffer of the given size.
                let n = unsafe {
                    libc::read(inner.read.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len())
                };
                if n <= 0 {
                    break;
                }
            }
        }
    }

    impl Default for Wake {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(not(unix))]
mod imp {
    /// Off unix there is no wake pipe: the loop keeps timeout polling (the
    /// Windows ConPTY path is tier 3, DC-025).
    #[derive(Clone, Default)]
    pub struct Wake;

    impl Wake {
        #[must_use]
        pub fn new() -> Self {
            Self
        }
        #[must_use]
        pub fn read_fd(&self) -> Option<i32> {
            None
        }
        pub fn signal(&self) {}
        pub fn drain(&self) {}
    }
}

pub use imp::Wake;

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh wake is idle; after `signal` the read end becomes readable and
    /// `drain` empties it. Unix only (the wake is a no-op elsewhere).
    #[test]
    #[cfg(unix)]
    fn signal_makes_the_read_end_readable_and_drain_clears_it() {
        let wake = Wake::new();
        let Some(fd) = wake.read_fd() else {
            return; // pipe creation failed in this environment: nothing to test
        };
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, zero timeout.
        assert_eq!(
            unsafe { libc::poll(&mut pfd, 1, 0) },
            0,
            "idle wake readable"
        );
        wake.signal();
        // SAFETY: as above.
        assert!(
            unsafe { libc::poll(&mut pfd, 1, 0) } > 0,
            "signaled wake not readable"
        );
        wake.drain();
        // SAFETY: as above.
        assert_eq!(
            unsafe { libc::poll(&mut pfd, 1, 0) },
            0,
            "drained wake still readable"
        );
    }

    /// The non-unix stub is a safe no-op.
    #[test]
    #[cfg(not(unix))]
    fn stub_wake_is_a_noop() {
        let wake = Wake::new();
        wake.signal();
        wake.drain();
        assert_eq!(wake.read_fd(), None);
    }
}
