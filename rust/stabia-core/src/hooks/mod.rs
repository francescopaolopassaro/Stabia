/// Hooks — lifecycle callbacks fired at key points during agent execution.
/// Equivalent to the C# Hook system from KodinnCli.Core.Hooks.

use async_trait::async_trait;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Types of lifecycle events that can trigger hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookType {
    /// Fired before a turn begins.
    BeforeTurn,
    /// Fired after LLM response is received.
    AfterLlmResponse,
    /// Fired before a tool is executed.
    BeforeToolExecution,
    /// Fired after a tool completes.
    AfterToolExecution,
    /// Fired when a session is saved.
    OnSessionSave,
    /// Fired when a session is restored.
    OnSessionRestore,
}

/// Trait for implementing hook handlers.
#[async_trait]
pub trait HookHandler: Send + Sync {
    /// Unique identifier for this handler.
    fn id(&self) -> &str;

    /// Handle an event at the given lifecycle stage.
    async fn handle(&self, hook_type: HookType, context: serde_json::Value) -> Result<()>;
}

/// Central registry that dispatches hooks to all registered handlers.
pub struct HookRegistry {
    handlers: Vec<Box<dyn HookHandler>>,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self {
            handlers: Vec::new(),
        }
    }

    /// Register a new hook handler.
    pub fn register(&mut self, handler: Box<dyn HookHandler>) {
        self.handlers.push(handler);
    }

    /// Fire all registered handlers for a given event type.
    pub async fn fire(&self, hook_type: HookType, context: serde_json::Value) {
        for handler in &self.handlers {
            if let Err(e) = handler.handle(hook_type.clone(), context.clone()).await {
                tracing::warn!("Hook {} failed: {}", handler.id(), e);
            }
        }
    }
}

impl Default for HookRegistry {
    fn default() -> Self {
        Self::new()
    }
}
