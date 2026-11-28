//! Guided setup flows for optional integrations (task 015).
//!
//! Today: SearXNG (detection probe, user-consented install snippets, config
//! wiring for the `web_search` tool), page fetching (the managed trafilatura
//! or a connected crawl4ai server), and the LLM connection helpers. The logic
//! here is side-effecting but fully parameterized (explicit paths, injectable
//! probes) so the wizard, the settings panel, and the unit tests drive it
//! without touching the real machine state.

pub mod fetch;
pub mod llm;
pub mod probe;
pub mod searxng;
