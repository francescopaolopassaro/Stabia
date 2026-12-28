//! The interface every model provider implements.

use std::pin::Pin;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::models::*;

/// Stream of response events.
pub type LlmStream = Pin<Box<dyn Stream<Item = Result<LlmStreamChunk, ProviderError>> + Send>>;

#[async_trait]
pub trait LlmProvider: Send + Sync {
    /// Unique identifier of this configured instance.
    fn provider_id(&self) -> &str;

    fn display_name(&self) -> &str;

    fn model_id(&self) -> &str;

    fn supports_tool_calling(&self) -> bool {
        true
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    /// Starts a request. Errors that happen before the first byte of the answer are returned
    /// here, so that a caller can fall back to another provider.
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError>;

    /// The whole answer of one request.
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmResponse, ProviderError> {
        collect(self.chat_stream(messages, tools, cancel).await?).await
    }

    /// Model ids the endpoint offers; empty when it cannot say.
    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(Vec::new())
    }
}

/// Folds a stream into a response.
pub async fn collect(mut stream: LlmStream) -> Result<LlmResponse, ProviderError> {
    let mut response = LlmResponse::default();
    let mut thinking = String::new();
    while let Some(chunk) = stream.next().await {
        match chunk? {
            LlmStreamChunk::TextDelta(t) => response.text.push_str(&t),
            LlmStreamChunk::ThinkingDelta(t) => thinking.push_str(&t),
            LlmStreamChunk::ThinkingBlock(b) => response.thinking_blocks.push(b),
            LlmStreamChunk::ToolCall(c) => response.tool_calls.push(c),
            LlmStreamChunk::Notice(_) => {}
            LlmStreamChunk::Done { stop_reason, usage } => {
                response.stop_reason = stop_reason;
                response.usage = usage;
                response.thinking = (!thinking.is_empty()).then_some(thinking);
                return Ok(response);
            }
        }
    }
    Err(ProviderError::InvalidResponse(
        "the stream ended before the answer was complete".into(),
    ))
}

/// Errors of provider communication.
#[derive(thiserror::Error, Debug)]
pub enum ProviderError {
    #[error("network error: {0}")]
    Network(String),

    #[error("{provider} answered {status}: {message}")]
    Api {
        provider: String,
        status: u16,
        message: String,
        /// Seconds the server asked to wait.
        retry_after: Option<u64>,
    },

    #[error("invalid response from provider: {0}")]
    InvalidResponse(String),

    #[error("context window exceeded: {0}")]
    ContextExceeded(String),

    #[error("provider unavailable: {0}")]
    Unavailable(String),

    #[error("cancelled")]
    Cancelled,

    #[error("{0}")]
    Other(String),
}

impl ProviderError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for ProviderError {
    fn from(e: reqwest::Error) -> Self {
        // The URL is left out: it can carry a key in its query.
        Self::Network(e.without_url().to_string())
    }
}

/// Running token totals of a session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageStats {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    /// US dollars, as far as the provider reports them.
    #[serde(default)]
    pub cost: f64,
    /// Over the replies that could be timed.
    #[serde(default)]
    pub pace: Pace,
}

impl UsageStats {
    pub fn add(&mut self, usage: &LlmUsage) {
        let clamp = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
        self.prompt_tokens = self.prompt_tokens.saturating_add(clamp(usage.input_tokens));
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(clamp(usage.output_tokens));
        self.total_tokens = self.prompt_tokens.saturating_add(self.completion_tokens);
        self.cost += usage.cost.unwrap_or(0.0);
        self.pace.add(usage.pace);
    }
}
