//! Terminal subsystem: PTY, state machine, and rendering.

// Liveness of the terminal that drives Basher (its stdin): a driverless
// Basher must shut down instead of spinning on crossterm's EOF busy-loop.
pub mod liveness;
pub mod pty;
pub mod render;
pub mod state;
pub mod wake;
