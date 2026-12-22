/// Tool registry — central dispatch for all executable tools available to agents.
/// Equivalent to the C# `ToolRegistry` from KodinnCli.Core.Jobs (~800+ lines).

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use super::exec_context::ExecContext;
use super::tool::ExecutedJob;

/// Result of running a registered tool.
#[derive(Debug)]
pub enum RunResult {
    /// Tool executed and completed.
    Completed(ExecutedJob),
}

/// Abstract trait for any tool that can be executed by an agent.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Unique name used to invoke this tool.
    fn name(&self) -> &str;

    /// Human-readable description sent to the LLM as part of available tools.
    fn description(&self) -> &str;

    /// JSON Schema describing input parameters for this tool.
    fn parameters_schema(&self) -> serde_json::Value;

    /// Execute the tool with given arguments. Returns execution result.
    async fn execute(
        &self,
        args: &serde_json::Value,
        ctx: &ExecContext,
    ) -> Result<RunResult>;
}

/// Registry holding all tools and providing dispatch.
pub struct ToolRegistry {
    tools: HashMap<String, Box<dyn Tool>>,
    /// Default working directory for tools that don't specify their own.
    default_work_dir: PathBuf,
    /// List of directories this registry is allowed to access (security boundary).
    allowed_paths: Vec<PathBuf>,
}

impl ToolRegistry {
    pub fn new(default_work_dir: PathBuf) -> Self {
        Self {
            tools: HashMap::new(),
            default_work_dir: default_work_dir.clone(),
            allowed_paths: vec![default_work_dir],
        }
    }

    /// Register a new tool with the registry.
    pub fn register(&mut self, tool: Box<dyn Tool>) {
        let name = tool.name().to_string();
        tracing::info!("Registered tool: {}", name);
        self.tools.insert(name, tool);
    }

    /// Unregister a tool by name.
    pub fn unregister(&mut self, name: &str) {
        self.tools.remove(name);
        tracing::info!("Unregistered tool: {}", name);
    }

    /// Get a reference to a registered tool (if it exists).
    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.get(name).map(|t| t.as_ref())
    }

    /// Keeps only the tools `keep` accepts.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.tools.retain(|name, _| keep(name));
    }

    /// List all registered tool names.
    pub fn list_tools(&self) -> Vec<&str> {
        self.tools.keys().map(|k| k.as_str()).collect()
    }

    /// Execute a tool by name with raw JSON arguments.
    pub async fn run(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> Result<ExecutedJob> {
        self.run_approved(tool_name, args, Vec::new()).await
    }

    /// Like `run`, also opening the paths the permission gate approved for this call.
    pub async fn run_approved(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
        approved: Vec<PathBuf>,
    ) -> Result<ExecutedJob> {

        // Check if the tool exists before attempting execution.
        let tool = self.tools.get(tool_name)
            .ok_or_else(|| anyhow::anyhow!("Unknown tool: {}", tool_name))?;

        // Create a context inheriting the default work dir.
        let ctx = ExecContext::new(self.default_work_dir.clone());
        ctx.set_allowed_paths(self.allowed_paths.iter().cloned().chain(approved).collect());

        // Attempt tool execution and wrap in job record.
        match tool.execute(args, &ctx).await {
            Ok(result) => match result {
                RunResult::Completed(job) => Ok(job),
            },
            Err(e) => {
                let mut failed_job = ExecutedJob::pending(tool_name, format!("{}", args));
                failed_job.mark_failed(format!("Tool '{}' failed: {}", tool_name, e));
                Ok(failed_job)
            }
        }
    }

    /// Add a path to the allowed paths list (for sandboxing tools).
    pub fn add_allowed_path(&mut self, path: PathBuf) {
        if !self.allowed_paths.contains(&path) {
            self.allowed_paths.push(path);
        }
    }

    /// Check whether a given path is within allowed boundaries.
    pub fn is_allowed_path(&self, path: &std::path::Path) -> bool {
        self.allowed_paths.iter().any(|allowed| path.starts_with(allowed))
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }
}
