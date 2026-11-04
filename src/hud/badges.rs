//! HUD badges: the version badge and any placeholder badges.

/// The Basher version shown in the HUD (kept in sync with `Cargo.toml`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The version badge text, e.g. `basher v0.1.0`.
#[must_use]
pub fn version_badge() -> String {
    format!("basher v{VERSION}")
}
