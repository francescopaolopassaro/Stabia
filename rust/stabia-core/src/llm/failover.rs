//! Failover router: an ordered chain of providers.

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::models::*;
use super::traits::{LlmProvider, LlmStream, ProviderError};

/// Tries each provider in order. A provider is abandoned only if its request fails before the
/// answer starts; a half-delivered answer is never silently replaced.
pub struct FailoverRouter {
    providers: Vec<Box<dyn LlmProvider>>,
}

impl FailoverRouter {
    pub fn new(providers: Vec<Box<dyn LlmProvider>>) -> Self {
        Self { providers }
    }
}

#[async_trait]
impl LlmProvider for FailoverRouter {
    fn provider_id(&self) -> &str {
        "failover"
    }

    fn display_name(&self) -> &str {
        "Failover"
    }

    fn model_id(&self) -> &str {
        self.providers.first().map_or("", |p| p.model_id())
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let mut last_error = None;
        for provider in &self.providers {
            if !tools.is_empty() && !provider.supports_tool_calling() {
                continue;
            }
            match provider.chat_stream(messages, tools, cancel.clone()).await {
                Ok(stream) => return Ok(stream),
                Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
                Err(e) => {
                    tracing::warn!("provider {} failed: {e}", provider.provider_id());
                    last_error = Some(e);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| ProviderError::Unavailable("no usable provider".into())))
    }
}
