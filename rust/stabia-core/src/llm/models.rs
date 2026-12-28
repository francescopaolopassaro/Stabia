//! Provider-neutral chat types. Every provider translates these to and from its own wire format.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Role of a chat message participant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

impl std::fmt::Display for ChatRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => "tool",
        })
    }
}

/// An image attached to a user message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageData {
    /// e.g. `image/png`.
    pub media_type: String,
    pub data: Vec<u8>,
}

/// Reasoning returned by a model that must be sent back within the same tool loop.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThinkingBlock {
    pub redacted: bool,
    pub thinking: String,
    pub signature: String,
    /// Opaque payload of a redacted block.
    pub data: String,
}

/// A single message in the conversation history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Calls an assistant message asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Set on a tool result: the call it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageData>,
    /// Not persisted: only meaningful while the tool loop that produced it is running.
    #[serde(skip)]
    pub thinking_blocks: Vec<ThinkingBlock>,
    /// The agent's task list reminder, folded into the preceding tool result on the wire.
    #[serde(default)]
    pub is_task_list: bool,
}

impl ChatMessage {
    pub fn new(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
            thinking_blocks: Vec::new(),
            is_task_list: false,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::new(ChatRole::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::new(ChatRole::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(ChatRole::Assistant, content)
    }

    pub fn tool_result(content: impl Into<String>, tool_call_id: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(tool_call_id.into()),
            ..Self::new(ChatRole::Tool, content)
        }
    }

    /// The assistant turn that a response stands for, ready to append to the history.
    pub fn from_response(response: &LlmResponse) -> Self {
        Self {
            tool_calls: response.tool_calls.clone(),
            thinking_blocks: response.thinking_blocks.clone(),
            ..Self::assistant(response.text.clone())
        }
    }
}

/// A tool definition that the LLM can call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema describing the parameters.
    pub parameters: Value,
}

/// One tool call requested by the LLM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Why the model stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Other(String),
}

impl StopReason {
    /// Maps both OpenAI `finish_reason` and Anthropic `stop_reason` values.
    pub fn parse(value: &str) -> Self {
        match value {
            "stop" | "end_turn" | "stop_sequence" => Self::EndTurn,
            "tool_calls" | "tool_use" => Self::ToolUse,
            "length" | "max_tokens" => Self::MaxTokens,
            "content_filter" | "refusal" => Self::Refusal,
            other => Self::Other(other.to_string()),
        }
    }
}

/// How fast replies were written: the tokens a measured time covers, and that time. Counted from the
/// first token to the last, so reading the prompt and the wait for the server do not slow it down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Pace {
    pub tokens: u64,
    pub ms: u64,
}

impl Pace {
    /// `None` when not measured: under a tenth of a second is a reply that came all at once.
    pub fn per_second(self) -> Option<f64> {
        (self.tokens > 0 && self.ms >= 100).then(|| self.tokens as f64 * 1000.0 / self.ms as f64)
    }

    /// To one decimal, for programs that read it.
    pub fn rounded(self) -> Option<f64> {
        self.per_second().map(|v| (v * 10.0).round() / 10.0)
    }

    pub fn add(&mut self, other: Pace) {
        if other.per_second().is_some() {
            self.tokens += other.tokens;
            self.ms += other.ms;
        }
    }
}

/// The clock of one streamed reply.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Written(Option<(std::time::Instant, std::time::Instant)>);

impl Written {
    /// A piece of the reply has arrived.
    pub(crate) fn now(&mut self) {
        let now = std::time::Instant::now();
        self.0 = Some((self.0.map_or(now, |(first, _)| first), now));
    }

    /// The pace of a reply of `tokens`: the first one was there when the clock started.
    pub(crate) fn pace(self, tokens: u64) -> Pace {
        self.0.map_or_else(Pace::default, |(first, last)| Pace {
            tokens: tokens.saturating_sub(1),
            ms: (last - first).as_millis() as u64,
        })
    }
}

/// Token accounting of one request, as reported by the provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LlmUsage {
    /// Whole prompt, cached tokens included.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    /// False when the provider says nothing about caching: zero cached is then not a measurement.
    pub cache_reported: bool,
    pub cache_write_tokens: u64,
    /// `None` when unreported, which is not the same as free.
    pub cost: Option<f64>,
    /// Measured here while the reply arrived.
    #[serde(default)]
    pub pace: Pace,
}

/// Complete response of one request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub stop_reason: StopReason,
    pub thinking: Option<String>,
    pub thinking_blocks: Vec<ThinkingBlock>,
    pub usage: LlmUsage,
}

/// One event of a streaming response. `Done` is always the last one of a successful stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LlmStreamChunk {
    TextDelta(String),
    /// Empty text means the model is thinking but the text is hidden.
    ThinkingDelta(String),
    ThinkingBlock(ThinkingBlock),
    /// A completed call, arguments already parsed.
    ToolCall(ToolCall),
    /// Something the user should be told (for example a change of route).
    Notice(String),
    Done {
        stop_reason: StopReason,
        usage: LlmUsage,
    },
}
