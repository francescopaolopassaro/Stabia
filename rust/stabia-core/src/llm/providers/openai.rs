//! OpenAI Chat Completions, used by OpenAI, OpenRouter, Groq, Together, vLLM, LM Studio and every
//! other compatible endpoint.

use std::collections::BTreeMap;

use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::llm::http::{self, RetryPolicy, SseReader};
use crate::llm::models::*;
use crate::llm::traits::{LlmProvider, LlmStream, ProviderError};

type HeaderReader = dyn Fn(&reqwest::header::HeaderMap) + Send + Sync;

/// Called with the headers of every successful response.
#[derive(Clone)]
pub struct ResponseHook(std::sync::Arc<HeaderReader>);

impl ResponseHook {
    pub fn new(read: impl Fn(&reqwest::header::HeaderMap) + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(read))
    }
}

impl std::fmt::Debug for ResponseHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ResponseHook")
    }
}

#[derive(Debug, Clone, Default)]
pub struct OpenAiOptions {
    pub provider_id: String,
    pub display_name: String,
    pub model: String,
    /// Up to and including the version segment, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    pub api_key: Option<String>,
    pub extra_headers: Vec<(String, String)>,
    /// Extra top-level request fields, e.g. `reasoning_effort`.
    pub extra_body: Map<String, Value>,
    /// Put a `cache_control` breakpoint on the system prompt.
    pub cache_control: bool,
    /// Send a placeholder instead of each image, for models that cannot see.
    pub images_as_text: bool,
    pub retry: RetryPolicy,
    pub on_response: Option<ResponseHook>,
}

pub struct OpenAiCompatibleProvider {
    options: OpenAiOptions,
    client: reqwest::Client,
}

impl OpenAiCompatibleProvider {
    pub fn new(mut options: OpenAiOptions) -> Self {
        options.base_url = options.base_url.trim_end_matches('/').to_string();
        Self {
            options,
            client: http::client(),
        }
    }

    fn authorized(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(key) = self.options.api_key.as_deref().filter(|k| !k.is_empty()) {
            request = request.bearer_auth(key);
        }
        for (name, value) in &self.options.extra_headers {
            request = request.header(name, value);
        }
        request
    }
}

fn user_content(message: &ChatMessage, images_as_text: bool) -> Value {
    if message.images.is_empty() {
        return json!(message.content);
    }
    if images_as_text {
        let notes = "\n[image not sent: this model cannot see images]".repeat(message.images.len());
        return json!(format!("{}{notes}", message.content));
    }
    let mut parts = vec![json!({"type": "text", "text": message.content})];
    parts.extend(message.images.iter().map(|i| {
        let url = format!("data:{};base64,{}", i.media_type, STANDARD.encode(&i.data));
        json!({"type": "image_url", "image_url": {"url": url}})
    }));
    Value::Array(parts)
}

pub(crate) fn wire_messages(messages: &[ChatMessage], cache_control: bool, images_as_text: bool) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut system_marked = false;
    for m in messages {
        // A model reads a user message as the user speaking, so the task list rides the tool
        // result it follows.
        if m.is_task_list {
            if let Some(last) = out.last_mut().filter(|l| l["role"] == "tool") {
                let joined = format!(
                    "{}\n\n{}",
                    last["content"].as_str().unwrap_or_default(),
                    m.content.trim_start_matches('\n')
                );
                last["content"] = json!(joined);
                continue;
            }
        }
        out.push(if let Some(id) = &m.tool_call_id {
            json!({"role": "tool", "tool_call_id": id, "content": m.content})
        } else if !m.tool_calls.is_empty() {
            let calls: Vec<Value> = m
                .tool_calls
                .iter()
                .map(|c| json!({"id": c.id, "type": "function",
                    "function": {"name": c.name, "arguments": c.arguments.to_string()}}))
                .collect();
            let content = if m.content.is_empty() { Value::Null } else { json!(m.content) };
            json!({"role": m.role.to_string(), "content": content, "tool_calls": calls})
        } else if cache_control && !system_marked && m.role == ChatRole::System {
            system_marked = true;
            json!({"role": "system", "content": [
                {"type": "text", "text": m.content, "cache_control": {"type": "ephemeral"}}]})
        } else {
            json!({"role": m.role.to_string(), "content": user_content(m, images_as_text)})
        });
    }
    out
}

pub(crate) fn request_body(options: &OpenAiOptions, messages: &[ChatMessage], tools: &[ToolDefinition]) -> Value {
    let mut body = json!({
        "model": options.model,
        "messages": wire_messages(messages, options.cache_control, options.images_as_text),
        "stream": true,
        // Without this a streamed answer carries no usage at all.
        "stream_options": {"include_usage": true},
    });
    if !tools.is_empty() {
        body["tools"] = tools
            .iter()
            .map(|t| json!({"type": "function", "function":
                {"name": t.name, "description": t.description, "parameters": t.parameters}}))
            .collect();
    }
    for (key, value) in &options.extra_body {
        body[key.as_str()] = value.clone();
    }
    body
}

fn read_usage(u: &Value) -> LlmUsage {
    let number = |v: &Value| v.as_u64();
    let details = &u["prompt_tokens_details"];
    let cached = number(&details["cached_tokens"]);
    let written = number(&details["cache_write_tokens"]);
    LlmUsage {
        input_tokens: number(&u["prompt_tokens"]).unwrap_or(0),
        output_tokens: number(&u["completion_tokens"]).unwrap_or(0),
        cached_input_tokens: cached.unwrap_or(0),
        cache_reported: cached.is_some() || written.is_some(),
        cache_write_tokens: written.unwrap_or(0),
        cost: u["cost"].as_f64(),
    }
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// Reassembles a streamed answer. Tool call arguments arrive as fragments, told apart only by
/// their `index`.
#[derive(Default)]
pub(crate) struct Accumulator {
    calls: BTreeMap<u64, PartialCall>,
    finish: Option<String>,
    usage: LlmUsage,
    completed_calls: usize,
}

impl Accumulator {
    /// Feeds one `data:` payload and returns the events it completes.
    pub(crate) fn accept(&mut self, data: &str) -> Result<Vec<LlmStreamChunk>, ProviderError> {
        let chunk: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad stream chunk: {e}")))?;
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(ProviderError::InvalidResponse(http::vendor_detail(
                &json!({ "error": error }).to_string(),
            )));
        }
        if chunk["usage"].is_object() {
            self.usage = read_usage(&chunk["usage"]);
        }
        let mut events = Vec::new();
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        // Two spellings are in use for reasoning.
        let thinking = delta["reasoning_content"].as_str().or_else(|| delta["reasoning"].as_str());
        if let Some(t) = thinking.filter(|t| !t.is_empty()) {
            events.push(LlmStreamChunk::ThinkingDelta(t.to_string()));
        }
        if let Some(t) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            events.push(LlmStreamChunk::TextDelta(t.to_string()));
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let partial = self.calls.entry(call["index"].as_u64().unwrap_or(0)).or_default();
            if partial.id.is_empty() {
                partial.id = call["id"].as_str().unwrap_or_default().to_string();
            }
            let function = &call["function"];
            if partial.name.is_empty() {
                partial.name = function["name"].as_str().unwrap_or_default().to_string();
            }
            match &function["arguments"] {
                Value::String(s) => partial.arguments.push_str(s),
                Value::Object(o) => partial.arguments = Value::Object(o.clone()).to_string(),
                _ => {}
            }
        }
        if let Some(finish) = choice["finish_reason"].as_str() {
            self.finish = Some(finish.to_string());
            events.extend(self.flush_calls());
        }
        Ok(events)
    }

    fn flush_calls(&mut self) -> Vec<LlmStreamChunk> {
        let mut events = Vec::new();
        for (index, partial) in std::mem::take(&mut self.calls) {
            if partial.name.is_empty() {
                continue;
            }
            let raw = if partial.arguments.is_empty() { "{}" } else { &partial.arguments };
            // A truncated call is dropped, not run with empty arguments: the stop reason
            // already tells the agent the answer was cut.
            let Ok(arguments) = serde_json::from_str(raw) else {
                continue;
            };
            let id = if partial.id.is_empty() {
                format!("call_{index}_{}", uuid::Uuid::new_v4().simple())
            } else {
                partial.id
            };
            self.completed_calls += 1;
            events.push(LlmStreamChunk::ToolCall(ToolCall {
                id,
                name: partial.name,
                arguments,
            }));
        }
        events
    }

    /// The events left when the stream closes.
    pub(crate) fn finish(mut self) -> Result<Vec<LlmStreamChunk>, ProviderError> {
        let Some(finish) = self.finish.clone() else {
            return Err(ProviderError::InvalidResponse(
                "the stream closed before the answer was complete".into(),
            ));
        };
        let mut events = self.flush_calls();
        // Some servers say "stop" on a turn that carried tool calls.
        let stop_reason = match StopReason::parse(&finish) {
            StopReason::EndTurn if self.completed_calls > 0 => StopReason::ToolUse,
            other => other,
        };
        events.push(LlmStreamChunk::Done {
            stop_reason,
            usage: self.usage,
        });
        Ok(events)
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
    fn provider_id(&self) -> &str {
        &self.options.provider_id
    }

    fn display_name(&self) -> &str {
        &self.options.display_name
    }

    fn model_id(&self) -> &str {
        &self.options.model
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
    ) -> Result<LlmStream, ProviderError> {
        let url = format!("{}/chat/completions", self.options.base_url);
        let body = request_body(&self.options, messages, tools);
        let response = http::send_with_retry(&self.options.provider_id, self.options.retry, &cancel, || {
            self.authorized(self.client.post(&url)).json(&body)
        })
        .await?;
        if let Some(hook) = &self.options.on_response {
            (hook.0)(response.headers());
        }
        Ok(http::spawn_stream(cancel, move |out| async move {
            let mut reader = SseReader::new(response);
            let mut acc = Accumulator::default();
            while let Some(data) = reader.next_data().await? {
                if data == "[DONE]" {
                    break;
                }
                for event in acc.accept(&data)? {
                    out.emit(event).await?;
                }
            }
            for event in acc.finish()? {
                out.emit(event).await?;
            }
            Ok(())
        }))
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let url = format!("{}/models", self.options.base_url);
        let response = self.authorized(self.client.get(url)).send().await?;
        if !response.status().is_success() {
            return Err(http::api_error(&self.options.provider_id, response).await);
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
    fn two_streamed_calls_keep_their_own_arguments() {
        let mut acc = Accumulator::default();
        for data in [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{\"p\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"list","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"x\"}"}}]}}]}"#,
        ] {
            assert!(acc.accept(data).unwrap().is_empty());
        }
        let done = acc.accept(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#).unwrap();
        assert_eq!(done.len(), 2);
        assert!(matches!(&done[0], LlmStreamChunk::ToolCall(c) if c.arguments["p"] == "x"));
        assert!(acc.accept(r#"{"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#).unwrap().is_empty());
        let end = acc.finish().unwrap();
        assert!(matches!(&end[0], LlmStreamChunk::Done { stop_reason: StopReason::ToolUse, usage } if usage.input_tokens == 7));
    }

    #[test]
    fn task_list_is_folded_into_the_tool_result() {
        let mut list = ChatMessage::user("\ntasks");
        list.is_task_list = true;
        let wire = wire_messages(&[ChatMessage::tool_result("ok", "a"), list], false, false);
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["content"], "ok\n\ntasks");
    }

    #[test]
    fn a_cut_stream_is_an_error() {
        assert!(Accumulator::default().finish().is_err());
    }
}
