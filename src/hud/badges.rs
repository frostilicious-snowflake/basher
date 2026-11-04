//! HUD badges: the version badge and any placeholder badges.

/// The Basher version shown in the HUD (kept in sync with `Cargo.toml`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The version badge text, e.g. `basher v0.1.0`.
#[must_use]
pub fn version_badge() -> String {
    format!("basher v{VERSION}")
}

/// The read-only badge text shown in the HUD when read-only mode is on
/// (DC-017); `None` when the mode is off.
#[must_use]
pub fn read_only_badge(on: bool) -> Option<&'static str> {
    on.then_some("RO")
}
