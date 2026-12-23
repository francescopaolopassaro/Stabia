//! The agent loop: ask the model, run the tools it calls through the permission
//! gate, feed the results back, until it answers. Ported from the core of the C#
//! `Agent.SendCoreAsync`.
//!
//! Compaction here is one summary of everything, and sub-agents are one level deep: both simpler
//! than the C# ones. Not ported: mail and the retries for local models.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cognition::{self, Cognition};
use crate::decision::Decisions;
use super::background::{JobState, Jobs};
use super::cron::Cron;
use super::shells::Shells;
use super::checkpoints::Checkpoints;
use crate::browser::{BrowserTool, Guardrail};
use super::team::Board;
use super::extensions::{a365_tools, mcp_tools, Hooks, Host};
use super::types::{agent_types, AgentType};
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
#[path = "release.rs"]
mod release;
#[path = "advisor.rs"]
mod advisor;
pub use advisor::Advisor;
#[path = "revival.rs"]
pub(super) mod revival;
#[path = "isolated.rs"]
mod isolated;
#[path = "hooked.rs"]
mod hooked;
#[path = "orchestrate.rs"]
mod orchestrate;

/// A saved provider by name, for the hooks that name one.
pub type ModelByName = Arc<dyn Fn(&str) -> Option<Arc<dyn LlmProvider>> + Send + Sync>;

const TODO: &str = "todo_write";
const ASK: &str = "ask_user";
const LEAVE_PLAN: &str = "exit_plan_mode";
const TASK: &str = "task";
const WORKFLOW: &str = "workflow";
const TEAM_CREATE: &str = "team_create";
const TEAM_TASK: &str = "team_task";
const TEAM_DELETE: &str = "team_delete";
const SEND: &str = "agent_send";
const BROWSER: &str = "browser";
const STRUCTURED: &str = "structured_output";
const BACKGROUND: &str = "background";
const WORKTREE: &str = "worktree";
const LSP: &str = "lsp";
const REVERT: &str = "revert";
const COLLEAGUE: &str = "colleague";
const SANDBOX: &str = "sandbox";
const TOOL_SEARCH: &str = "tool_search";
/// Below this window the less used tools are shown by name only, until asked for.
const SMALL_WINDOW: u64 = 32_000;
/// The tools whose parameters can wait.
const DEFERRABLE: [&str; 18] = ["browser", "computer", "notebook_edit", "sleep", "cron_create", "cron_list", "cron_delete",
    "worktree", "lsp", "github", "http_get", "http_post", "colleague", "sandbox", "ops", "send_file", "web_search", "revert"];
const WORKERS: &str = "workers";
const COGNITION: &str = "cognition";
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
    /// `diff` is what a write is about to change, worked out before it runs.
    ToolStarted { id: String, name: String, arguments: Value, diff: Vec<String> },
    ToolFinished { id: String, name: String, ok: bool, output: String },
    Notice(String),
    Usage(LlmUsage),
    /// The task list, each with its status.
    Tasks(Vec<(String, String)>),
    /// The history was replaced by a summary.
    Compacted,
    /// A background sub-agent ended; its answer is in the inbox.
    BackgroundDone { id: usize, description: String },
    /// The model brought a colleague in: its round is to be kept when the job ends.
    Errand { job: usize, colleague: String, task: String },
    /// A worker wrote to the conversation; the message is in the inbox.
    Message { from: String },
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

/// What the conversation shows was done, so that a summary cannot lose it (Kodinn's working state).
fn working_state(messages: &[ChatMessage], request: &str) -> String {
    let (mut read, mut changed, mut commands) = (Vec::new(), Vec::new(), Vec::new());
    for message in messages {
        for call in &message.tool_calls {
            let text = |key: &str| call.arguments[key].as_str().map(|s| s.chars().take(120).collect::<String>());
            let (list, value) = match call.name.as_str() {
                "file_read" => (&mut read, text("file")),
                "file_write" | "file_replace" => (&mut changed, text("file")),
                "shell_execute" => (&mut commands, text("command")),
                _ => continue,
            };
            if let Some(value) = value.filter(|v| !list.contains(v)) {
                list.push(value);
            }
        }
    }
    let last = |list: &[String], most: usize| list[list.len().saturating_sub(most)..].join(", ");
    let mut state = String::from("[Working state kept by Stabia: facts from the conversation before it was summarised]");
    if !request.is_empty() {
        let request: String = request.chars().take(600).collect();
        state.push_str(&format!("\nRequest in hand: {request}"));
    }
    for (title, list, most) in [("Files changed", &changed, 12), ("Files read", &read, 12), ("Last commands", &commands, 5)] {
        if !list.is_empty() {
            state.push_str(&format!("\n{title}: {}", last(list, most)));
        }
    }
    state
}

/// Tokens of a conversation, roughly.
fn estimate(messages: &[ChatMessage]) -> u64 {
    let characters: usize = messages
        .iter()
        .map(|m| m.content.len() + m.tool_calls.iter().map(|c| c.arguments.to_string().len()).sum::<usize>())
        .sum();
    (characters / 4) as u64
}

/// The end of the conversation as plain text, long results shortened, at most `most` characters.
fn digest(messages: &[ChatMessage], most: usize) -> String {
    let lines: Vec<String> = messages
        .iter()
        .filter(|m| m.role != ChatRole::System)
        .map(|m| {
            let text: String = m.content.chars().take(1500).collect();
            format!("{:?}: {text}", m.role)
        })
        .collect();
    let all = lines.join("\n");
    let skip = all.chars().count().saturating_sub(most);
    all.chars().skip(skip).collect()
}

pub struct Agent {
    /// Commands left running.
    shells: Shells,
    lsp: crate::tools::lsp::Lsp,
    /// Scheduled prompts, when somebody is there to send them.
    cron: Option<Cron>,
    /// Tools this session may use (all when `None`) and may not.
    allowed: Option<Arc<Vec<String>>>,
    denied: Arc<Vec<String>>,
    /// The shape the final answer must have, and the answer once given.
    schema: Option<Value>,
    structured: std::sync::Mutex<Option<Value>>,
    /// The prompt being worked on.
    request: String,
    /// The size right after the last compaction: it must grow again before another.
    compacted_to: Option<u64>,
    /// The model of each role (agent type) that has its own.
    roles: Arc<HashMap<String, Arc<dyn LlmProvider>>>,
    /// The further tools of `crate::tools`; off for a sub-agent type limited to some.
    all_tools: bool,
    decisions: Option<Arc<Decisions>>,
    cognition: Option<Arc<Cognition>>,
    provider: Arc<dyn LlmProvider>,
    tools: ToolRegistry,
    /// Deferred tools whose parameters have been asked for.
    activated: std::sync::Mutex<std::collections::HashSet<String>>,
    /// US dollars after which the work stops.
    budget: Option<f64>,
    policy: Arc<PermissionPolicy>,
    gate: Arc<PermissionGate>,
    sink: Arc<dyn AgentSink>,
    messages: Vec<ChatMessage>,
    max_turns: usize,
    usage: UsageStats,
    context_window: Option<u64>,
    /// Asked at the first turn what the endpoint says about the model.
    probe: Option<crate::llm::catalog::ProviderConfig>,
    /// The window was set by hand: what the endpoint says does not replace it.
    window_set: bool,
    price: Option<(f64, f64)>,
    /// A model that may refuse actions in auto mode.
    reviewer: Option<Arc<dyn LlmProvider>>,
    /// Size of the last request.
    last_input: u64,
    host: Option<Arc<dyn Host>>,
    hooks: Hooks,
    hook_models: Option<ModelByName>,
    session: String,
    /// Why the next turn starts a session; `None` once it has.
    start: Option<&'static str>,
    /// The model the last turn was answered by.
    heard_model: Option<Arc<dyn LlmProvider>>,
    /// The type of a sub-agent.
    kind: Option<String>,
    /// A hook asked for the turn to end.
    /// The files the model has seen, as they were then.
    /// Background jobs of a resumed conversation, to start again.
    advisor: Option<advisor::Advisor>,
    advice: std::sync::Mutex<advisor::Turn>,
    /// Notified to move what runs in the foreground to the background.
    release: Option<Arc<tokio::sync::Notify>>,
    unfinished: Vec<revival::Unfinished>,
    seen: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (std::time::SystemTime, u64)>>,
    halted: std::sync::Mutex<Option<String>>,
    /// The list of steps as last saved.
    tasks: std::sync::Mutex<Vec<(String, String)>>,
    squeezer: Option<Arc<Squeezer>>,
    /// Servers to start before the first turn.
    /// Files of MCP servers, started before the first turn.
    mcp: Vec<PathBuf>,
    /// The native plugins, and whether their tools are still to be registered.
    native: Option<Arc<crate::plugins::NativePlugins>>,
    native_pending: bool,
    /// What the next compaction must keep in particular.
    focus: Option<String>,
    /// Sub-agents do not start further ones.
    delegates: bool,
    /// The servers Agent 365 governs are still to be asked for.
    a365_tooling: bool,
    /// The conversation's id in the reports.
    conversation: Option<String>,
    /// The run being reported to Agent 365.
    run: Option<crate::a365::telemetry::Run>,
    inbox: Inbox,
    memory: Option<Memory>,
    /// Where background sub-agents are followed; without it every sub-agent is waited for.
    jobs: Option<Jobs>,
    checkpoints: Checkpoints,
    types: Vec<AgentType>,
    board: Board,
    /// The browser, when this agent has one.
    browser: Option<BrowserTool>,
    /// What the team calls this agent: "lead", or a worker's name.
    name: String,
    /// A worker's way back to the conversation, and to its mates.
    lead: Inbox,
    team: Option<Jobs>,
    /// Compact when the last request filled this part of the window; `None` never.
    compact_at: Option<f64>,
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

impl Agent {
    async fn allowed(&self, tool: &str, mut args: Value) -> bool {
        for request in self.policy.requests_for(tool, &mut args) {
            if let PermissionOutcome::Denied(_) = self.gate.check(&self.policy, &request).await {
                return false;
            }
        }
        true
    }
}

/// The browser asks the same way the tools do.
#[async_trait::async_trait]
impl Guardrail for Agent {
    async fn url(&self, url: &str) -> bool {
        self.allowed("http_get", serde_json::json!({"url": url})).await
    }

    async fn act(&self, what: &str) -> bool {
        self.allowed("shell_execute", serde_json::json!({"command": what})).await
    }
}

/// A background job's tools are noted on the job; only what the user must see goes on.
struct Followed(Arc<dyn AgentSink>, Jobs, usize);

impl AgentSink for Followed {
    fn event(&self, event: AgentEvent) {
        match event {
            AgentEvent::ToolStarted { name, arguments, .. } => {
                let about = ["command", "file", "path", "pattern"].iter().find_map(|k| arguments[*k].as_str());
                self.1.step(self.2, format!("{name} {}", about.unwrap_or_default()));
            }
            AgentEvent::Usage(usage) => self.0.event(AgentEvent::Usage(usage)),
            AgentEvent::Message { from } => self.0.event(AgentEvent::Message { from }),
            _ => {}
        }
    }
}

/// The loop calls itself through a sub-agent: a named, boxed future breaks the cycle.
fn boxed_send(
    agent: &mut Agent,
    prompt: String,
    cancel: CancellationToken,
) -> Pin<Box<dyn Future<Output = Result<SendResult, ProviderError>> + Send + '_>> {
    Box::pin(agent.send(prompt, cancel))
}

/// Whether the provider's refusal is about the pictures sent.
fn refuses_images(error: &ProviderError) -> bool {
    let said = error.to_string().to_lowercase();
    !matches!(error, ProviderError::Cancelled)
        && ["image", "vision", "multimodal", "multi-modal"].iter().any(|w| said.contains(w))
        && ["support", "invalid", "not allowed", "cannot", "unable"].iter().any(|w| said.contains(w))
}

fn deferrable(name: &str) -> bool {
    DEFERRABLE.contains(&name) || name.starts_with("mcp__")
}

fn outcome(result: Result<String, String>) -> (bool, String) {
    match result {
        Ok(said) => (true, said),
        Err(why) => (false, format!("error: {why}")),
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
            budget: None,
            activated: Default::default(),
            usage: UsageStats::default(),
            context_window: None,
            probe: None,
            window_set: false,
            price: None,
            reviewer: None,
            last_input: 0,
            host: None,
            hooks: Hooks::default(),
            hook_models: None,
            session: uuid::Uuid::new_v4().to_string(),
            start: Some("startup"),
            heard_model: None,
            kind: None,
            advisor: None,
            native: None,
            native_pending: false,
            advice: Default::default(),
            release: None,
            unfinished: Vec::new(),
            seen: Default::default(),
            halted: std::sync::Mutex::new(None),
            tasks: std::sync::Mutex::new(Vec::new()),
            squeezer: None,
            mcp: Vec::new(),
            focus: None,
            delegates: true,
            a365_tooling: false,
            conversation: None,
            run: None,
            inbox: Inbox::default(),
            memory: None,
            jobs: None,
            checkpoints: Checkpoints::default(),
            types: agent_types(&[]),
            board: Board::default(),
            browser: None,
            cognition: None,
            all_tools: true,
            shells: Default::default(),
            lsp: Default::default(),
            cron: None,
            allowed: None,
            denied: Arc::default(),
            schema: None,
            structured: Default::default(),
            request: String::new(),
            compacted_to: None,
            roles: Arc::default(),
            decisions: None,
            name: "lead".into(),
            lead: Inbox::default(),
            team: None,
            compact_at: Some(COMPACT_AT),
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

    pub fn with_jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Background workers still at it.
    pub fn workers_running(&self) -> usize {
        self.jobs.as_ref().map_or(0, Jobs::running)
    }

    pub fn with_checkpoints(mut self, checkpoints: Checkpoints) -> Self {
        self.checkpoints = checkpoints;
        self
    }

    pub fn with_agent_types(mut self, types: Vec<AgentType>) -> Self {
        self.types = types;
        self
    }

    /// Gives the agent a real browser.
    /// Layered memory: recalled before a prompt, written by the agent and after each task.
    pub fn with_cognition(mut self, cognition: Arc<Cognition>) -> Self {
        self.cognition = Some(cognition);
        self
    }

    /// A local model that advises on risk, routing and how bad a failure is.
    pub fn with_decisions(mut self, decisions: Arc<Decisions>) -> Self {
        self.decisions = Some(decisions);
        self
    }

    /// Sub-agents of these types are answered by their own model instead of the lead's.
    pub fn set_roles(&mut self, roles: HashMap<String, Arc<dyn LlmProvider>>) {
        self.roles = Arc::new(roles);
    }

    /// Limits the tools: a name, or the start of names ending in `*`.
    pub fn with_tool_filter(mut self, allowed: Option<Vec<String>>, denied: Vec<String>) -> Self {
        self.allowed = allowed.map(Arc::new);
        self.denied = Arc::new(denied);
        self
    }

    /// The answer is asked for as a call to `structured_output` with this schema.
    pub fn with_output_schema(mut self, schema: Value) -> Self {
        self.schema = Some(schema);
        self
    }

    /// The last accepted structured answer.
    pub fn structured(&self) -> Option<Value> {
        self.structured.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn may_use(&self, name: &str) -> bool {
        let named = |list: &[String]| {
            list.iter().any(|p| p == name || p.strip_suffix('*').is_some_and(|start| name.starts_with(start)))
        };
        name == STRUCTURED || (self.allowed.as_ref().is_none_or(|a| named(a)) && !named(&self.denied))
    }

    /// Lets the model schedule prompts; whoever holds `cron` sends what is due.
    pub fn with_cron(mut self, cron: Cron) -> Self {
        self.cron = Some(cron);
        self
    }

    pub fn shells(&self) -> Shells {
        self.shells.clone()
    }

    pub fn with_browser(mut self, browser: BrowserTool) -> Self {
        self.browser = Some(browser);
        self
    }

    /// Where the team's tasks are, to be shown.
    pub fn with_board(mut self, board: Board) -> Self {
        self.board = board;
        self
    }

    /// Whether work may be handed to sub-agents.
    pub fn set_delegation(&mut self, on: bool) {
        self.delegates = on;
    }

    /// When to compact by itself, as a part of the window; `None` only when asked.
    pub fn set_auto_compact(&mut self, at: Option<f64>) {
        self.compact_at = at;
    }

    /// Adds something the model should know, without starting a turn.
    pub fn note(&mut self, text: impl Into<String>) {
        self.messages.push(ChatMessage::user(text));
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

    /// Replaces the hooks from the next call.
    pub fn set_hooks(&mut self, hooks: Hooks) {
        self.hooks = hooks;
    }

    /// Drops the tools of the MCP servers and reads these files again at the next message.
    pub fn reload_mcp(&mut self, files: Vec<PathBuf>) {
        self.tools.retain(|name| !name.starts_with("mcp__"));
        self.mcp = files;
    }

    /// Stops the work once the replies cost this much. Only providers that report a cost count.
    pub fn with_max_budget(mut self, dollars: f64) -> Self {
        self.budget = Some(dollars);
        self
    }

    pub fn with_hooks(mut self, hooks: Hooks) -> Self {
        self.hooks = hooks;
        self
    }

    /// Shortens tool outputs before the model reads them.
    /// Hooks that name a model find it here.
    pub fn with_hook_models(mut self, models: ModelByName) -> Self {
        self.hook_models = Some(models);
        self
    }

    pub fn with_squeezer(mut self, squeezer: Arc<Squeezer>) -> Self {
        self.squeezer = Some(squeezer);
        self
    }

    /// The MCP servers listed in this file are started before the first turn.
    pub fn with_mcp(mut self, file: PathBuf) -> Self {
        self.a365_tooling = true;
        self.mcp = vec![file];
        self
    }

    /// The user's native plugins: each starts with the first turn, in a process of its own.
    pub fn with_native(mut self, plugins: Arc<crate::plugins::NativePlugins>) -> Self {
        self.native = Some(plugins);
        self.native_pending = true;
        self
    }

    /// More MCP servers, as those of a plugin.
    pub fn with_more_mcp(mut self, file: PathBuf) -> Self {
        self.mcp.push(file);
        self
    }

    /// `/compact TEXT`: what the next summary must keep.
    pub fn set_compact_focus(&mut self, focus: &str) {
        self.focus = (!focus.trim().is_empty()).then(|| focus.trim().to_string());
    }

    pub fn add_tool(&mut self, tool: Box<dyn Tool>) {
        self.tools.register(tool);
    }

    /// Compact by itself before the conversation no longer fits.
    /// Asks the endpoint about the model at the first turn; `STABIA_CONTEXT_WINDOW` still wins.
    pub fn with_probe(mut self, config: Option<crate::llm::catalog::ProviderConfig>) -> Self {
        self.probe = config;
        self.window_set = std::env::var_os("STABIA_CONTEXT_WINDOW").is_some();
        self
    }

    pub fn with_reviewer(mut self, reviewer: Option<Arc<dyn LlmProvider>>) -> Self {
        self.reviewer = reviewer;
        self
    }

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
        self.start = Some("resume");
        self.unfinished = revival::unfinished(&self.messages);
    }

    /// The window is nearly used up: by what the provider counted or, when it counts nothing
    /// or results have arrived since, by the size of the conversation (about 4 characters a token).
    fn is_full(&self) -> bool {
        let Some((window, at)) = self.context_window.zip(self.compact_at) else { return false };
        let estimate = estimate(&self.messages);
        // Right after compacting, a large system prompt alone must not start another.
        if self.compacted_to.is_some_and(|floor| estimate < floor + window / 10) {
            return false;
        }
        self.last_input.max(estimate) as f64 > window as f64 * at
    }

    /// Compacts in the middle of a task, keeping what it was doing. False when it could not.
    async fn compact_and_go_on(&mut self, cancel: &CancellationToken) -> bool {
        if self.compact_at.is_none() {
            return false;
        }
        let state = working_state(&self.messages, &self.request);
        if let Some(memory) = &self.cognition {
            memory.set_working("state", &state);
        }
        self.sink.event(AgentEvent::Notice("the context is almost full: compacting".into()));
        match self.compact_because("auto", cancel.clone()).await {
            Ok(()) => {
                self.messages.push(ChatMessage::user(format!(
                    "{state}\nCarry on with the task from where it was: do not re-read what is listed unless it may have changed."
                )));
                true
            }
            Err(e) => {
                self.sink.event(AgentEvent::Notice(format!("could not compact: {e}")));
                false
            }
        }
    }

    /// Replaces the conversation with a summary of it.
    pub async fn compact(&mut self, cancel: CancellationToken) -> Result<(), ProviderError> {
        self.compact_because("manual", cancel).await
    }

    async fn compact_because(&mut self, trigger: &str, cancel: CancellationToken) -> Result<(), ProviderError> {
        if self.messages.iter().all(|m| m.role == ChatRole::System) {
            return Ok(());
        }
        let verdict = self.hook("PreCompact", Some(trigger), serde_json::json!({"trigger": trigger})).await;
        if verdict.denies() {
            return Err(ProviderError::InvalidResponse(format!("a hook refused compaction: {}", verdict.reason)));
        }
        let mut ask = self.messages.clone();
        ask.push(ChatMessage::user(match self.focus.take() {
            Some(focus) => format!("{COMPACT_PROMPT}\n\nKeep in particular: {focus}"),
            None => COMPACT_PROMPT.to_string(),
        }));
        let tools = self.tool_definitions();
        // Its words are the summary, not an answer to show.
        let mut answered = self.provider.chat(&ask, &tools, cancel.clone()).await;
        if matches!(answered, Err(ProviderError::ContextExceeded(_))) {
            // Too full even to be summarised as it is: only the end of it, as text.
            let most = self.context_window.map_or(24_000, |w| w as usize);
            let mut short: Vec<ChatMessage> = self.messages.iter().filter(|m| m.role == ChatRole::System).cloned().collect();
            short.push(ChatMessage::user(format!("{}\n\n{COMPACT_PROMPT}", digest(&self.messages, most))));
            answered = self.provider.chat(&short, &[], cancel).await;
        }
        let summary = match answered {
            Ok(response) => {
                self.record_usage(&response.usage);
                if response.text.trim().is_empty() {
                    return Err(ProviderError::InvalidResponse("the summary came back empty".into()));
                }
                response.text.trim().to_string()
            }
            // Even that does not fit: what is known without a model is better than stopping.
            Err(ProviderError::ContextExceeded(_)) => working_state(&self.messages, &self.request),
            Err(e) => return Err(e),
        };
        self.clear();
        self.start = Some("compact");
        self.hook("PostCompact", Some(trigger), serde_json::json!({"trigger": trigger, "compact_summary": summary})).await;
        self.messages.push(ChatMessage::user(format!(
            "Summary of the conversation so far (the earlier messages were removed to save room):\n\n{summary}"
        )));
        self.messages.push(ChatMessage::assistant("Understood. I will go on from there."));
        self.last_input = 0;
        self.compacted_to = Some(estimate(&self.messages));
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
        self.compacted_to = None;
        self.start = Some("clear");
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
        if self.all_tools {
            definitions.extend(crate::tools::definitions());
        }
        if self.browser.is_some() {
            definitions.push(own_definition(
                BROWSER,
                crate::browser::DESCRIPTION,
                serde_json::json!({
                    "action": {"type": "string"},
                    "args": {"type": "string", "description": "URL, ref_N, selector, script or text"}
                }),
                &["action"],
            ));
        }
        if self.cognition.is_some() {
            definitions.push(own_definition(
                COGNITION,
                "Your layered memory. recall (query) finds facts, what worked before and similar past tasks. remember \
                 (text) keeps a fact. episode (task, success, text, lessons=a;b, steps=a;b) records a finished task. \
                 procedure (name, when, steps=a;b;c) keeps how to do something that worked; reinforce (id, worked) \
                 after using one. goal (text) and plan (steps) set the task in hand. consolidate, forget (id), status.",
                serde_json::json!({
                    "action": {"type": "string", "enum": ["recall", "remember", "episode", "procedure", "reinforce",
                               "goal", "plan", "consolidate", "forget", "status"]},
                    "query": {"type": "string"}, "text": {"type": "string"}, "task": {"type": "string"},
                    "success": {"type": "boolean"}, "lessons": {"type": "string"}, "steps": {"type": "string"},
                    "name": {"type": "string"}, "when": {"type": "string"}, "id": {"type": "string"},
                    "worked": {"type": "boolean"}
                }),
                &["action"],
            ));
        }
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
            let kinds: String = self.types.iter().map(|t| format!("\n- {}: {}", t.name, t.description)).collect();
            definitions.push(own_definition(
                TASK,
                &format!(
                    "Hand a self-contained job to a sub-agent with a fresh context. It sees only the prompt you \
                     write and answers with its findings. With background true you go on working and its answer \
                     arrives later as a message. Types:{kinds}"
                ),
                serde_json::json!({
                    "description": {"type": "string"},
                    "prompt": {"type": "string"},
                    "name": {"type": "string", "description": "what the team calls a background worker"},
                    "type": {"type": "string"},
                    "background": {"type": "boolean"},
                    "isolation": {"type": "string", "enum": ["worktree"], "description": "work in a new git worktree, not in the project's files"}
                }),
                &["description", "prompt"],
            ));
        }
        if self.delegates {
            definitions.push(orchestrate::definition());
            definitions.push(own_definition(
                TEAM_CREATE,
                "Start a team for a job too big for one agent: a fresh task board, seeded with tasks=\"first;second\". \
                 One team at a time. members starts up to 6 workers at once, each {name, prompt, role}; role is an \
                 agent type and may have its own model.",
                serde_json::json!({"name": {"type": "string"}, "tasks": {"type": "string"},
                    "members": {"type": "array", "items": {"type": "object", "properties": {
                        "name": {"type": "string"}, "prompt": {"type": "string"}, "role": {"type": "string"}}}}}),
                &["name"],
            ));
            definitions.push(own_definition(
                WORKERS,
                "The background workers and what they found. list; wait (for those in who, or all; any=true returns at the \
                 first one done; seconds, up to 600) then returns their answers; result (without waiting); stop (who). Start \
                 several with task background=true or team_create members, then wait and put their answers together.",
                serde_json::json!({"action": {"type": "string", "enum": ["list", "wait", "result", "stop"]},
                    "who": {"type": "array", "items": {"type": "string"}}, "any": {"type": "boolean"},
                    "seconds": {"type": "integer"}}),
                &["action"],
            ));
            definitions.push(own_definition(
                TEAM_DELETE,
                "End the team and clear its board; tasks still open are listed. Running workers are not stopped.",
                serde_json::json!({}),
                &[],
            ));
        }
        // A worker has no jobs of its own, but it does have a team.
        if self.delegates || self.name != "lead" {
            definitions.push(own_definition(
                TEAM_TASK,
                "The team's task board: create (subject, blocked_by=\"1;2\"), list, get, claim (takes an open task; only \
                 one can), update (status pending|in_progress|completed). When you finish a task mark it completed and \
                 list for the next open one. Your name is the owner.",
                serde_json::json!({
                    "action": {"type": "string", "enum": ["create", "list", "get", "claim", "update"]},
                    "id": {"type": "string"}, "subject": {"type": "string"}, "description": {"type": "string"},
                    "status": {"type": "string"}, "owner": {"type": "string"}, "blocked_by": {"type": "string"}
                }),
                &["action"],
            ));
            definitions.push(own_definition(
                SEND,
                "Send a message to a teammate by name, to \"lead\", or to \"*\" for every running worker.",
                serde_json::json!({"to": {"type": "string"}, "message": {"type": "string"}}),
                &["to", "message"],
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
        if let Some(schema) = &self.schema {
            definitions.push(ToolDefinition {
                name: STRUCTURED.into(),
                description: "Give the final answer in the required shape. Call it once, when the work is done; do not \
                              write the answer as text."
                    .into(),
                parameters: schema.clone(),
            });
        }
        if self.all_tools && self.delegates {
            definitions.push(own_definition(
                REVERT,
                "Undo your own file changes. Each turn that changed files is a checkpoint. list; restore index=N puts every \
                 file back as before checkpoint N, undoing the later ones too.",
                serde_json::json!({"action": {"type": "string", "enum": ["list", "restore"]}, "index": {"type": "integer"}}),
                &["action"],
            ));
            definitions.push(own_definition(
                COLLEAGUE,
                "Workers kept across sessions with what they learned. list; bring name task (works in the background); keep \
                 worker name (a finished worker becomes a colleague); release name.",
                serde_json::json!({"action": {"type": "string", "enum": ["list", "bring", "keep", "release"]},
                    "name": {"type": "string"}, "task": {"type": "string"}, "worker": {"type": "string"}}),
                &["action"],
            ));
            definitions.push(own_definition(
                SANDBOX,
                "Copies of the project where agents work side by side without touching it, with a board to talk on. list; \
                 create name purpose; diff name; apply name [paths=a;b] [removals=true] copies changes back; close name; \
                 send to=NAME|all text; read [after=ID].",
                serde_json::json!({"action": {"type": "string", "enum": ["list", "create", "diff", "apply", "close", "send", "read"]},
                    "name": {"type": "string"}, "purpose": {"type": "string"}, "to": {"type": "string"}, "text": {"type": "string"},
                    "after": {"type": "integer"}, "paths": {"type": "string"}, "removals": {"type": "boolean"}}),
                &["action"],
            ));
        }
        if self.all_tools {
            definitions.push(own_definition(
                BACKGROUND,
                "Commands left running, for builds, servers and long tests. start command; monitor id (waits for new \
                 output, only lines matching pattern if given, up to timeout seconds); stop id; list.",
                serde_json::json!({"action": {"type": "string", "enum": ["start", "monitor", "stop", "list"]},
                    "command": {"type": "string"}, "id": {"type": "integer"}, "pattern": {"type": "string"},
                    "timeout": {"type": "integer"}, "max_lines": {"type": "integer"}}),
                &["action"],
            ));
            definitions.push(own_definition(
                LSP,
                "Code intelligence from the installed language server. line starts at 1; character may be left out when \
                 symbol names what to look at on that line.",
                serde_json::json!({"action": {"type": "string", "enum": ["definition", "references", "hover", "symbols", "workspace_symbols", "diagnostics"]},
                    "path": {"type": "string"}, "line": {"type": "integer"}, "character": {"type": "integer"},
                    "symbol": {"type": "string"}, "query": {"type": "string"}}),
                &["action", "path"],
            ));
            if self.policy.root().join(".git").exists() {
                definitions.push(own_definition(
                    WORKTREE,
                    "Isolated git worktrees in .stabia/worktrees/NAME, each on branch stabia/NAME.",
                    serde_json::json!({"action": {"type": "string", "enum": ["create", "list", "status", "remove"]},
                        "name": {"type": "string"}, "base": {"type": "string"}, "force": {"type": "boolean"}}),
                    &["action"],
                ));
            }
        }
        if self.cron.is_some() && self.delegates {
            definitions.push(own_definition(
                "cron_create",
                "Send yourself a prompt later, as if the user typed it. schedule is 5-field cron in local time, e.g. \
                 \"*/10 * * * *\". recurring=false fires once (reminders). Jobs last while Stabia runs; repeating ones 7 days.",
                serde_json::json!({"schedule": {"type": "string"}, "prompt": {"type": "string"}, "recurring": {"type": "boolean"}}),
                &["schedule", "prompt"],
            ));
            definitions.push(own_definition("cron_list", "The scheduled prompts.", serde_json::json!({}), &[]));
            definitions.push(own_definition("cron_delete", "Delete a scheduled prompt by id.", serde_json::json!({"id": {"type": "integer"}}), &["id"]));
        }
        definitions.retain(|d| self.may_use(&d.name));
        definitions.sort_by(|a, b| a.name.cmp(&b.name));
        if self.defers_tools() {
            let activated = self.activated.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut deferred = false;
            for tool in &mut definitions {
                if deferrable(&tool.name) && !activated.contains(&tool.name) {
                    let first = tool.description.split(". ").next().unwrap_or_default();
                    tool.description = format!("{first}. [deferred: tool_search query=select:{} for the parameters]", tool.name);
                    tool.parameters = serde_json::json!({"type": "object"});
                    deferred = true;
                }
            }
            if deferred {
                definitions.push(own_definition(
                    TOOL_SEARCH,
                    "Get the parameters of deferred tools before calling them: query=select:NAME,NAME or some words.",
                    serde_json::json!({"query": {"type": "string"}}),
                    &["query"],
                ));
            }
        }
        definitions
    }

    pub async fn send(
        &mut self,
        prompt: impl Into<String>,
        cancel: CancellationToken,
    ) -> Result<SendResult, ProviderError> {
        if self.is_full() {
            self.sink.event(AgentEvent::Notice("the context is almost full: compacting".into()));
            if let Err(e) = self.compact_because("auto", cancel.clone()).await {
                self.sink.event(AgentEvent::Notice(format!("could not compact: {e}")));
            }
        }
        for file in std::mem::take(&mut self.mcp) {
            let (found, problems) = mcp_tools(&file).await;
            found.into_iter().for_each(|tool| self.tools.register(tool));
            problems.into_iter().for_each(|p| self.sink.event(AgentEvent::Notice(p)));
        }
        if std::mem::take(&mut self.a365_tooling) && self.delegates {
            let settings = crate::a365::settings();
            if settings.enabled && settings.tooling {
                let (found, problems) = a365_tools(settings).await;
                found.into_iter().for_each(|tool| self.tools.register(tool));
                problems.into_iter().for_each(|p| self.sink.event(AgentEvent::Notice(p)));
            }
        }
        if let Some(native) = self.native.clone().filter(|_| std::mem::take(&mut self.native_pending)) {
            let (found, problems) = native.tools().await;
            for tool in found {
                // A plugin does not take the place of a tool that is already there.
                if self.tools.get(tool.name()).is_none() {
                    self.tools.register(tool);
                }
            }
            problems.into_iter().for_each(|p| self.sink.event(AgentEvent::Notice(p)));
        }
        if let Some(config) = self.probe.take() {
            let facts = crate::llm::probe::probe(&config).await;
            if let Some(window) = facts.window.filter(|_| !self.window_set) {
                self.context_window = Some(window);
            }
            self.price = facts.price;
        }
        if self.delegates {
            self.checkpoints.begin_turn();
        }
        let prompt: String = prompt.into();
        if let Ok(mut halted) = self.halted.lock() {
            *halted = None;
        }
        let added = match self.hooks_before_turn(&prompt).await {
            Ok(added) => added,
            Err(why) => {
                self.sink.event(AgentEvent::Notice(format!("refused by a hook: {why}")));
                return Ok(SendResult { text: String::new(), outcome: SendOutcome::Silent });
            }
        };
        self.revive().await;
        self.advisor_reset();
        self.request = prompt.clone();
        let recalled = self.recall_for(&prompt);
        let started = self.messages.len();
        let hint = match self.decisions.as_ref().filter(|_| self.delegates) {
            Some(decisions) => {
                let tools: Vec<(String, String)> = self
                    .tool_definitions()
                    .into_iter()
                    .map(|t| (t.name, t.description.chars().take(120).collect()))
                    .collect();
                decisions.next_tool(&prompt, &tools).await.map(|t| format!("\n\n(A local model suggests starting with {t}.)"))
            }
            None => None,
        };
        let mut message = ChatMessage::user(format!("{prompt}{added}{recalled}{}", hint.unwrap_or_default()));
        // What the user names with @ goes along as a picture.
        if self.delegates {
            let (images, problems) = crate::llm::images::named_in(&prompt, self.policy.root());
            problems.into_iter().for_each(|p| self.sink.event(AgentEvent::Notice(p)));
            message.images = images;
        }
        self.messages.push(message);
        let conversation = self.conversation.get_or_insert_with(|| uuid::Uuid::new_v4().to_string()).clone();
        self.run = crate::a365::telemetry::begin(&conversation, &prompt, !self.delegates);
        self.advise_plan().await;
        let mut result = self.work(cancel.clone()).await;
        // A model that cannot see would refuse every request from here on: the pictures are taken out.
        if result.as_ref().err().is_some_and(refuses_images) {
            let mut taken = false;
            for message in &mut self.messages {
                taken |= !std::mem::take(&mut message.images).is_empty();
            }
            if taken {
                self.sink.event(AgentEvent::Notice("this model cannot see images: going on without them".into()));
                result = self.work(cancel).await;
            }
        }
        if let Err(e) = result.as_ref() {
            if self.delegates && !matches!(e, ProviderError::Cancelled) {
                self.hook("StopFailure", None, serde_json::json!({"error": e.to_string()})).await;
            }
        }
        self.remember_episode(&prompt, started, &result);
        if let Some(run) = self.run.take() {
            match &result {
                Ok(done) => run.end(&done.text, (done.outcome == SendOutcome::Stuck).then_some("the run got stuck")),
                Err(ProviderError::Cancelled) => run.end("", Some("cancelled")),
                Err(e) => run.end("", Some(&e.to_string())),
            }
        }
        result
    }

    /// What the memory has to say about a new prompt, and the goal it sets.
    fn recall_for(&self, prompt: &str) -> String {
        // Only the lead: a sub-agent is told what it needs.
        let Some(memory) = self.cognition.as_ref().filter(|_| self.delegates) else { return String::new() };
        let goal = memory.working("goal");
        let nudge = goal.is_some() && cognition::is_nudge(prompt);
        if !nudge {
            memory.set_working("goal", &prompt.chars().take(600).collect::<String>());
        }
        let query = match goal.filter(|_| nudge) {
            Some(goal) => format!("{prompt} {goal}"),
            None if prompt.len() < 12 => return String::new(),
            None => prompt.to_string(),
        };
        let tokens = self.context_window.map_or(500, |w| (w as usize * 3 / 100).clamp(150, 800));
        let block = memory.context(&query, tokens);
        if block.is_empty() {
            String::new()
        } else {
            format!("\n\n<memory-recall>\nFrom your own memory (may be out of date; check before relying on it):\n{block}\n</memory-recall>")
        }
    }

    /// A task that needed work becomes an episode; a chat answer does not.
    fn remember_episode(&self, task: &str, started: usize, result: &Result<SendResult, ProviderError>) {
        let Some(memory) = self.cognition.as_ref().filter(|_| self.delegates) else { return };
        let Ok(result) = result else { return };
        // Fewer messages than at the start: it was long enough to be compacted.
        let used = self.messages.iter().skip(started).filter(|m| m.role == ChatRole::Tool).count();
        if used < 2 && self.messages.len() > started {
            return;
        }
        let summary: String = result.text.trim().replace('\n', " ").chars().take(240).collect();
        let success = result.outcome == SendOutcome::Completed;
        memory.episode(&task.chars().take(200).collect::<String>(), success, &summary, Vec::new(), Vec::new());
        if memory.all(cognition::Tier::Episodic).len() % 8 == 0 {
            memory.consolidate();
        }
    }

    async fn work(&mut self, cancel: CancellationToken) -> Result<SendResult, ProviderError> {
        let mut tools = self.tool_definitions();
        let mut shown = self.activated.lock().map_or(0, |a| a.len());
        let mut seen: HashMap<String, u32> = HashMap::new();
        let (mut mismatches, mut continuations) = (0, 0);
        let mut retried = false;
        let mut captured = String::new();
        let mut stop_blocks = 0;

        for turn in 0.. {
            // Parameters asked for with tool_search are sent from the next step on.
            let asked = self.activated.lock().map_or(0, |a| a.len());
            if asked != shown {
                tools = self.tool_definitions();
                shown = asked;
            }
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            if let Some(limit) = self.budget.filter(|limit| self.usage.cost >= *limit) {
                self.sink.event(AgentEvent::Notice(format!("stopped: the budget of ${limit} is spent (${:.4})", self.usage.cost)));
                return Ok(SendResult { text: String::new(), outcome: SendOutcome::Capped });
            }
            if turn >= self.max_turns {
                let text = self.summarise_at_cap(&tools, &cancel).await;
                self.sink.event(AgentEvent::Notice(format!(
                    "stopped after {} turns without finishing",
                    self.max_turns
                )));
                return Ok(SendResult { text, outcome: SendOutcome::Capped });
            }

            // A long task fills the window between one step and the next, not only between prompts.
            if turn > 0 && self.is_full() {
                self.compact_and_go_on(&cancel).await;
            }
            let asked_at = crate::a365::telemetry::Run::now();
            let answered = self.stream_turn(&self.messages, &tools, &cancel).await;
            self.report_chat(asked_at, &answered);
            let response = match answered {
                // A server that will not take pictures gets the words alone, said so.
                Err(e) if self.messages.iter().any(|m| !m.images.is_empty()) && e.to_string().to_lowercase().contains("image") => {
                    for message in self.messages.iter_mut().filter(|m| !m.images.is_empty()) {
                        message.images.clear();
                        message.content.push_str("\n[image not sent: the server refused it]");
                    }
                    self.sink.event(AgentEvent::Notice(format!("the images were refused, going on without them: {e}")));
                    continue;
                }
                Err(ProviderError::ContextExceeded(why)) if !retried => {
                    retried = true;
                    if !self.compact_and_go_on(&cancel).await {
                        return Err(ProviderError::ContextExceeded(why));
                    }
                    continue;
                }
                other => other?,
            };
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
                if (self.delegates || self.team.is_some()) && self.take_inbox() {
                    captured = String::new();
                    continue;
                }
                if self.delegates {
                    self.hook("MessageDisplay", None, serde_json::json!({"delta": text, "final": true})).await;
                }
                if self.delegates || self.kind.is_some() {
                    let event = if self.delegates { "Stop" } else { "SubagentStop" };
                    let fields = serde_json::json!({"stop_hook_active": stop_blocks > 0, "last_assistant_message": text});
                    let verdict = self.hook(event, self.kind.as_deref(), fields).await;
                    if verdict.denies() && verdict.halt.is_none() && stop_blocks < hooked::MOST_STOP_BLOCKS {
                        stop_blocks += 1;
                        captured = String::new();
                        self.messages.push(nudge(verdict.reason));
                        continue;
                    }
                }
                if let Some(advice) = self.advise_done(&text).await {
                    captured = String::new();
                    self.messages.push(ChatMessage::from_response(&response));
                    self.messages.push(nudge(advice));
                    continue;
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
            let batch: Vec<Value> = calls.iter().map(hooked::tool_fields).collect();
            let after = self.hook("PostToolBatch", None, serde_json::json!({"tool_calls": batch})).await;
            for context in &after.context {
                self.messages.push(nudge(format!("<hook-context>\n{context}\n</hook-context>")));
            }
            let halt = self.halted.lock().ok().and_then(|mut h| h.take()).or(after.denies().then_some(after.reason));
            if let Some(why) = halt {
                self.sink.event(AgentEvent::Notice(format!("a hook ended the turn: {why}")));
                return Ok(SendResult { text: response.text, outcome: SendOutcome::Stuck });
            }
            self.advise_due().await;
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

    fn report_chat(&self, started: u128, answered: &Result<LlmResponse, ProviderError>) {
        let Some(run) = &self.run else { return };
        let input = self.messages.last().map(|m| m.content.as_str()).unwrap_or_default();
        let (model, provider) = (self.provider.model_id(), self.provider.provider_id());
        match answered {
            Ok(r) => {
                let finish = match r.stop_reason {
                    StopReason::ToolUse => "tool_call",
                    StopReason::MaxTokens => "length",
                    _ => "stop",
                };
                run.chat(started, model, provider, input, &r.text, (r.usage.input_tokens, r.usage.output_tokens), finish, None);
            }
            Err(e) => run.chat(started, model, provider, input, "", (0, 0), "error", Some(&e.to_string())),
        }
    }

    fn record_usage(&mut self, usage: &LlmUsage) {
        // An estimate from the listed price, when the provider does not bill in the reply.
        let mut usage = usage.clone();
        if usage.cost.is_none() {
            usage.cost = self.price.map(|(input, output)| (usage.input_tokens as f64 * input + usage.output_tokens as f64 * output) / 1e6);
        }
        self.usage.add(&usage);
        if usage.input_tokens > 0 {
            self.last_input = usage.input_tokens;
        }
        self.sink.event(AgentEvent::Usage(usage));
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
        let mut call = call.clone();
        // A hook on shell commands sees those left running too.
        let hooked_as = match call.name.as_str() {
            BACKGROUND if call.arguments["action"] == "start" => "shell_execute".to_string(),
            name => name.to_string(),
        };
        let verdict = self.hook("PreToolUse", Some(&hooked_as), hooked::tool_fields(&call)).await;
        if let Some(input) = verdict.input.clone().filter(|_| !verdict.denies()) {
            call.arguments = hooked::from_aliases(&call.name, input);
        }
        let mut refused = verdict.denies().then(|| format!("refused by a hook: {}", verdict.reason));
        if refused.is_none() && hooked::asks(verdict.decision) {
            let question = format!("A hook asks you to confirm {}: {}", call.name, verdict.reason);
            let answer = match &self.host {
                Some(host) => host.ask(&question, &["Yes".into(), "No".into()]).await,
                None => None,
            };
            if answer.as_deref() != Some("Yes") {
                refused = Some("a hook asked for your confirmation and it was not given".into());
            }
        }
        if refused.is_none() && call.name == TODO {
            refused = self.hooks_on_tasks(&call).await.map(|why| format!("refused by a hook: {why}"));
        }
        self.sink.event(AgentEvent::ToolStarted {
            diff: crate::tools::preview::of(self.policy.root(), &call.name, &call.arguments),
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
        let began = crate::a365::telemetry::Run::now();
        let allowed = verdict.decision == Some(crate::agents::hooks::Decision::Allow);
        let mut denied = refused.is_some();
        let (ok, mut output) = match refused {
            Some(why) => (false, why),
            None => self.gated(&call, allowed, &mut denied).await,
        };
        let mut context = verdict.context;
        if !denied {
            self.remember_file(&call, ok);
        }
        if let Some(note) = self.tools.get(&call.name).and_then(|tool| hooked::unknown_arguments(&call.arguments, &tool.parameters_schema())) {
            output.push_str(&note);
        }
        if !denied {
            let event = if ok { "PostToolUse" } else { "PostToolUseFailure" };
            let mut fields = hooked::tool_fields(&call);
            fields["tool_response"] = serde_json::json!({"output": output});
            fields["ok"] = ok.into();
            fields["output"] = output.clone().into();
            let after = self.hook(event, Some(&hooked_as), fields).await;
            if after.denies() {
                context.push(after.reason);
            }
            context.extend(after.context);
        }
        self.advisor_saw(&call, ok, &output);
        if let Some(run) = &self.run {
            run.tool(began, &call.name, &call.id, &call.arguments.to_string(), &output, ok);
        }
        for said in context {
            output.push_str(&format!("\n[hook] {said}"));
        }
        if let Some(decisions) = self.decisions.as_ref().filter(|_| !ok && call.name == "shell_execute") {
            if let Some(level) = decisions.severity(&output).await.filter(|l| *l >= 3) {
                output.push_str(&format!("\nLocal criticality estimate: {}. Fix this first.", crate::decision::LEVELS[level]));
            }
        }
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
    async fn gated(&self, call: &ToolCall, hook_allows: bool, denied: &mut bool) -> (bool, String) {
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
        if let (COGNITION, Some(memory)) = (call.name.as_str(), &self.cognition) {
            return outcome(cognition::call(memory, &call.arguments));
        }
        if !self.may_use(&call.name) {
            return (false, format!("{} is not available in this session", call.name));
        }
        if let Some(rule) = crate::permissions::deny::denied(self.policy.root(), &call.name, &call.arguments) {
            *denied = true;
            return (false, format!("forbidden by this project's rules: {rule}"));
        }
        if let Some(why) = self.changed_since_read(call) {
            return (false, why);
        }
        if let (STRUCTURED, Some(schema)) = (call.name.as_str(), &self.schema) {
            let problems = crate::tools::schema::check(schema, &call.arguments);
            if problems.is_empty() {
                *self.structured.lock().unwrap_or_else(|e| e.into_inner()) = Some(call.arguments.clone());
                return (true, "accepted: end your turn now".into());
            }
            return (false, format!("the output does not match the schema:\n{}\nCall structured_output again.", problems.join("\n")));
        }
        if let (ASK | LEAVE_PLAN, Some(host)) = (call.name.as_str(), &self.host) {
            return self.consult(host.as_ref(), call).await;
        }
        let in_team = self.delegates || self.name != "lead";
        if let (true, Some(cron)) = (call.name.starts_with("cron_"), &self.cron) {
            return outcome(cron.call(&call.name, &call.arguments));
        }
        match call.name.as_str() {
            TEAM_CREATE if self.delegates => return outcome(self.create_team(&call.arguments)),
            TEAM_DELETE if self.delegates => return (true, self.board.delete()),
            WORKERS if self.delegates => {
                return match &self.jobs {
                    Some(jobs) => outcome(jobs.tool(&call.arguments).await),
                    None => (false, "there are no background workers here".into()),
                }
            }
            TEAM_TASK if in_team => return outcome(self.board.task(&self.name, &call.arguments)),
            SEND if in_team => return outcome(self.send_message(&call.arguments)),
            _ => {}
        }
        if let (BROWSER, Some(browser)) = (call.name.as_str(), &self.browser) {
            let home = dirs::home_dir().unwrap_or_default().join(".stabia");
            return browser.call(&call.arguments, self.policy.root(), &home, self).await;
        }
        if call.name == TASK && self.delegates {
            return self.run_task(&call.arguments).await;
        }
        if call.name == WORKFLOW && self.delegates {
            // Boxed: its steps are agents, which run tools in turn.
            return Box::pin(self.workflow(&call.arguments)).await;
        }
        if self.all_tools && call.name == TOOL_SEARCH {
            return self.search_tools(&call.arguments);
        }
        if self.all_tools && self.delegates {
            let home = dirs::home_dir().unwrap_or_default().join(".stabia");
            match call.name.as_str() {
                REVERT => return self.revert_tool(&call.arguments).await,
                COLLEAGUE => return outcome(self.colleague_tool(&call.arguments)),
                SANDBOX => {
                    if matches!(call.arguments["action"].as_str(), Some("create" | "apply" | "close")) {
                        let shown = format!("sandbox {} {}", call.arguments["action"].as_str().unwrap_or_default(), call.arguments["name"].as_str().unwrap_or_default());
                        for request in self.policy.requests_for(&shown, &mut serde_json::json!({})) {
                            if let PermissionOutcome::Denied(reason) = self.gate.check(&self.policy, &request).await {
                                return (false, reason);
                            }
                        }
                    }
                    return outcome(super::copies::Copies::new(&home).tool(&call.arguments, self.policy.root()));
                }
                _ => {}
            }
        }
        let own = self.all_tools && matches!(call.name.as_str(), BACKGROUND | WORKTREE | LSP);
        let known = own || self.tools.get(&call.name).is_some() || (self.all_tools && crate::tools::is_extra(&call.name));
        if !known {
            return (false, format!("unknown tool: {}", call.name));
        }
        if !call.arguments.is_object() {
            return (false, "the arguments were not a JSON object".into());
        }
        let mut args = call.arguments.clone();
        let extra = self.all_tools && crate::tools::is_extra(&call.name);
        // The name only: arguments can hold secrets.
        tracing::debug!(target: "stabia::tools", "tool {}", call.name);
        let mut requests = self.policy.requests_for(&call.name, &mut args);
        if let Some(native) = &self.native {
            // The plugin's manifest, and its gate, say what a call of its own tool asks.
            if let Some(asked) = native.requests(&call.name, &args).await {
                requests = asked;
            }
        }
        if let Some(decisions) = &self.decisions {
            for request in &mut requests {
                let target = request.subject.clone().unwrap_or_else(|| request.display.clone());
                if request.subject.is_some() && decisions.risky(&call.name, &target).await == Some(true) {
                    request.display = format!("⚠ the local model finds this risky · {}", request.display);
                }
            }
        }
        // What is about to be written is part of the question.
        let preview = crate::tools::preview::of(self.policy.root(), &call.name, &call.arguments);
        for request in requests.iter_mut().filter(|r| r.kind == crate::permissions::PermissionKind::FileWrite) {
            request.preview = preview.clone();
        }
        let mut approved = Vec::new();
        // A command the sandbox holds runs without asking when the user set it so.
        let is_command = call.name == "shell_execute" || (call.name == BACKGROUND && call.arguments["action"] == "start");
        let contained = is_command && self.policy.edits() != EditMode::Plan && crate::tools::sandbox::allows();
        if contained {
            requests.retain(|r| r.kind != crate::permissions::PermissionKind::Shell);
        }
        let watched = contained.then(|| crate::tools::sandbox::watched(self.policy.root()));
        if let Some(reviewer) = self.reviewer.as_ref().filter(|_| self.policy.edits() == EditMode::Auto) {
            for request in requests.iter().filter(|r| super::review::reviewed(r.kind)) {
                match super::review::judge(reviewer.as_ref(), request, &CancellationToken::new()).await {
                    super::review::Verdict::Allow => {}
                    super::review::Verdict::Deny(why) => {
                        return (false, format!("refused by the reviewer model: {why}. Do not try to get around it."));
                    }
                    super::review::Verdict::Doubt(why) => {
                        self.sink.event(AgentEvent::Notice(format!("reviewer unsure, going on (auto mode): {why}")));
                    }
                }
            }
        }
        for request in &requests {
            // A hook that allows answers the question; plan mode still refuses what changes.
            if !(hook_allows && self.policy.edits() != EditMode::Plan) {
                if let Some(reason) = self.permit(call, request).await {
                    *denied = true;
                    return (false, reason);
                }
            }
            approved.push(request.display.clone().into());
        }
        self.checkpoints.before(self.policy.root(), &call.name, &args);
        if own {
            return outcome(if call.name == WORKTREE {
                crate::tools::worktree::call(&args, self.policy.root()).await
            } else if call.name == LSP {
                self.lsp.call(&args, self.policy.root()).await
            } else {
                let folder = args["working_directory"].as_str().map_or_else(|| self.policy.root().to_path_buf(), Into::into);
                self.shells.call(&args, self.policy.root(), &folder).await
            });
        }
        if extra {
            if call.name == crate::tools::NOTIFY {
                let message = args["message"].as_str().unwrap_or_default();
                self.sink.event(AgentEvent::Notice(format!("\u{7}{message}")));
                return (true, "told".into());
            }
            let done = crate::tools::call(&call.name, &args, self.policy.root()).await;
            if let (true, Ok(text)) = (call.name == crate::tools::SEND_FILE, &done) {
                self.sink.event(AgentEvent::Notice(text.clone()));
            }
            return outcome(done);
        }
        let plain = args["background"].as_bool() != Some(true) && args["environment"].is_null();
        if let Some(release) = self.release.as_ref().filter(|_| call.name == "shell_execute" && plain) {
            let (ok, mut output) = self.movable_command(&args, release).await;
            if watched.is_some_and(|before| crate::tools::sandbox::check_after(self.policy.root(), &before)) {
                output.push_str("\n[sandbox] this command changed what runs later (git's files or Stabia's): further commands ask until /sandbox review");
            }
            return (ok, output);
        }
        match self.tools.run_approved(&call.name, &args, approved).await {
            Ok(job) => {
                let ok = job.status != ToolStatus::Failed;
                let mut output = job.output.or(job.error).unwrap_or_default();
                if watched.is_some_and(|before| crate::tools::sandbox::check_after(self.policy.root(), &before)) {
                    output.push_str("\n[sandbox] this command changed what runs later (git's files or Stabia's): further commands ask until /sandbox review");
                }
                (ok, output)
            }
            Err(e) => (false, e.to_string()),
        }
    }

    /// Asks for one permission, the hooks first; the reason when it is not given.
    async fn permit(&self, call: &ToolCall, request: &crate::permissions::PermissionRequest) -> Option<String> {
        let asks = self.policy.edits() != EditMode::Auto && !self.policy.is_silently_allowed(request);
        if asks {
            let verdict = self.hook("PermissionRequest", Some(&call.name), hooked::tool_fields(call)).await;
            match verdict.decision {
                Some(crate::agents::hooks::Decision::Allow) if self.policy.edits() != EditMode::Plan => return None,
                Some(crate::agents::hooks::Decision::Deny) => return Some(format!("refused by a hook: {}", verdict.reason)),
                _ => {}
            }
            let fields = serde_json::json!({"notification_type": "permission_prompt", "message": request.display});
            self.hook("Notification", Some("permission_prompt"), fields).await;
        }
        match self.gate.check(&self.policy, request).await {
            PermissionOutcome::Allowed => None,
            PermissionOutcome::Denied(reason) => {
                let mut fields = hooked::tool_fields(call);
                fields["reason"] = reason.clone().into();
                self.hook("PermissionDenied", Some(&call.name), fields).await;
                Some(reason)
            }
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

    fn defers_tools(&self) -> bool {
        std::env::var_os("STABIA_TOOL_SEARCH").map_or(self.context_window.is_some_and(|w| w <= SMALL_WINDOW), |v| v != "0")
    }

    /// Shows the parameters of deferred tools; they stay shown from now on.
    fn search_tools(&self, arguments: &Value) -> (bool, String) {
        let query = arguments["query"].as_str().unwrap_or_default().to_lowercase();
        let named: Vec<&str> = query.strip_prefix("select:").map(|n| n.split(',').map(|name| name.trim().trim_start_matches("select:")).collect()).unwrap_or_default();
        let words: Vec<&str> = query.split_whitespace().collect();
        let all = self.tool_definitions();
        // What is found by name or by words, among the deferred ones.
        let wanted: Vec<String> = all
            .iter()
            .filter(|t| deferrable(&t.name))
            .filter(|t| {
                let haystack = format!("{} {}", t.name, t.description).to_lowercase();
                match named.is_empty() {
                    true => !words.is_empty() && words.iter().all(|w| haystack.contains(w)),
                    false => named.contains(&t.name.as_str()),
                }
            })
            .map(|t| t.name.clone())
            .take(8)
            .collect();
        if wanted.is_empty() {
            return (false, "no deferred tool matches".into());
        }
        self.activated.lock().unwrap_or_else(|e| e.into_inner()).extend(wanted.iter().cloned());
        let found: Vec<String> = self
            .tool_definitions()
            .iter()
            .filter(|t| wanted.contains(&t.name))
            .map(|t| format!("{}: {}\n{}", t.name, t.description, t.parameters))
            .collect();
        (true, found.join("\n\n"))
    }

    /// `revert`: going back is a write to each file it touches.
    async fn revert_tool(&self, arguments: &Value) -> (bool, String) {
        if arguments["action"].as_str() != Some("restore") {
            return (true, self.checkpoints.describe());
        }
        let index = usize::try_from(arguments["index"].as_u64().unwrap_or(0)).unwrap_or(0);
        for file in self.checkpoints.files_from(index) {
            let mut args = serde_json::json!({"file": file.display().to_string()});
            for request in self.policy.requests_for("file_write", &mut args) {
                if let PermissionOutcome::Denied(reason) = self.gate.check(&self.policy, &request).await {
                    return (false, reason);
                }
            }
        }
        outcome(self.checkpoints.restore(index).map(|done| done.join("\n")))
    }

    fn colleague_tool(&self, arguments: &Value) -> Result<String, String> {
        let home = dirs::home_dir().unwrap_or_default().join(".stabia");
        let all = super::colleagues::Colleagues::new(&home);
        let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
        let jobs = self.jobs.as_ref();
        match arguments["action"].as_str().unwrap_or("list") {
            "list" => {
                let lines: Vec<String> =
                    all.list().iter().map(|c| format!("{} ({}) · {} rounds", c.name, c.kind, c.rounds)).collect();
                Ok(if lines.is_empty() { "no colleagues yet".into() } else { lines.join("\n") })
            }
            "bring" => {
                let colleague = all.find(&text("name"))?;
                let task = if text("task").is_empty() { "Say you are ready, in one line.".into() } else { text("task") };
                let prompt = format!("{}\n\n## Now\n{task}", all.briefing(&colleague.name)?);
                let kind = self.types.iter().find(|t| t.name == colleague.kind).or_else(|| self.types.first()).ok_or("no agent type")?;
                let jobs = jobs.cloned().ok_or("there are no background workers here")?;
                let description: String = task.chars().take(40).collect();
                let (id, name) = self.start_background(jobs, kind, &colleague.name, &description, prompt, &colleague.folders, None);
                self.sink.event(AgentEvent::Errand { job: id, colleague: colleague.name.clone(), task });
                Ok(format!("{name} is on it (#{id}): its answer will arrive as a message"))
            }
            "keep" => {
                let worker = text("worker");
                let job = jobs
                    .map(|j| j.list())
                    .unwrap_or_default()
                    .into_iter()
                    .find(|j| j.name.eq_ignore_ascii_case(&worker) || j.id.to_string() == worker)
                    .ok_or("no such worker")?;
                let name = if text("name").is_empty() { job.name.clone() } else { text("name") };
                all.keep(&name, &job.kind).map(|c| format!("{} is now a colleague", c.name))
            }
            "release" => {
                let name = text("name");
                let stopped = jobs.is_some_and(|j| j.list().iter().any(|job| job.name.eq_ignore_ascii_case(&name) && j.stop(job.id)));
                if stopped { Ok(format!("{name} was released")) } else { Err("that colleague is not working".into()) }
            }
            other => Err(format!("unknown action '{other}'")),
        }
    }

    async fn run_task(&self, arguments: &Value) -> (bool, String) {
        let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
        let mut wanted = text("type");
        if wanted.is_empty() {
            let roles: Vec<(String, String)> = self.types.iter().map(|t| (t.name.clone(), t.description.clone())).collect();
            let picked = match &self.decisions {
                Some(decisions) => decisions.specialist(&text("prompt"), &roles).await,
                None => None,
            };
            wanted = picked.unwrap_or_else(|| "general".to_string());
        }
        let Some(kind) = self.types.iter().find(|t| t.name == wanted) else {
            let names: Vec<&str> = self.types.iter().map(|t| t.name.as_str()).collect();
            return (false, format!("unknown agent type '{wanted}': {}", names.join(", ")));
        };
        let prompt = text("prompt");
        let worktree = match text("isolation").as_str() {
            "worktree" => match self.isolate().await {
                Ok(worktree) => Some(worktree),
                Err(e) => return (false, e),
            },
            "" | "none" => None,
            other => return (false, format!("unknown isolation '{other}': worktree")),
        };
        match self.jobs.clone().filter(|_| arguments["background"].as_bool() == Some(true)) {
            Some(jobs) => {
                let (id, name) = self.start_background(jobs, kind, &text("name"), &text("description"), prompt, &[], worktree);
                (true, format!("{name} started in the background as #{id}: its answer will arrive as a message"))
            }
            None => {
                let mut child = self.child(kind, Arc::new(Quiet(Arc::clone(&self.sink))));
                if let Some(worktree) = &worktree {
                    self.move_into(&mut child, worktree);
                }
                // With a worktree the turn has to stay, to look at what was left in it.
                if let (Some(release), Some(jobs), None) = (&self.release, &self.jobs, &worktree) {
                    return self.movable_task(jobs.clone(), kind, Some(child), &text("name"), &text("description"), prompt, release).await;
                }
                let answer = boxed_send(&mut child, prompt, CancellationToken::new()).await;
                let left = match worktree {
                    Some(worktree) => worktree.close().await,
                    None => String::new(),
                };
                match answer {
                    Ok(result) => (true, result.text + &left),
                    Err(e) => (false, format!("the sub-agent failed: {e}{left}")),
                }
            }
        }
    }

    /// Starts a job of the given type that runs beside the conversation.
    pub fn background(&self, kind: &str, name: &str, description: &str, prompt: String) -> Option<usize> {
        let kind = self.types.iter().find(|t| t.name == kind)?;
        Some(self.start_background(self.jobs.clone()?, kind, name, description, prompt, &[], None).0)
    }

    fn send_message(&self, args: &Value) -> Result<String, String> {
        let text = |key: &str| args[key].as_str().unwrap_or_default().trim().to_string();
        let (to, message) = (text("to"), text("message"));
        if to.is_empty() || message.is_empty() {
            return Err("agent_send needs to and message".into());
        }
        if to.eq_ignore_ascii_case("lead") && self.name != "lead" {
            let inbox = Arc::clone(&self.lead);
            inbox.lock().unwrap_or_else(|e| e.into_inner()).push(format!("[message from {}]\n{message}", self.name));
            self.sink.event(AgentEvent::Message { from: self.name.clone() });
            return Ok("sent to the lead".into());
        }
        match self.jobs.as_ref().or(self.team.as_ref()).map_or(0, |jobs| jobs.send(&self.name, &to, &message)) {
            0 => Err(format!("no running worker '{to}'")),
            sent => Ok(format!("sent to {sent}")),
        }
    }

    /// A board and, with `members`, the workers that serve it, each in its role.
    fn create_team(&self, arguments: &Value) -> Result<String, String> {
        const MOST: usize = 6;
        let members = arguments["members"].as_array().cloned().unwrap_or_default();
        if members.len() > MOST {
            return Err(format!("a team starts with at most {MOST} members"));
        }
        // All are checked before any is started.
        let mut wanted = Vec::new();
        for member in &members {
            let text = |key: &str| member[key].as_str().unwrap_or_default().trim().to_string();
            let (name, prompt) = (text("name"), text("prompt"));
            let role = Some(text("role")).filter(|r| !r.is_empty()).unwrap_or_else(|| "general".into());
            let fine = !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_');
            if !fine || prompt.is_empty() {
                return Err("each member needs a name (letters, digits, dashes) and a prompt".into());
            }
            let kind = self.types.iter().find(|t| t.name == role).ok_or_else(|| format!("unknown role '{role}'"))?;
            wanted.push((name, kind, prompt));
        }
        let mut said = self.board.create(arguments)?;
        if self.jobs.is_none() && !wanted.is_empty() {
            said.push_str("\nNo members can run apart here: give each its job with the task tool instead.");
        }
        if let Some(jobs) = self.jobs.clone() {
            // With members there is nothing left to start: saying so avoids a second set.
            if let Some(at) = said.find(" Spawn workers").filter(|_| !wanted.is_empty()) {
                said.truncate(at);
                said.push_str(" Its members are running: do not start them again nor do their work; call \
                               workers with action=wait for their answers.");
            }
            for (name, kind, prompt) in wanted {
                let description: String = prompt.chars().take(60).collect();
                let (id, name) = self.start_background(jobs.clone(), kind, &name, &description, prompt, &[], None);
                said.push_str(&format!("\n{name} ({}) started as #{id}", kind.name));
            }
        }
        Ok(said)
    }

    fn start_background(
        &self,
        jobs: Jobs,
        kind: &AgentType,
        name: &str,
        description: &str,
        prompt: String,
        reads: &[String],
        worktree: Option<isolated::Worktree>,
    ) -> (usize, String) {
        let mail = Inbox::default();
        let (id, name, cancel) = jobs.start(&kind.name, name, description, Arc::clone(&mail));
        let mut child = self.child(kind, Arc::new(Followed(Arc::clone(&self.sink), jobs.clone(), id)));
        if !reads.is_empty() {
            child.policy = Arc::new(self.policy.also_reading(reads));
        }
        if let Some(worktree) = &worktree {
            self.move_into(&mut child, worktree);
        }
        child.inbox = mail;
        child.name = name.clone();
        child.lead = Arc::clone(&self.inbox);
        child.team = Some(jobs.clone());
        let (inbox, sink, description) = (Arc::clone(&self.inbox), Arc::clone(&self.sink), description.to_string());
        let worker = name.clone();
        tokio::spawn(async move {
            // A large swarm takes turns.
            let places = jobs.places();
            let _place = tokio::select! {
                place = places.acquire_owned() => place,
                () = cancel.cancelled() => return,
            };
            let (state, said) = match boxed_send(&mut child, prompt, cancel).await {
                Ok(result) => (JobState::Finished(result.text.clone()), result.text),
                Err(e) => (JobState::Failed(e.to_string()), format!("it failed: {e}")),
            };
            let left = match worktree {
                Some(worktree) => worktree.close().await,
                None => String::new(),
            };
            // A stopped job says nothing.
            if jobs.finish(id, state) {
                let message = format!("[background agent #{id} {worker} ({description}) has ended]\n{said}{left}");
                inbox.lock().unwrap_or_else(|e| e.into_inner()).push(message);
                sink.event(AgentEvent::BackgroundDone { id, description });
            }
        });
        (id, name)
    }

    /// A fresh agent of a type, under the same permissions.
    fn child(&self, kind: &AgentType, sink: Arc<dyn AgentSink>) -> Agent {
        let mut tools = ToolRegistry::new(self.policy.root().to_path_buf());
        register_builtins(&mut tools);
        if let Some(allowed) = &kind.tools {
            tools.retain(|name| allowed.iter().any(|a| a == name));
        }
        let system = self.messages.iter().find(|m| m.role == ChatRole::System).map_or("", |m| m.content.as_str());
        let mut child = Agent::new(
            Arc::clone(self.roles.get(&kind.name).unwrap_or(&self.provider)),
            tools,
            Arc::clone(&self.policy),
            Arc::clone(&self.gate),
            sink,
            format!(
                "{system}\n\nYou are a sub-agent: do the job you are given and report what you found.\n{}",
                kind.briefing
            ),
        )
        .with_max_turns(SUB_AGENT_TURNS)
        .with_hooks(self.hooks.clone())
        .with_checkpoints(self.checkpoints.clone());
        child.delegates = false;
        child.kind = Some(kind.name.clone());
        child.session = self.session.clone();
        child.hook_models = self.hook_models.clone();
        child.allowed = self.allowed.clone();
        child.denied = Arc::clone(&self.denied);
        child.roles = Arc::clone(&self.roles);
        child.all_tools = kind.tools.is_none();
        child.board = self.board.clone();
        // A type limited to some tools has no browser.
        child.browser = self.browser.clone().filter(|_| kind.tools.is_none());
        child.memory = self.memory.clone();
        child.decisions = self.decisions.clone();
        child.cognition = self.cognition.clone();
        child.squeezer = self.squeezer.clone();
        child.reviewer = self.reviewer.clone();
        child.context_window = self.context_window;
        child.price = self.price;
        child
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
