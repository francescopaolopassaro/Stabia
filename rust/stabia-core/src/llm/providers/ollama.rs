//! Ollama: chat through its OpenAI-compatible route, model list through its native one.

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::openai::{OpenAiCompatibleProvider, OpenAiOptions};
use crate::llm::http;
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

pub struct OllamaProvider {
    inner: OpenAiCompatibleProvider,
    tags_url: String,
    api_key: Option<String>,
}

impl OllamaProvider {
    /// `base_url` may be given with or without `/v1`.
    pub fn new(mut options: OpenAiOptions) -> Self {
        let base = options.base_url.trim_end_matches('/');
        let root = base.strip_suffix("/v1").unwrap_or(base);
        let root = if root.is_empty() { "http://localhost:11434" } else { root };
        let tags_url = format!("{root}/api/tags");
        options.base_url = format!("{root}/v1");
        let api_key = options.api_key.clone();
        Self {
            inner: OpenAiCompatibleProvider::new(options),
            tags_url,
            api_key,
        }
    }
}

#[async_trait]
impl LlmProvider for OllamaProvider {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn display_name(&self) -> &str {
        self.inner.display_name()
    }

    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        self.inner.chat_stream(messages, tools, cancel).await
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let mut request = http::client().get(&self.tags_url);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(http::api_error(self.provider_id(), response).await);
        }
        let body: Value = response.json().await?;
        Ok(body["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["name"].as_str().map(str::to_string))
            .collect())
    }
}
