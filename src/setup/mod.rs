//! Guided setup flows for optional integrations (task 015).
//!
//! Today: SearXNG (detection probe, user-consented install snippets, config
//! wiring for the `web_search` tool). The logic here is side-effecting but
//! fully parameterized (explicit paths, injectable probes) so the wizard and
//! the unit tests drive it without touching the real machine state.

pub mod fetch;
pub mod searxng;
