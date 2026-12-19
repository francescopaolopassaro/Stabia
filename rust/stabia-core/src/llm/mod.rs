// LLM abstraction layer — trait and types that work on any platform.
// This module defines the HAL for all cloud and local model providers.

pub mod traits;
pub mod models;
pub mod context_window;
pub mod failover;

pub use traits::{LlmProvider, UsageStats};
pub use models::*;
pub use context_window::ContextWindow;
pub use failover::FailoverRouter;
