//! A scripted provider for tests.

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

/// Answers with the queued responses, in order, and records what it was asked.
#[derive(Default)]
pub struct MockProvider {
    responses: Mutex<VecDeque<LlmResponse>>,
    calls: Mutex<Vec<(Vec<ChatMessage>, Vec<ToolDefinition>)>>,
}

impl MockProvider {
    pub fn new(responses: impl IntoIterator<Item = LlmResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            calls: Mutex::default(),
        }
    }

    pub fn calls(&self) -> Vec<(Vec<ChatMessage>, Vec<ToolDefinition>)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl LlmProvider for MockProvider {
    fn provider_id(&self) -> &str {
        "mock"
    }

    fn display_name(&self) -> &str {
        "Mock"
    }

    fn model_id(&self) -> &str {
        "mock"
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((messages.to_vec(), tools.to_vec()));
        let r = self
            .responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .ok_or_else(|| ProviderError::Unavailable("no scripted response left".into()))?;

        let mut events = Vec::new();
        events.extend(r.thinking.map(LlmStreamChunk::ThinkingDelta));
        events.extend(r.thinking_blocks.into_iter().map(LlmStreamChunk::ThinkingBlock));
        if !r.text.is_empty() {
            events.push(LlmStreamChunk::TextDelta(r.text));
        }
        events.extend(r.tool_calls.into_iter().map(LlmStreamChunk::ToolCall));
        events.push(LlmStreamChunk::Done {
            stop_reason: r.stop_reason,
            usage: r.usage,
        });
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }
}
