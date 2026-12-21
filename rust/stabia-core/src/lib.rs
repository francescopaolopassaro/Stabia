// Stabia Core — Agent engine, sessions, LLM abstraction, tools, jobs, hooks, MCP, memory,
// permissions, config, storage, exports, compressor, privacy guard.
// No UI dependencies — pure logic crate that works on Windows, Linux, macOS.

pub mod pkl;
pub mod agents;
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

pub use agents::AgentHost;
pub use sessions::{Session, SessionManager};
pub use llm::{LlmProvider, ChatMessage, ChatRole, ToolDefinition, LlmResponse, LlmStreamChunk, ContextWindow, FailoverRouter};
pub use permissions::PermissionPolicy;
pub use config::ConfigStore;
pub use compressor::*;
pub use privacy_guard::*;
