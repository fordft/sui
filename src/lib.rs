pub mod agent;
pub mod auth;
pub mod charter;
pub mod chatgpt;
pub mod codex;
pub mod config;
pub mod context;
pub mod continuation;
pub mod desktop_bridge;
mod desktop_images;
pub mod desktop_setup;
pub mod events;
pub mod export;
pub mod journal;
pub mod mcp;
pub mod mission;
pub mod permission;
pub mod provider;
pub mod reasoning;
pub mod session;
pub mod skills;
pub mod tools;
pub mod tui;
pub mod types;
pub mod web;

#[cfg(test)]
pub(crate) mod test_http;

/// Serializes unit tests that mutate process env (SUI_HOME / CODEX_HOME /
/// API keys) — env is process-global, so every such test must hold this.
#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
