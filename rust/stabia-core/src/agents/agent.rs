//! The agent loop: ask the model, run the tools it calls through the permission
//! gate, feed the results back, until it answers. Ported from the core of the C#
//! `Agent.SendCoreAsync`.
//!
//! Compaction here is one summary of everything, simpler than the C# one.
//! Not ported: sub-agents, hooks, skills, `ask_user`/`exit_plan_mode`, steering, mail, and
//! the retries for local models.

use std::collections::HashMap;
use std::sync::Arc;

use futures::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::jobs::{ToolRegistry, ToolStatus};
use crate::llm::{
    ChatMessage, ChatRole, LlmProvider, LlmResponse, LlmStreamChunk, LlmUsage, ProviderError,
    StopReason, ToolCall, ToolDefinition, UsageStats,
};
use crate::permissions::{PermissionGate, PermissionOutcome, PermissionPolicy};

const STUCK_REPEATS: u32 = 3;
const MAX_TOOL_USE_MISMATCHES: u32 = 2;
const MAX_CAP_CONTINUATIONS: u32 = 2;
const MAX_PARALLEL_READS: usize = 8;
const MAX_TOOL_RESULT_CHARS: usize = 30_000;
pub const CUT_OFF_MARKER: &str = "\n\n[reply cut off at the output limit]";

/// Compacted when the last request filled this part of the window.
const COMPACT_AT: f64 = 0.8;
const TODO: &str = "todo_write";

const COMPACT_PROMPT: &str = "Summarise this conversation so that the work can go on from the summary alone. \
Keep: what was asked, what was decided, the files read or changed and why, what was tried and failed, \
and what remains to be done. Do not call tools. Write only the summary.";

const MAX_STEPS_PROMPT: &str = "CRITICAL - MAXIMUM STEPS REACHED\n\n\
The maximum number of steps allowed for this task has been reached. Tools are disabled until next \
user input. Respond with text only.\n\n\
Do NOT make any tool calls. Say that the maximum steps have been reached, summarise what has been \
accomplished, list the remaining tasks and recommend what should be done next.";

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Text(String),
    Thinking(String),
    ToolStarted { id: String, name: String, arguments: Value },
    ToolFinished { id: String, name: String, ok: bool, output: String },
    Notice(String),
    Usage(LlmUsage),
    /// The task list, each with its status.
    Tasks(Vec<(String, String)>),
    /// The history was replaced by a summary.
    Compacted,
}

/// Where a front end hears what the agent is doing.
pub trait AgentSink: Send + Sync {
    fn event(&self, event: AgentEvent);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOutcome {
    Completed,
    /// Stopped at the turn limit.
    Capped,
    /// The reply held no answer.
    Silent,
    /// The same call kept returning the same result.
    Stuck,
}

#[derive(Debug, Clone)]
pub struct SendResult {
    pub text: String,
    pub outcome: SendOutcome,
}

pub struct Agent {
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    policy: Arc<PermissionPolicy>,
    gate: Arc<PermissionGate>,
    sink: Arc<dyn AgentSink>,
    messages: Vec<ChatMessage>,
    max_turns: usize,
    usage: UsageStats,
    context_window: Option<u64>,
    /// Size of the last request.
    last_input: u64,
}

fn todo_definition() -> ToolDefinition {
    ToolDefinition {
        name: TODO.into(),
        description: "Keep the list of steps of a task that has several. Send the whole list every time; \
                      one step in_progress at a time, completed as soon as it is done."
            .into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {"tasks": {"type": "array", "items": {"type": "object", "properties": {
                "content": {"type": "string"},
                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
            }, "required": ["content", "status"]}}},
            "required": ["tasks"]
        }),
    }
}

/// A message the loop adds to steer the model.
fn nudge(content: impl Into<String>) -> ChatMessage {
    ChatMessage::user(content)
}

fn clip(text: String) -> String {
    let Some((end, _)) = text.char_indices().nth(MAX_TOOL_RESULT_CHARS) else {
        return text;
    };
    format!("{}\n[... {} more bytes not shown]", &text[..end], text.len() - end)
}

fn is_parallel_read(name: &str) -> bool {
    matches!(name, "file_read" | "glob_search" | "grep_search" | "dir_list" | "dir_tree")
}

impl Agent {
    pub fn new(
        provider: Arc<dyn LlmProvider>,
        tools: ToolRegistry,
        policy: Arc<PermissionPolicy>,
        gate: Arc<PermissionGate>,
        sink: Arc<dyn AgentSink>,
        system_prompt: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            tools,
            policy,
            gate,
            sink,
            messages: vec![ChatMessage::system(system_prompt)],
            max_turns: 100,
            usage: UsageStats::default(),
            context_window: None,
            last_input: 0,
        }
    }

    /// Compact by itself before the conversation no longer fits.
    pub fn with_context_window(mut self, tokens: u64) -> Self {
        self.context_window = Some(tokens).filter(|t| *t > 0);
        self
    }

    /// Takes up a saved conversation, keeping the current system prompt.
    pub fn restore(&mut self, messages: Vec<ChatMessage>) {
        self.clear();
        let mut messages: Vec<ChatMessage> =
            messages.into_iter().filter(|m| m.role != ChatRole::System).collect();
        // A call without its answer makes providers reject the whole history.
        let unanswered: Vec<String> = messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .map(|c| c.id.clone())
            .filter(|id| !messages.iter().any(|m| m.tool_call_id.as_ref() == Some(id)))
            .collect();
        for id in unanswered {
            let at = messages.iter().position(|m| m.tool_calls.iter().any(|c| c.id == id));
            if let Some(at) = at {
                messages.insert(at + 1, ChatMessage::tool_result("interrupted before it completed.", id));
            }
        }
        self.messages.append(&mut messages);
    }

    /// Replaces the conversation with a summary of it.
    pub async fn compact(&mut self, cancel: CancellationToken) -> Result<(), ProviderError> {
        if self.messages.iter().all(|m| m.role == ChatRole::System) {
            return Ok(());
        }
        let mut ask = self.messages.clone();
        ask.push(ChatMessage::user(COMPACT_PROMPT));
        let tools = self.tool_definitions();
        // Its words are the summary, not an answer to show.
        let response = self.provider.chat(&ask, &tools, cancel).await?;
        self.record_usage(&response.usage);
        if response.text.trim().is_empty() {
            return Err(ProviderError::InvalidResponse("the summary came back empty".into()));
        }
        self.clear();
        self.messages.push(ChatMessage::user(format!(
            "Summary of the conversation so far (the earlier messages were removed to save room):\n\n{}",
            response.text.trim()
        )));
        self.messages.push(ChatMessage::assistant("Understood. I will go on from there."));
        self.last_input = 0;
        self.sink.event(AgentEvent::Compacted);
        Ok(())
    }

    pub fn with_max_turns(mut self, turns: usize) -> Self {
        self.max_turns = turns;
        self
    }

    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    pub fn usage(&self) -> &UsageStats {
        &self.usage
    }

    pub fn policy(&self) -> &PermissionPolicy {
        &self.policy
    }

    pub fn swap_provider(&mut self, provider: Arc<dyn LlmProvider>) {
        self.provider = provider;
        // Reasoning blocks are only valid for the model that signed them.
        self.messages.iter_mut().for_each(|m| m.thinking_blocks.clear());
    }

    /// Forgets the conversation, keeping the system prompt.
    pub fn clear(&mut self) {
        self.messages.retain(|m| m.role == ChatRole::System);
    }

    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions: Vec<ToolDefinition> = self
            .tools
            .list_tools()
            .into_iter()
            .filter_map(|name| self.tools.get(name))
            .map(|tool| ToolDefinition {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                parameters: tool.parameters_schema(),
            })
            .collect();
        // A stable order keeps the provider's prompt cache usable.
        definitions.push(todo_definition());
        definitions.sort_by(|a, b| a.name.cmp(&b.name));
        definitions
    }

    pub async fn send(
        &mut self,
        prompt: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<SendResult, ProviderError> {
        let full = self.context_window.is_some_and(|w| self.last_input as f64 > w as f64 * COMPACT_AT);
        if full {
            self.sink.event(AgentEvent::Notice("the context is almost full: compacting".into()));
            if let Err(e) = self.compact(cancel.clone()).await {
                self.sink.event(AgentEvent::Notice(format!("could not compact: {e}")));
            }
        }
        self.messages.push(ChatMessage::user(prompt));
        let tools = self.tool_definitions();
        let mut seen: HashMap<String, u32> = HashMap::new();
        let (mut mismatches, mut continuations) = (0, 0);
        let mut captured = String::new();

        for turn in 0.. {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            if turn >= self.max_turns {
                let text = self.summarise_at_cap(&tools, &cancel).await;
                self.sink.event(AgentEvent::Notice(format!(
                    "stopped after {} turns without finishing",
                    self.max_turns
                )));
                return Ok(SendResult { text, outcome: SendOutcome::Capped });
            }

            let response = self.stream_turn(&self.messages, &tools, &cancel).await?;
            self.record_usage(&response.usage);
            let calls = response.tool_calls.clone();

            if calls.is_empty() {
                if response.stop_reason == StopReason::ToolUse && mismatches < MAX_TOOL_USE_MISMATCHES {
                    mismatches += 1;
                    self.messages.push(nudge(
                        "Your last response was cut off before its tool call arrived. Re-issue the \
                         call you intended, or say what you want to do next.",
                    ));
                    continue;
                }
                let capped = response.stop_reason == StopReason::MaxTokens;
                if !response.text.trim().is_empty() {
                    self.messages.push(ChatMessage::from_response(&response));
                }
                if capped && continuations < MAX_CAP_CONTINUATIONS {
                    continuations += 1;
                    captured.push_str(&response.text);
                    self.messages.push(nudge(
                        "Your reply was cut off at the output limit. Continue exactly where you \
                         stopped, without repeating anything.",
                    ));
                    continue;
                }
                let mut text = captured + &response.text;
                if capped {
                    text.push_str(CUT_OFF_MARKER);
                }
                let outcome = if text.trim().is_empty() {
                    self.sink.event(AgentEvent::Notice("the model's reply held no answer".into()));
                    SendOutcome::Silent
                } else {
                    SendOutcome::Completed
                };
                return Ok(SendResult { text, outcome });
            }

            self.messages.push(ChatMessage::from_response(&response));
            let results = tokio::select! {
                results = self.run_calls(&calls) => results,
                _ = cancel.cancelled() => {
                    // Every call needs an answer, or the history is rejected next time.
                    for call in &calls {
                        self.messages.push(ChatMessage::tool_result(
                            "cancelled: the user stopped this turn before this call completed.",
                            call.id.clone(),
                        ));
                    }
                    return Err(ProviderError::Cancelled);
                }
            };

            let mut nudges = Vec::new();
            let mut stuck = None;
            for (call, result) in calls.iter().zip(results) {
                let times = seen
                    .entry(format!("{}\0{}\0{result}", call.name, call.arguments))
                    .or_default();
                *times += 1;
                if *times == STUCK_REPEATS {
                    nudges.push(nudge(format!(
                        "You have called {} with the same arguments {times} times and received the \
                         same result each time. Use what you already have, or try a genuinely \
                         different approach.",
                        call.name
                    )));
                }
                if *times >= STUCK_REPEATS * 2 {
                    stuck = Some(call.name.clone());
                }
                self.messages.push(ChatMessage::tool_result(result, call.id.clone()));
            }
            if response.stop_reason == StopReason::MaxTokens {
                nudges.push(nudge(
                    "Your last reply hit the output limit. Any tool call it was still writing was \
                     cut off and not run; issue it again if you still need it.",
                ));
            }
            self.messages.append(&mut nudges);
            if let Some(name) = stuck {
                self.sink.event(AgentEvent::Notice(format!(
                    "stopped: {name} kept being called with the same arguments and result"
                )));
                return Ok(SendResult { text: response.text, outcome: SendOutcome::Stuck });
            }
        }
        unreachable!("the turn loop only ends by returning")
    }

    fn record_usage(&mut self, usage: &LlmUsage) {
        self.usage.add(usage);
        if usage.input_tokens > 0 {
            self.last_input = usage.input_tokens;
        }
        self.sink.event(AgentEvent::Usage(usage.clone()));
    }

    async fn stream_turn(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: &CancellationToken,
    ) -> Result<LlmResponse, ProviderError> {
        let mut stream = self.provider.chat_stream(messages, tools, cancel.clone()).await?;
        let mut response = LlmResponse::default();
        let mut thinking = String::new();
        loop {
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            };
            let Some(chunk) = chunk else {
                return Err(ProviderError::InvalidResponse(
                    "the stream ended before the answer was complete".into(),
                ));
            };
            match chunk? {
                LlmStreamChunk::TextDelta(t) => {
                    response.text.push_str(&t);
                    self.sink.event(AgentEvent::Text(t));
                }
                LlmStreamChunk::ThinkingDelta(t) => {
                    thinking.push_str(&t);
                    self.sink.event(AgentEvent::Thinking(t));
                }
                LlmStreamChunk::ThinkingBlock(b) => response.thinking_blocks.push(b),
                LlmStreamChunk::ToolCall(c) => response.tool_calls.push(c),
                LlmStreamChunk::Notice(n) => self.sink.event(AgentEvent::Notice(n)),
                LlmStreamChunk::Done { stop_reason, usage } => {
                    response.stop_reason = stop_reason;
                    response.usage = usage;
                    response.thinking = (!thinking.is_empty()).then_some(thinking);
                    return Ok(response);
                }
            }
        }
    }

    /// Runs the calls in order, neighbouring reads together.
    async fn run_calls(&self, calls: &[ToolCall]) -> Vec<String> {
        let mut results = Vec::with_capacity(calls.len());
        let mut rest = calls;
        while !rest.is_empty() {
            let reads = rest
                .iter()
                .take(MAX_PARALLEL_READS)
                .take_while(|c| is_parallel_read(&c.name))
                .count();
            let (batch, after) = rest.split_at(reads.max(1));
            results.extend(futures::future::join_all(batch.iter().map(|c| self.invoke(c))).await);
            rest = after;
        }
        results
    }

    async fn invoke(&self, call: &ToolCall) -> String {
        self.sink.event(AgentEvent::ToolStarted {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
        let (ok, output) = self.gated(call).await;
        self.sink.event(AgentEvent::ToolFinished {
            id: call.id.clone(),
            name: call.name.clone(),
            ok,
            output: output.clone(),
        });
        clip(output)
    }

    /// The only way a tool is run.
    async fn gated(&self, call: &ToolCall) -> (bool, String) {
        // Only the agent's own notes: nothing to allow.
        if call.name == TODO {
            let tasks: Vec<(String, String)> = call.arguments["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| Some((t["content"].as_str()?.to_string(), t["status"].as_str()?.to_string())))
                .collect();
            let done = tasks.iter().filter(|t| t.1 == "completed").count();
            let answer = format!("task list saved: {done} of {} completed", tasks.len());
            self.sink.event(AgentEvent::Tasks(tasks));
            return (true, answer);
        }
        if self.tools.get(&call.name).is_none() {
            return (false, format!("unknown tool: {}", call.name));
        }
        if !call.arguments.is_object() {
            return (false, "the arguments were not a JSON object".into());
        }
        let mut args = call.arguments.clone();
        let requests = self.policy.requests_for(&call.name, &mut args);
        let mut approved = Vec::new();
        for request in &requests {
            if let PermissionOutcome::Denied(reason) = self.gate.check(&self.policy, request).await {
                return (false, reason);
            }
            approved.push(request.display.clone().into());
        }
        match self.tools.run_approved(&call.name, &args, approved).await {
            Ok(job) => {
                let ok = job.status != ToolStatus::Failed;
                (ok, job.output.or(job.error).unwrap_or_default())
            }
            Err(e) => (false, e.to_string()),
        }
    }

    async fn summarise_at_cap(&mut self, tools: &[ToolDefinition], cancel: &CancellationToken) -> String {
        let mut ask = self.messages.clone();
        ask.push(ChatMessage::user(MAX_STEPS_PROMPT));
        match self.stream_turn(&ask, tools, cancel).await {
            Ok(response) => {
                self.record_usage(&response.usage);
                if !response.text.trim().is_empty() {
                    self.messages.push(ChatMessage::assistant(response.text.clone()));
                }
                response.text
            }
            Err(_) => String::new(),
        }
    }
}
