/// Tool execution result — what happens when the agent runs a job against the host machine.
/// Equivalent to the C# `ToolCall` / `ExecutedJob` from KodinnCli.Core.Jobs.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Status of a tool call after execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    /// Still pending confirmation or waiting for approval.
    Pending,
    /// Currently executing.
    Running,
    /// Completed successfully.
    Success,
    /// Failed during execution (non-fatal).
    Failed,
}

/// A single executed job — the outcome of invoking a registered tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutedJob {
    /// Unique identifier for this job.
    pub job_id: String,
    /// Name of the tool that was invoked.
    pub tool_name: String,
    /// Input arguments passed to the tool as raw JSON string.
    pub input: String,
    /// Output produced by the tool (may contain truncated output if too large).
    pub output: Option<String>,
    /// Error message if the tool failed.
    pub error: Option<String>,
    /// Current status of the job.
    pub status: ToolStatus,
    /// When the job was initiated.
    pub started_at: DateTime<Utc>,
    /// When the job finished (or is currently running).
    pub completed_at: Option<DateTime<Utc>>,
}

impl ExecutedJob {
    /// Create a new pending job record.
    pub fn pending(tool_name: impl Into<String>, input: impl Into<String>) -> Self {
        Self {
            job_id: uuid::Uuid::new_v4().to_string(),
            tool_name: tool_name.into(),
            input: input.into(),
            output: None,
            error: None,
            status: ToolStatus::Pending,
            started_at: Utc::now(),
            completed_at: None,
        }
    }

    /// Mark the job as running.
    pub fn mark_running(&mut self) {
        self.status = ToolStatus::Running;
    }

    /// Mark the job as completed with success and set the output.
    pub fn mark_success(&mut self, output: impl Into<String>) {
        self.status = ToolStatus::Success;
        self.output = Some(output.into());
        self.completed_at = Some(Utc::now());
    }

    /// Mark the job as failed with an error message.
    pub fn mark_failed(&mut self, error: impl Into<String>) {
        self.status = ToolStatus::Failed;
        self.error = Some(error.into());
        self.completed_at = Some(Utc::now());
    }

    /// Check whether the output exceeds the truncation threshold.
    pub const OUTPUT_TRUNCATE_LIMIT: usize = 10_000;

    pub fn is_output_truncated(&self) -> bool {
        self.output
            .as_ref()
            .map(|o| o.len() > Self::OUTPUT_TRUNCATE_LIMIT)
            .unwrap_or(false)
    }

    /// Get output string safely, notifying truncation if applicable.
    pub fn output_display(&self) -> String {
        match &self.output {
            Some(output) if self.is_output_truncated() => {
                let prefix_len = Self::OUTPUT_TRUNCATE_LIMIT / 2;
                format!(
                    "{}\n... [truncated {} bytes, total {}] ...",
                    &output[..output.floor_char_boundary(prefix_len)],
                    output.len() - Self::OUTPUT_TRUNCATE_LIMIT,
                    output.len()
                )
            }
            Some(output) => output.clone(),
            None => String::new(),
        }
    }
}
