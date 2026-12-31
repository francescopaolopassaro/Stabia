// Stabia Core — Agent engine, sessions, LLM abstraction, tools, jobs, hooks, MCP, memory,
// permissions, config, storage, exports, compressor, privacy guard.
// No UI dependencies — pure logic crate that works on Windows, Linux, macOS.

pub mod free_router;
pub mod pkl;
pub mod plugins;
pub mod a365;
pub mod schedules;
pub mod secrets;
pub mod agents;
pub mod browser;
pub mod tools;
pub mod decision;
pub mod model_market;
pub mod peers;
pub mod sessions;
pub mod llm;
pub mod jobs;
pub mod hooks;
pub mod mcp;
pub mod memory;
pub mod permissions;
pub mod config;
pub mod storage;
pub mod exports;
pub mod helpers;
pub mod compressor;
pub mod privacy_guard;

pub use agents::Agent;
pub use sessions::{Session, SessionManager};
pub use llm::{LlmProvider, ChatMessage, ChatRole, ToolDefinition, LlmResponse, LlmStreamChunk, ContextWindow, FailoverRouter};
pub use permissions::{PermissionGate, PermissionPolicy};
pub use config::ConfigStore;
pub use compressor::*;
pub use privacy_guard::*;

/// Where settings, memory and sessions are kept: `~/.stabia`, or the folder named by `STABIA_HOME`, for a
/// program that runs Stabia on behalf of several people.
pub fn home() -> std::path::PathBuf {
    match std::env::var_os("STABIA_HOME").filter(|h| !h.is_empty()) {
        Some(folder) => folder.into(),
        None => dirs::home_dir().unwrap_or_default().join(".stabia"),
    }
}
