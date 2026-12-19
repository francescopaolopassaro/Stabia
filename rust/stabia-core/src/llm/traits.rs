/// Abstract Hardware Abstraction Layer for all LLM providers.
/// Equivalent to the C# `ILlmProvider` interface from KodinnCli.
/// Supports both synchronous and streaming chat with tool calling.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_stream::Stream;

use super::models::*;

#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Unique identifier for this provider.
    fn provider_id(&self) -> &str;

    /// Human-readable display name.
    fn display_name(&self) -> &str;

    /// Currently configured model identifier.
    fn model_id(&self) -> &str;

    /// Whether this provider supports tool/function calling.
    fn supports_tool_calling(&self) -> bool;

    /// Whether this provider supports streaming responses.
    fn supports_streaming(&self) -> bool;

    /// Complete chat request. Returns full response.
    async fn chat(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
        cancellation: tokio::task::AbortHandle,
    ) -> Result<LlmResponse, ProviderError>;

    /// Streaming chat request. Yields chunks as they arrive.
    async fn chat_stream(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
        cancellation: tokio::task::AbortHandle,
    ) -> Result<Box<dyn Stream<Item = Result<LlmStreamChunk, ProviderError>> + Send + '_>, ProviderError>;

    /// Get usage statistics for this session/provider.
    fn usage(&self) -> UsageStats;

    /// Set model id for this provider.
    fn set_model_id(&mut self, model_id: String);
}

/// Errors that can occur during provider communication.
#[derive(thiserror::Error, Debug)]
pub enum ProviderError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Timeout exceeded")]
    Timeout,

    #[error("Rate limited by provider")]
    RateLimited,

    #[error("Invalid response from provider: {0}")]
    InvalidResponse(String),

    #[error("Authentication failed")]
    AuthFailed,

    #[error("Model not found: {0}")]
    ModelNotFound(String),

    #[error("Context window exceeded")]
    ContextExceeded,

    #[error("Cancelled")]
    Cancelled,

    #[error("Unknown error: {0}")]
    Other(String),
}

/// Token usage statistics for tracking costs and quotas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageStats {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

impl Default for UsageStats {
    fn default() -> Self {
        Self {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
        }
    }
}
