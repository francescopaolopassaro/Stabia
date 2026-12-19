/// Execution context for tool operations — working directory, environment variables, timeouts.
/// Equivalent to the C# `ExecContext` / `JobContext` from KodinnCli.Core.Jobs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use serde::{Deserialize, Serialize};

/// Configuration for how a job executes on the host machine.
#[derive(Debug, Clone, Serialize)]
pub struct ExecContext {
    /// Working directory for command execution.
    pub work_dir: PathBuf,
    /// Environment variables injected into the process.
    pub env_vars: HashMap<String, String>,
    /// Maximum time before the job is forcibly terminated.
    pub timeout: Option<Duration>,
    /// Whether to capture and return stdout/stderr.
    pub capture_output: bool,
}

impl ExecContext {
    /// Create a default execution context for the given working directory.
    pub fn new(work_dir: PathBuf) -> Self {
        let mut env_vars = HashMap::new();
        
        // Inherit PATH so system commands are accessible.
        if let Ok(path) = std::env::var("PATH") {
            env_vars.insert("PATH".to_string(), path);
        }
        
        // On Windows, add common paths; on Unix, do the same via PATH.
        #[cfg(target_os = "windows")]
        {
            if let Ok(system_root) = std::env::var("SystemRoot") {
                env_vars.insert(
                    "SYSTEMROOT".to_string(),
                    system_root.clone() + "\\System32",
                );
            }
        }

        Self {
            work_dir,
            env_vars,
            timeout: Some(Duration::from_secs(60)),
            capture_output: true,
        }
    }

    /// Add an environment variable to this context.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.insert(key.into(), value.into());
        self
    }

    /// Set execution timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Disable output capture.
    pub fn no_capture(mut self) -> Self {
        self.capture_output = false;
        self
    }

    /// Get effective timeout (fallback to 60s if none set).
    pub fn get_timeout(&self) -> Duration {
        self.timeout.unwrap_or(Duration::from_secs(60))
    }
}

impl Default for ExecContext {
    fn default() -> Self {
        Self::new(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }
}
