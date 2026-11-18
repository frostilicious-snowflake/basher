//! Terminal subsystem: PTY, state machine, and rendering.

// Liveness of the terminal that drives Basher (its stdin): a driverless
// Basher must shut down instead of spinning on crossterm's EOF busy-loop.
pub mod liveness;
pub mod pty;
pub mod render;
// Shell integration (task 062): the OSC 7 working-directory protocol — the
// injected prompt wrapper's script text and the scanner that reads its reports
// out of the PTY stream. Platform-agnostic; only Windows *needs* it.
pub mod shell_integration;
pub mod state;
pub mod wake;
