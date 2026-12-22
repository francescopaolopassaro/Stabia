//! The agent loop: ask the model, run the tools it calls through the permission
//! gate, feed the results back, until it answers. Ported from the core of the C#
//! `Agent.SendCoreAsync`.
//!
//! Compaction here is one summary of everything, and sub-agents are one level deep, run one at a
//! time: both simpler than the C# ones. Not ported: mail, background agents, and the retries for
//! local models.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::extensions::{mcp_tools, Hooks, Host};
use super::memory::Memory;
use crate::compressor::squeeze::Squeezer;
use crate::jobs::builtin_tools::register_builtins;
use crate::jobs::{ToolRegistry, ToolStatus};
use crate::jobs::Tool;
use crate::llm::{
    ChatMessage, ChatRole, LlmProvider, LlmResponse, LlmStreamChunk, LlmUsage, ProviderError,
    StopReason, ToolCall, ToolDefinition, UsageStats,
};
use crate::permissions::{EditMode, PermissionGate, PermissionOutcome, PermissionPolicy};

const STUCK_REPEATS: u32 = 3;
const MAX_TOOL_USE_MISMATCHES: u32 = 2;
const MAX_CAP_CONTINUATIONS: u32 = 2;
const MAX_PARALLEL_READS: usize = 8;
const MAX_TOOL_RESULT_CHARS: usize = 30_000;
pub const CUT_OFF_MARKER: &str = "\n\n[reply cut off at the output limit]";

/// Compacted when the last request filled this part of the window.
const COMPACT_AT: f64 = 0.8;
const TODO: &str = "todo_write";
const ASK: &str = "ask_user";
const LEAVE_PLAN: &str = "exit_plan_mode";
const TASK: &str = "task";
const MEMORY: &str = "memory";
const SUB_AGENT_TURNS: usize = 30;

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

/// What the user typed while a turn was running, waiting to be read by the model.
pub type Inbox = Arc<Mutex<Vec<String>>>;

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
    host: Option<Arc<dyn Host>>,
    hooks: Hooks,
    squeezer: Option<Arc<Squeezer>>,
    /// Servers to start before the first turn.
    mcp: Option<PathBuf>,
    /// Sub-agents do not start further ones.
    delegates: bool,
    inbox: Inbox,
    memory: Option<Memory>,
}

/// A sub-agent's work is shown, its words are not: they go back to the one that asked.
struct Quiet(Arc<dyn AgentSink>);

impl AgentSink for Quiet {
    fn event(&self, event: AgentEvent) {
        if !matches!(event, AgentEvent::Text(_) | AgentEvent::Thinking(_) | AgentEvent::Tasks(_) | AgentEvent::Compacted) {
            self.0.event(event);
        }
    }
}

fn own_definition(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters: serde_json::json!({"type": "object", "properties": properties, "required": required}),
    }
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
            host: None,
            hooks: Hooks::default(),
            squeezer: None,
            mcp: None,
            delegates: true,
            inbox: Inbox::default(),
            memory: None,
        }
    }

    /// Where messages for a running turn are left.
    pub fn with_inbox(mut self, inbox: Inbox) -> Self {
        self.inbox = inbox;
        self
    }

    /// Gives the agent its notes.
    pub fn with_memory(mut self, memory: Memory) -> Self {
        self.memory = Some(memory);
        self
    }

    /// Puts what arrived meanwhile into the conversation. Says whether there was anything.
    fn take_inbox(&mut self) -> bool {
        let arrived = std::mem::take(&mut *self.inbox.lock().unwrap_or_else(|e| e.into_inner()));
        let any = !arrived.is_empty();
        self.messages.extend(arrived.into_iter().map(ChatMessage::user));
        any
    }

    /// Lets the agent ask questions and present its plans.
    pub fn with_host(mut self, host: Arc<dyn Host>) -> Self {
        self.host = Some(host);
        self
    }

    pub fn with_hooks(mut self, hooks: Hooks) -> Self {
        self.hooks = hooks;
        self
    }

    /// Shortens tool outputs before the model reads them.
    pub fn with_squeezer(mut self, squeezer: Arc<Squeezer>) -> Self {
        self.squeezer = Some(squeezer);
        self
    }

    /// The MCP servers listed in this file are started before the first turn.
    pub fn with_mcp(mut self, file: PathBuf) -> Self {
        self.mcp = Some(file);
        self
    }

    pub fn add_tool(&mut self, tool: Box<dyn Tool>) {
        self.tools.register(tool);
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
        if self.memory.is_some() {
            definitions.push(own_definition(
                MEMORY,
                "Notes that outlive this conversation. list and read them; write one (scope system = about the \
                 user, project = about this project) when you learn a preference, a correction or a fact the code \
                 does not say; delete one that turned out wrong. Never keep secrets.",
                serde_json::json!({
                    "action": {"type": "string", "enum": ["list", "read", "write", "delete"]},
                    "name": {"type": "string", "description": "kebab-case"},
                    "scope": {"type": "string", "enum": ["system", "project"]},
                    "description": {"type": "string"},
                    "content": {"type": "string"}
                }),
                &["action"],
            ));
        }
        if self.delegates {
            definitions.push(own_definition(
                TASK,
                "Hand a self-contained job to a sub-agent with a fresh context: a wide search, a review. It \
                 sees only the prompt you write and answers with its findings.",
                serde_json::json!({"description": {"type": "string"}, "prompt": {"type": "string"}}),
                &["description", "prompt"],
            ));
        }
        if self.host.is_some() {
            definitions.push(own_definition(
                ASK,
                "Ask the user when only they can decide. Offer the likely answers.",
                serde_json::json!({"question": {"type": "string"}, "options": {"type": "array", "items": {"type": "string"}}}),
                &["question"],
            ));
            definitions.push(own_definition(
                LEAVE_PLAN,
                "In plan mode, present the finished plan for approval. Nothing can be changed before it is approved.",
                serde_json::json!({"plan": {"type": "string"}}),
                &["plan"],
            ));
        }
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
        if let Some(file) = self.mcp.take() {
            let (found, problems) = mcp_tools(&file).await;
            found.into_iter().for_each(|tool| self.tools.register(tool));
            problems.into_iter().for_each(|p| self.sink.event(AgentEvent::Notice(p)));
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
                // The user said more while the answer was being written: go on with it.
                if self.delegates && self.take_inbox() {
                    captured = String::new();
                    continue;
                }
                if self.delegates {
                    self.hooks.stop(self.policy.root()).await;
                }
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
            if self.delegates {
                self.take_inbox();
            }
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
        match &self.squeezer {
            Some(squeezer) => clip(squeezer.squeeze(&call.name, &call.arguments, output)),
            None => clip(output),
        }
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
        if let (MEMORY, Some(memory)) = (call.name.as_str(), &self.memory) {
            // Its own folder of notes, by names that cannot leave it.
            return memory.call(&call.arguments, !self.delegates);
        }
        if let (ASK | LEAVE_PLAN, Some(host)) = (call.name.as_str(), &self.host) {
            return self.consult(host.as_ref(), call).await;
        }
        if call.name == TASK && self.delegates {
            let prompt = call.arguments["prompt"].as_str().unwrap_or_default().to_string();
            return match self.delegate(prompt).await {
                Ok(text) => (true, text),
                Err(e) => (false, format!("the sub-agent failed: {e}")),
            };
        }
        if self.tools.get(&call.name).is_none() {
            return (false, format!("unknown tool: {}", call.name));
        }
        if !call.arguments.is_object() {
            return (false, "the arguments were not a JSON object".into());
        }
        if let Err(reason) = self.hooks.before(self.policy.root(), &call.name, &call.arguments).await {
            return (false, reason);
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
                let mut output = job.output.or(job.error).unwrap_or_default();
                if let Some(said) = self.hooks.after(self.policy.root(), &call.name, ok, &output).await {
                    output.push_str(&format!("\n[hook] {said}"));
                }
                (ok, output)
            }
            Err(e) => (false, e.to_string()),
        }
    }

    /// The tools that are a question to the user. They change nothing by themselves.
    async fn consult(&self, host: &dyn Host, call: &ToolCall) -> (bool, String) {
        if call.name == ASK {
            let question = call.arguments["question"].as_str().unwrap_or_default();
            let options: Vec<String> = call.arguments["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o.as_str().map(str::to_string))
                .collect();
            return match host.ask(question, &options).await {
                Some(answer) => (true, format!("The user answered: {answer}")),
                None => (false, "The user dismissed the question.".into()),
            };
        }
        if self.policy.edits() != EditMode::Plan {
            return (false, "Not in plan mode: go on with the work.".into());
        }
        let plan = call.arguments["plan"].as_str().unwrap_or_default();
        let options = ["Yes, and accept edits".to_string(), "Yes, ask before each change".to_string(), "No, keep planning".to_string()];
        let answer = host.ask(&format!("Proceed with this plan?\n\n{plan}"), &options).await;
        let mode = match answer.as_deref() {
            Some(a) if a == options[0] => EditMode::AcceptEdits,
            Some(a) if a == options[1] => EditMode::AlwaysAsk,
            Some(a) if a != options[2] => return (false, format!("The user did not approve yet and said: {a}")),
            _ => return (false, "The user wants to keep planning.".into()),
        };
        self.policy.set_edits(mode);
        (true, "The plan is approved. Carry it out.".into())
    }

    /// Runs a job in a fresh context, under the same permissions. Boxed, as the loop calls itself.
    fn delegate(&self, prompt: String) -> Pin<Box<dyn Future<Output = Result<String, ProviderError>> + Send + '_>> {
        Box::pin(async move {
            let mut tools = ToolRegistry::new(self.policy.root().to_path_buf());
            register_builtins(&mut tools);
            let system = self.messages.iter().find(|m| m.role == ChatRole::System).map_or("", |m| m.content.as_str());
            let mut child = Agent::new(
                Arc::clone(&self.provider),
                tools,
                Arc::clone(&self.policy),
                Arc::clone(&self.gate),
                Arc::new(Quiet(Arc::clone(&self.sink))),
                format!("{system}\n\nYou are a sub-agent: do the job you are given and report what you found."),
            )
            .with_max_turns(SUB_AGENT_TURNS)
            .with_hooks(self.hooks.clone());
            child.delegates = false;
            child.memory = self.memory.clone();
            child.squeezer = self.squeezer.clone();
            child.send(prompt, CancellationToken::new()).await.map(|r| r.text)
        })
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
