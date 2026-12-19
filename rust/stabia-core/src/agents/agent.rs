/// The Agent — the core reasoning loop that processes turns via LLM and executes tools.
/// Equivalent to the C# `Agent` class from KodinnCli.Core.Agents (~100+ lines per agent).
/// Each specialized agent (Browser, GitHub, Ops, etc.) extends this base.

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::llm::{ChatMessage, LlmResponse, ToolDefinition};
use crate::jobs::{ToolRegistry, ExecutedJob, JobContext};
use crate::permissions::PermissionPolicy;
use crate::memory::MemoryStore;

/// Represents one turn of an agent — user input plus model response and tool calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub turn_id: String,
    pub prompt: ChatMessage,
    pub response: Option<LlmResponse>,
    pub tool_calls: Vec<ExecutedJob>,
}

/// Core capabilities shared by all agent types.
#[async_trait]
pub trait AgentCapabilities: Send + Sync {
    /// Generate tool definitions available to this agent type.
    fn available_tools(&self) -> Vec<ToolDefinition>;

    /// Process a single turn — receives messages, sends to LLM, handles tool results.
    async fn process_turn(
        &mut self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        job_registry: &mut ToolRegistry,
        memory: &mut MemoryStore,
    ) -> Result<Turn>;

    /// Reset agent state (clear internal buffers, reset counters).
    fn reset(&mut self);
}

/// Base agent configuration used during construction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Display name for this agent.
    pub name: String,
    /// System prompt template for this agent.
    pub system_prompt: String,
    /// Permission policy applied during execution.
    pub permission_policy: PermissionPolicy,
    /// Maximum number of tool calls allowed per turn (prevents infinite loops).
    pub max_tool_calls_per_turn: u32,
    /// Whether this agent supports plan mode (read-only investigation).
    pub supports_plan_mode: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            name: "General".to_string(),
            system_prompt: String::new(),
            permission_policy: PermissionPolicy::default(),
            max_tool_calls_per_turn: 20,
            supports_plan_mode: true,
        }
    }
}

/// A configured agent ready to process turns.
pub struct Agent {
    pub config: AgentConfig,
    capabilities: Box<dyn AgentCapabilities>,
}

impl Agent {
    pub fn new(config: AgentConfig, capabilities: Box<dyn AgentCapabilities>) -> Self {
        Self {
            config,
            capabilities,
        }
    }

    pub fn name(&self) -> &str {
        &self.config.name
    }

    pub fn system_prompt(&self) -> &str {
        &self.config.system_prompt
    }

    pub fn permission_policy(&self) -> PermissionPolicy {
        self.config.permission_policy
    }

    pub async fn process_turn(
        &mut self,
        messages: Vec<ChatMessage>,
        job_registry: &mut ToolRegistry,
        memory: &mut MemoryStore,
    ) -> Result<Turn> {
        // Fetch tool definitions from the capabilities provider.
        let tools = self.capabilities.available_tools();

        self.capabilities
            .process_turn(messages, tools, job_registry, memory)
            .await
    }

    pub fn reset(&mut self) {
        self.capabilities.reset();
    }
}
