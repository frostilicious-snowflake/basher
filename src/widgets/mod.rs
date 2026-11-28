//! Reusable TUI widgets.
//!
//! Widget state is kept pure (no terminal access) so it is unit-testable;
//! rendering reads the state and paints into a ratatui `Frame`.

pub mod combobox;
pub mod layout;
