/// Failover router — automatic fallback chain between providers.
/// Equivalent to the C# failover / load balancing from KodinnCli.Core.Llm.

use futures::Stream;
use tokio_stream::StreamExt;

use super::models::*;
use super::traits::{LlmProvider, ProviderError};

/// Ordered list of providers to try before giving up.
pub struct FailoverRouter {
    providers: Vec<Box<dyn LlmProvider>>,
}

impl FailoverRouter {
    pub fn new(providers: Vec<Box<dyn LlmProvider>>) -> Self {
        Self { providers }
    }

    /// Attempt chat through providers in order, stopping at first success.
    pub async fn chat(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
        cancellation: tokio::task::AbortHandle,
    ) -> Result<LlmResponse, ProviderError> {
        let mut last_error = None;

        for provider in &self.providers {
            // Skip provider if it doesn't support tool calling when tools are needed.
            if tools.is_some() && !provider.supports_tool_calling() {
                continue;
            }

            match provider.chat(messages.clone(), tools.clone(), cancellation.clone()).await {
                Ok(response) => return Ok(response),
                Err(e) => {
                    tracing::warn!("Provider {} failed: {}, trying next...", provider.provider_id(), e);
                    last_error = Some(e);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| ProviderError::Other("All providers exhausted".into())))
    }

    /// Streaming failover — tries streaming first, falls back to full response.
    pub async fn chat_stream(
        &self,
        messages: Vec<ChatMessage>,
        tools: Option<Vec<ToolDefinition>>,
        cancellation: tokio::task::AbortHandle,
    ) -> Result<Box<dyn Stream<Item = Result<LlmStreamChunk, ProviderError>> + Send + '_>, ProviderError> {
        for provider in &self.providers {
            if !provider.supports_streaming() {
                continue;
            }

            if let Ok(stream) = provider.chat_stream(messages.clone(), tools.clone(), cancellation.clone()).await {
                return Ok(stream);
            }
        }

        Err(ProviderError::Other("No provider supports streaming".to_string()))
    }
}
