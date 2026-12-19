/// Context window management — tracks token usage and enforces limits.
/// Equivalent to the C# context window tracking from KodinnCli.Core.Llm.

use serde::{Deserialize, Serialize};

/// Configuration for how the context window is managed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextWindow {
    /// Maximum number of tokens allowed in the conversation.
    pub max_tokens: u32,
    /// Number of tokens reserved for the final response.
    pub safety_margin: u32,
}

impl ContextWindow {
    pub fn new(max_tokens: u32) -> Self {
        // Reserve ~10% or at least 1000 tokens as safety margin.
        let safety_margin = std::cmp::max((max_tokens / 10).max(1000), max_tokens - (max_tokens * 90 / 100));
        Self {
            max_tokens,
            safety_margin,
        }
    }

    /// Available tokens before hitting the limit.
    pub fn available(&self) -> u32 {
        self.max_tokens.saturating_sub(self.safety_margin)
    }

    /// Check if adding more content would exceed the window.
    pub fn would_exceed(&self, current_usage: u32, addition: u32) -> bool {
        current_usage + addition > self.available()
    }
}
