/// Data types for chat messages and tool definitions.
/// Equivalent to the C# `ChatMessage`, `ToolDefinition`, `LlmResponse`, `LlmStreamChunk` from KodinnCli.Core.Llm.

use serde::{Deserialize, Serialize};

/// Role of a chat message participant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatRole {
    /// User/system prompt or instruction.
    System,
    /// Human user input.
    User,
    /// Assistant / AI model output.
    Assistant,
    /// Tool execution result.
    Tool,
}

impl std::fmt::Display for ChatRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatRole::System => write!(f, "system"),
            ChatRole::User => write!(f, "user"),
            ChatRole::Assistant => write!(f, "assistant"),
            ChatRole::Tool => write!(f, "tool"),
        }
    }
}

/// A single message in the conversation history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Optional tool call ID when this is a tool result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_call_id: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
        }
    }

    pub fn tool_result(content: impl Into<String>, tool_call_id: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

/// A tool definition that the LLM can call.
/// Equivalent to the C# `ToolDefinition` class.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// The function name the LLM should invoke.
    pub name: String,
    /// Description of what the tool does.
    pub description: String,
    /// JSON Schema describing the parameters.
    pub parameters: serde_json::Value,
}

/// One tool call requested by the LLM during a response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    /// Unique identifier for this tool call.
    pub id: String,
    /// Name of the tool to execute.
    pub name: String,
    /// Arguments as JSON (passed as raw string).
    pub arguments: String,
}

/// Complete LLM response after a non-streaming request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmResponse {
    /// Textual reply content (may be empty if only tool calls were made).
    pub text: String,
    /// Tool calls requested by the model (empty if none).
    pub tool_calls: Vec<ToolCall>,
    /// Whether the response was truncated due to context limits.
    pub has_more: bool,
}

/// A chunk yielded by a streaming LLM response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmStreamChunk {
    /// Incremental text fragment appended to the response.
    pub text: Option<String>,
    /// Tool call chunk requested mid-stream.
    pub tool_call: Option<PartialToolCall>,
    /// Finish reason (e.g., stop, length, tool_calls).
    pub finish_reason: Option<String>,
}

/// A partial tool call received during streaming before it is fully closed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PartialToolCall {
    pub id: String,
    pub name: String,
    pub arguments_accumulated: String,
}
