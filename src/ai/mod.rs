//! AI subsystem: the `command not found` seam, the PTY→VT output filter that
//! hides the 127 line from the grid (DC-019), the sticky AI session state
//! (DC-016/DC-017), and conversation persistence (phase I).

pub mod explain;
pub mod filter;
pub mod markdown;
pub mod persistence;
pub mod screen;
pub mod seam;
pub mod session;
pub mod trust;
