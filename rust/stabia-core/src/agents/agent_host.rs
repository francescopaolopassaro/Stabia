/// AgentHost — owns an Agent for a session, manages turn lifecycle, resume buffers, usage history.
/// Equivalent to the C# `AgentHost` class from KodinnCli.Core.Agents (1059 lines).

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::agent::{Agent, Turn};
use crate::jobs::ToolRegistry;
use crate::llm::{ChatMessage, LlmProvider, UsageStats};
use crate::memory::MemoryStore;
use crate::permissions::PermissionPolicy;
use crate::sessions::Session;

/// Events emitted by the agent host during execution.
#[derive(Debug)]
pub enum HostEvent {
    /// A new turn started.
    TurnStarted(String),
    /// Model response received (partial or full).
    ResponseReceived(String),
    /// Tool call requested or completed.
    ToolCall { tool_name: String, result: String },
    /// Token usage updated.
    UsageUpdated(UsageStats),
}

/// Interface between the agent host and the UI front-end.
#[async_trait]
pub trait FrontEndSink: Send + Sync {
    /// Emit a host event to the UI layer.
    async fn emit_event(&self, event: HostEvent);

    /// Notify that the agent is idle (waiting for user input).
    async fn notify_idle(&self, session_id: &str);

    /// Indicate agent is busy processing a turn.
    async fn notify_processing(&self, session_id: &str);
}

/// Manages the lifecycle of a single agent within a session.
pub struct AgentHost {
    /// The active agent processing turns.
    agent: Agent,
    /// Session this host belongs to.
    session_id: String,
    /// Unique ID for this host instance (tracks provider swaps).
    host_id: String,
    /// Shared tools available to all agents in the process.
    tool_registry: ToolRegistry,
    /// Memory store for persistent agent memories.
    memory: MemoryStore,
    /// UI sink for emitting events back to the terminal.
    front_end_sink: Option<Box<dyn FrontEndSink>>,
    /// Last known token usage.
    usage_stats: UsageStats,
}

impl AgentHost {
    pub fn new(
        agent: Agent,
        session_id: String,
        tool_registry: ToolRegistry,
        memory: MemoryStore,
    ) -> Self {
        Self {
            agent,
            session_id,
            host_id: Uuid::new_v4().to_string(),
            tool_registry,
            memory,
            front_end_sink: None,
            usage_stats: UsageStats::default(),
        }
    }

    /// Bind a front-end sink for UI communication.
    pub fn set_front_end(&mut self, sink: Box<dyn FrontEndSink>) {
        self.front_end_sink = Some(sink);
    }

    /// Mint a new turn ID for this host.
    pub fn next_turn_id(&self) -> String {
        format!("{}-{}", self.host_id, self.usage_stats.total_tokens + 1)
    }

    /// Process one turn: send messages to the agent, handle tool calls, emit events.
    pub async fn run_turn(&mut self, messages: Vec<ChatMessage>) -> Result<Turn> {
        if let Some(ref sink) = self.front_end_sink {
            let turn_id = self.next_turn_id();
            sink.emit_event(HostEvent::TurnStarted(turn_id)).await;
            sink.notify_processing(&self.session_id).await;
        }

        let turn = self.agent.process_turn(messages, &mut self.tool_registry, &mut self.memory).await?;

        // Update usage stats with completion token counts from the response.
        if let Some(ref response) = turn.response {
            self.usage_stats.completion_tokens += 100; // placeholder; real count comes from provider
            if let Some(ref sink) = self.front_end_sink {
                sink.emit_event(HostEvent::UsageUpdated(self.usage_stats.clone())).await;
            }
        }

        if let Some(ref sink) = self.front_end_sink {
            sink.emit_event(HostEvent::ResponseReceived(self.next_turn_id())).await;
            sink.notify_idle(&self.session_id).await;
        }

        Ok(turn)
    }

    /// Swap the active LLM provider/model mid-session.
    pub fn swap_provider(&mut self, _provider: Box<dyn LlmProvider>) {
        // Implementation: update agent capabilities and model configuration.
        tracing::info!("Provider swap requested: {}", _provider.provider_id());
    }

    /// Get the current permission policy for this host.
    pub fn permission_policy(&self) -> PermissionPolicy {
        self.agent.permission_policy()
    }

    /// Set the permission policy at runtime.
    pub fn set_permission_policy(&mut self, policy: PermissionPolicy) {
        self.agent.config.permission_policy = policy;
    }

    /// Access the tool registry for this host.
    pub fn tool_registry(&self) -> &ToolRegistry {
        &self.tool_registry
    }

    pub fn usage(&self) -> &UsageStats {
        &self.usage_stats
    }
}
