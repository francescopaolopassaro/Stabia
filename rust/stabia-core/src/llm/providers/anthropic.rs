//! Anthropic Messages API.

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::llm::http::{self, RetryPolicy, SseReader};
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

const VERSION: &str = "2023-06-01";
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com/v1";
const DEFAULT_MAX_TOKENS: u32 = 32_000;

pub struct AnthropicProvider {
    pub provider_id: String,
    pub display_name: String,
    pub model: String,
    pub base_url: String,
    pub api_key: String,
    pub max_tokens: u32,
    pub cache_control: bool,
    pub retry: RetryPolicy,
    /// Extra top-level request fields, such as the thinking level.
    pub extra_body: serde_json::Map<String, Value>,
    client: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            provider_id: "anthropic".into(),
            display_name: "Anthropic".into(),
            model: model.into(),
            base_url: DEFAULT_BASE_URL.into(),
            api_key: api_key.into(),
            max_tokens: DEFAULT_MAX_TOKENS,
            cache_control: true,
            retry: RetryPolicy::default(),
            extra_body: Default::default(),
            client: http::client(),
        }
    }

    fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", VERSION)
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    fn request_body(&self, messages: &[ChatMessage], tools: &[ToolDefinition]) -> Value {
        let system = messages
            .iter()
            .filter(|m| m.role == ChatRole::System)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut body = json!({
            "model": self.model,
            "max_tokens": self.max_tokens,
            "stream": true,
            "messages": wire_messages(messages),
        });
        if !system.is_empty() {
            let mut block = json!({"type": "text", "text": system});
            if self.cache_control {
                block["cache_control"] = json!({"type": "ephemeral"});
            }
            body["system"] = json!([block]);
        }
        if !tools.is_empty() {
            body["tools"] = tools
                .iter()
                .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
                .collect();
        }
        for (key, value) in &self.extra_body {
            body[key.as_str()] = value.clone();
        }
        body
    }
}

/// Consecutive entries of one role become one turn: every result of a turn with several calls
/// has to travel in the same user message.
fn wire_messages(messages: &[ChatMessage]) -> Vec<Value> {
    // Thinking is only replayed within the tool loop still running.
    let loop_start = messages
        .iter()
        .rposition(|m| m.role == ChatRole::User && m.tool_call_id.is_none() && !m.is_task_list)
        .map_or(0, |i| i + 1);

    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    for (index, m) in messages.iter().enumerate() {
        if m.role == ChatRole::System {
            continue;
        }
        let mut blocks = Vec::new();
        let role = if let Some(id) = &m.tool_call_id {
            blocks.push(json!({"type": "tool_result", "tool_use_id": id, "content": m.content}));
            "user"
        } else if m.role == ChatRole::Assistant {
            if index >= loop_start {
                for t in &m.thinking_blocks {
                    blocks.push(if t.redacted {
                        json!({"type": "redacted_thinking", "data": t.data})
                    } else {
                        json!({"type": "thinking", "thinking": t.thinking, "signature": t.signature})
                    });
                }
            }
            if !m.content.is_empty() {
                blocks.push(json!({"type": "text", "text": m.content}));
            }
            for c in &m.tool_calls {
                blocks.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments}));
            }
            "assistant"
        } else {
            for image in &m.images {
                blocks.push(json!({"type": "image", "source": {"type": "base64",
                    "media_type": image.media_type, "data": STANDARD.encode(&image.data)}}));
            }
            if !m.content.is_empty() {
                blocks.push(json!({"type": "text", "text": m.content}));
            }
            "user"
        };
        if blocks.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some((last, content)) if *last == role => content.extend(blocks),
            _ => turns.push((role, blocks)),
        }
    }
    turns
        .into_iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect()
}

enum Block {
    Tool { id: String, name: String, json: String },
    Thinking(ThinkingBlock),
}

#[derive(Default)]
struct Accumulator {
    blocks: BTreeMap<u64, Block>,
    usage: LlmUsage,
    stop: Option<StopReason>,
    done: bool,
    written: Written,
}

impl Accumulator {
    fn read_input_usage(&mut self, u: &Value) {
        let n = |k: &str| u[k].as_u64();
        let read = n("cache_read_input_tokens");
        let written = n("cache_creation_input_tokens");
        if let Some(uncached) = n("input_tokens") {
            self.usage.input_tokens = uncached + read.unwrap_or(0) + written.unwrap_or(0);
        }
        if read.is_some() || written.is_some() {
            self.usage.cache_reported = true;
            self.usage.cached_input_tokens = read.unwrap_or(0);
            self.usage.cache_write_tokens = written.unwrap_or(0);
        }
        if let Some(out) = n("output_tokens") {
            self.usage.output_tokens = out;
        }
    }

    fn accept(&mut self, data: &str) -> Result<Vec<LlmStreamChunk>, ProviderError> {
        let event: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad stream event: {e}")))?;
        let index = event["index"].as_u64().unwrap_or(0);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let mut out = Vec::new();
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => self.read_input_usage(&event["message"]["usage"]),
            "content_block_start" => {
                // Also for a block of reasoning whose text is not sent: it is being written.
                self.written.now();
                let block = &event["content_block"];
                match block["type"].as_str() {
                    Some("tool_use") => {
                        self.blocks.insert(index, Block::Tool {
                            id: text(&block["id"]),
                            name: text(&block["name"]),
                            json: String::new(),
                        });
                    }
                    Some("thinking") => {
                        self.blocks.insert(index, Block::Thinking(ThinkingBlock::default()));
                        out.push(LlmStreamChunk::ThinkingDelta(String::new()));
                    }
                    Some("redacted_thinking") => {
                        self.blocks.insert(index, Block::Thinking(ThinkingBlock {
                            redacted: true,
                            data: text(&block["data"]),
                            ..Default::default()
                        }));
                        out.push(LlmStreamChunk::ThinkingDelta(String::new()));
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                self.written.now();
                let delta = &event["delta"];
                match (delta["type"].as_str(), self.blocks.get_mut(&index)) {
                    (Some("text_delta"), _) => out.push(LlmStreamChunk::TextDelta(text(&delta["text"]))),
                    (Some("thinking_delta"), Some(Block::Thinking(t))) => {
                        t.thinking.push_str(delta["thinking"].as_str().unwrap_or_default());
                        out.push(LlmStreamChunk::ThinkingDelta(text(&delta["thinking"])));
                    }
                    (Some("signature_delta"), Some(Block::Thinking(t))) => {
                        t.signature.push_str(delta["signature"].as_str().unwrap_or_default());
                    }
                    (Some("input_json_delta"), Some(Block::Tool { json, .. })) => {
                        json.push_str(delta["partial_json"].as_str().unwrap_or_default());
                    }
                    _ => {}
                }
            }
            "content_block_stop" => match self.blocks.remove(&index) {
                Some(Block::Tool { id, name, json }) => {
                    let raw = if json.is_empty() { "{}" } else { &json };
                    // A truncated call is dropped, not run with empty arguments.
                    if let Ok(arguments) = serde_json::from_str(raw) {
                        out.push(LlmStreamChunk::ToolCall(ToolCall { id, name, arguments }));
                    }
                }
                Some(Block::Thinking(t)) => out.push(LlmStreamChunk::ThinkingBlock(t)),
                None => {}
            },
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop = Some(StopReason::parse(reason));
                }
                self.read_input_usage(&event["usage"]);
            }
            "message_stop" => {
                self.done = true;
                self.usage.pace = self.written.pace(self.usage.output_tokens);
                out.push(LlmStreamChunk::Done {
                    stop_reason: self.stop.clone().unwrap_or_default(),
                    usage: self.usage.clone(),
                });
            }
            "error" => {
                return Err(ProviderError::InvalidResponse(http::vendor_detail(data)));
            }
            _ => {}
        }
        Ok(out)
    }
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn model_id(&self) -> &str {
        &self.model
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let url = self.url("messages");
        let body = self.request_body(messages, tools);
        let response = http::send_with_retry(&self.provider_id, self.retry, &cancel, || {
            self.authorized(self.client.post(&url)).json(&body)
        })
        .await?;
        Ok(http::spawn_stream(cancel, move |out| async move {
            let mut reader = SseReader::new(response);
            let mut acc = Accumulator::default();
            while !acc.done {
                let Some(data) = reader.next_data().await? else {
                    return Err(ProviderError::InvalidResponse(
                        "the stream closed before the answer was complete".into(),
                    ));
                };
                for event in acc.accept(&data)? {
                    out.emit(event).await?;
                }
            }
            Ok(())
        }))
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let url = self.url("models?limit=1000");
        let response = self.authorized(self.client.get(url)).send().await?;
        if !response.status().is_success() {
            return Err(http::api_error(&self.provider_id, response).await);
        }
        let body: Value = response.json().await?;
        Ok(body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_string))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_of_one_turn_travel_together() {
        let mut assistant = ChatMessage::assistant("");
        for id in ["a", "b"] {
            assistant.tool_calls.push(ToolCall { id: id.into(), name: "t".into(), arguments: json!({}) });
        }
        let wire = wire_messages(&[
            ChatMessage::system("s"),
            ChatMessage::user("go"),
            assistant,
            ChatMessage::tool_result("1", "a"),
            ChatMessage::tool_result("2", "b"),
        ]);
        assert_eq!(wire.len(), 3);
        assert_eq!(wire[2]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn stream_events_become_a_call_and_a_total() {
        let mut acc = Accumulator::default();
        let mut events = Vec::new();
        for data in [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":10}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"x","name":"read"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"p\":1}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}"#,
            r#"{"type":"message_stop"}"#,
        ] {
            events.extend(acc.accept(data).unwrap());
        }
        assert!(matches!(&events[0], LlmStreamChunk::ToolCall(c) if c.arguments["p"] == 1));
        assert!(matches!(&events[1], LlmStreamChunk::Done { stop_reason: StopReason::ToolUse, usage }
            if usage.input_tokens == 15 && usage.output_tokens == 4 && usage.cached_input_tokens == 10));
    }
}
